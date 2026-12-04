use catasql_catalog::{Column, DataType, TableDef, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{
    self, BinaryOperator, CharacterLength, ColumnOption, CreateTable, Expr, GroupByExpr, Ident,
    Insert, ObjectName, ObjectNamePart, Query, SelectItem, SelectItemQualifiedWildcardKind,
    SetExpr, Statement, TableConstraint, TableFactor, TableObject,
};

use crate::literal::{Literal, cast_value, coerce, natural, unsupported};
use crate::params::Params;
use crate::{Access, CatalogReader, OutputColumn, Plan, Scalar, SelectPlan};

pub(crate) fn statement(
    stmt: &Statement,
    catalog: &dyn CatalogReader,
    params: &mut Params<'_>,
) -> Result<Plan> {
    match stmt {
        Statement::CreateTable(ct) => create_table(ct),
        Statement::Insert(ins) => insert(ins, catalog, params),
        Statement::Query(q) => select(q, catalog, params),
        other => Err(unsupported(&format!("statement `{}`", first_words(other)))),
    }
}

/// The value of `expr` in a context that expects `target`: a literal, a
/// parameter, or a cast of either.
fn value(expr: &Expr, target: DataType, column: &str, params: &mut Params<'_>) -> Result<Value> {
    match expr {
        Expr::Value(v) => match &v.value {
            ast::Value::Placeholder(p) => params.resolve(Params::index(p)?, target, column),
            _ => coerce(&Literal::from_expr(expr)?, target, column),
        },
        Expr::Nested(inner) => value(inner, target, column, params),
        Expr::Cast {
            expr: inner,
            data_type: dt,
            ..
        } => {
            let cast_to = data_type(dt)?;
            let v = value(inner, cast_to, column, params)?;
            cast_value(&v, target, column)
        }
        _ => coerce(&Literal::from_expr(expr)?, target, column),
    }
}

/// PostgreSQL's short type name, used as the column name of a cast.
fn short_name(dt: DataType) -> &'static str {
    match dt {
        DataType::Bool => "bool",
        DataType::Int2 => "int2",
        DataType::Int4 => "int4",
        DataType::Int8 => "int8",
        DataType::Float8 => "float8",
        DataType::Text => "text",
        DataType::Varchar(_) => "varchar",
    }
}

fn first_words(stmt: &Statement) -> String {
    stmt.to_string()
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// PostgreSQL folds unquoted identifiers to lower case.
fn ident(i: &Ident) -> String {
    if i.quote_style.is_some() {
        i.value.clone()
    } else {
        i.value.to_ascii_lowercase()
    }
}

/// `name` or `public.name`.
fn table_name(name: &ObjectName) -> Result<String> {
    let parts: Vec<&Ident> = name
        .0
        .iter()
        .map(|p| match p {
            ObjectNamePart::Identifier(i) => Ok(i),
            ObjectNamePart::Function(_) => Err(unsupported("function in object name")),
        })
        .collect::<Result<_>>()?;
    match parts.as_slice() {
        [t] => Ok(ident(t)),
        [s, t] if ident(s) == "public" => Ok(ident(t)),
        [s, _] => Err(Error::new(
            SqlState::INVALID_SCHEMA_NAME,
            format!("schema \"{}\" does not exist", ident(s)),
        )),
        _ => Err(unsupported(&format!("qualified name {name}"))),
    }
}

fn lookup(catalog: &dyn CatalogReader, name: &str) -> Result<TableDef> {
    catalog.table(name)?.ok_or_else(|| {
        Error::new(
            SqlState::UNDEFINED_TABLE,
            format!("relation \"{name}\" does not exist"),
        )
    })
}

// ---------------------------------------------------------------- CREATE TABLE

fn data_type(dt: &ast::DataType) -> Result<DataType> {
    use ast::DataType as A;
    Ok(match dt {
        A::Bool | A::Boolean => DataType::Bool,
        A::SmallInt(_) | A::Int2(_) => DataType::Int2,
        A::Int(_) | A::Integer(_) | A::Int4(_) => DataType::Int4,
        A::BigInt(_) | A::Int8(_) => DataType::Int8,
        A::Float8 | A::DoublePrecision => DataType::Float8,
        A::Text => DataType::Text,
        A::Varchar(len) | A::CharacterVarying(len) => match len {
            None => DataType::Varchar(None),
            Some(CharacterLength::IntegerLength { length, .. }) => {
                let n = u32::try_from(*length)
                    .ok()
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| {
                        Error::new(
                            SqlState::INVALID_TABLE_DEFINITION,
                            "length for type varchar must be at least 1",
                        )
                    })?;
                DataType::Varchar(Some(n))
            }
            Some(CharacterLength::Max) => DataType::Varchar(None),
        },
        A::Custom(name, _) => {
            return Err(Error::new(
                SqlState::UNDEFINED_OBJECT,
                format!("type \"{name}\" does not exist"),
            ));
        }
        other => return Err(unsupported(&format!("type {other}"))),
    })
}

fn create_table(ct: &CreateTable) -> Result<Plan> {
    if ct.query.is_some() || ct.like.is_some() || ct.clone.is_some() {
        return Err(unsupported("CREATE TABLE … AS / LIKE / CLONE"));
    }
    if ct.or_replace || ct.temporary || ct.external {
        return Err(unsupported(
            "CREATE OR REPLACE / TEMPORARY / EXTERNAL TABLE",
        ));
    }
    let name = table_name(&ct.name)?;
    let multiple_pk = || {
        Error::new(
            SqlState::INVALID_TABLE_DEFINITION,
            format!("multiple primary keys for table \"{name}\" are not allowed"),
        )
    };

    let mut columns = Vec::with_capacity(ct.columns.len());
    let mut primary_key: Vec<usize> = Vec::new();
    for (i, def) in ct.columns.iter().enumerate() {
        let mut col = Column::new(ident(&def.name), data_type(&def.data_type)?, true);
        for opt in &def.options {
            match &opt.option {
                ColumnOption::Null => col.nullable = true,
                ColumnOption::NotNull => col.nullable = false,
                ColumnOption::PrimaryKey(_) => {
                    if !primary_key.is_empty() {
                        return Err(multiple_pk());
                    }
                    primary_key.push(i);
                }
                other => return Err(unsupported(&format!("column option `{other}`"))),
            }
        }
        columns.push(col);
    }

    for constraint in &ct.constraints {
        match constraint {
            TableConstraint::PrimaryKey(pk) => {
                if !primary_key.is_empty() {
                    return Err(multiple_pk());
                }
                for key_col in &pk.columns {
                    let Expr::Identifier(id) = &key_col.column.expr else {
                        return Err(unsupported("expression in PRIMARY KEY"));
                    };
                    let col = ident(id);
                    let pos = columns.iter().position(|c| c.name == col).ok_or_else(|| {
                        Error::new(
                            SqlState::UNDEFINED_COLUMN,
                            format!("column \"{col}\" named in key does not exist"),
                        )
                    })?;
                    if primary_key.contains(&pos) {
                        return Err(Error::new(
                            SqlState::DUPLICATE_COLUMN,
                            format!("column \"{col}\" appears twice in primary key constraint"),
                        ));
                    }
                    primary_key.push(pos);
                }
            }
            other => return Err(unsupported(&format!("table constraint `{other}`"))),
        }
    }

    Ok(Plan::CreateTable {
        name,
        columns,
        primary_key,
        if_not_exists: ct.if_not_exists,
    })
}

// ---------------------------------------------------------------- INSERT

fn insert(ins: &Insert, catalog: &dyn CatalogReader, params: &mut Params<'_>) -> Result<Plan> {
    if ins.on.is_some() || ins.returning.is_some() || !ins.assignments.is_empty() {
        return Err(unsupported("INSERT … ON CONFLICT / RETURNING / SET"));
    }
    let TableObject::TableName(name) = &ins.table else {
        return Err(unsupported("INSERT INTO a table function"));
    };
    let table = lookup(catalog, &table_name(name)?)?;

    let targets: Vec<usize> = if ins.columns.is_empty() {
        (0..table.columns.len()).collect()
    } else {
        let mut targets = Vec::with_capacity(ins.columns.len());
        for col in &ins.columns {
            let col_name = match col.0.as_slice() {
                [ObjectNamePart::Identifier(i)] => ident(i),
                _ => return Err(unsupported(&format!("target column {col}"))),
            };
            let pos = table.column_index(&col_name).ok_or_else(|| {
                Error::new(
                    SqlState::UNDEFINED_COLUMN,
                    format!(
                        "column \"{col_name}\" of relation \"{}\" does not exist",
                        table.name
                    ),
                )
            })?;
            if targets.contains(&pos) {
                return Err(Error::new(
                    SqlState::DUPLICATE_COLUMN,
                    format!("column \"{col_name}\" specified more than once"),
                ));
            }
            targets.push(pos);
        }
        targets
    };

    let Some(source) = &ins.source else {
        return Err(unsupported("INSERT … DEFAULT VALUES"));
    };
    let SetExpr::Values(values) = source.body.as_ref() else {
        return Err(unsupported("INSERT … SELECT"));
    };
    if source.order_by.is_some() || source.limit_clause.is_some() || source.with.is_some() {
        return Err(unsupported("ORDER BY / LIMIT / WITH in INSERT"));
    }

    let mut rows = Vec::with_capacity(values.rows.len());
    for exprs in &values.rows {
        let exprs = &exprs.content;
        if exprs.len() > targets.len() {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "INSERT has more expressions than target columns",
            ));
        }
        if exprs.len() < targets.len() {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "INSERT has more target columns than expressions",
            ));
        }
        let mut row = vec![Value::Null; table.columns.len()];
        for (expr, &pos) in exprs.iter().zip(&targets) {
            let col = &table.columns[pos];
            row[pos] = value(expr, col.data_type, &col.name, params)?;
        }
        for (col, value) in table.columns.iter().zip(&row) {
            if value.is_null() && !col.nullable {
                return Err(Error::new(
                    SqlState::NOT_NULL_VIOLATION,
                    format!(
                        "null value in column \"{}\" of relation \"{}\" violates not-null constraint",
                        col.name, table.name
                    ),
                ));
            }
        }
        rows.push(row);
    }
    Ok(Plan::Insert { table, rows })
}

// ---------------------------------------------------------------- SELECT

/// Names the FROM item can be referred to by: its alias, or else its name.
struct Scope<'a> {
    table: &'a TableDef,
    qualifier: String,
}

impl Scope<'_> {
    fn column(&self, expr: &Expr) -> Result<Option<usize>> {
        let (qualifier, name) = match expr {
            Expr::Identifier(c) => (None, ident(c)),
            Expr::CompoundIdentifier(parts) => match parts.as_slice() {
                [q, c] => (Some(ident(q)), ident(c)),
                _ => return Err(unsupported(&format!("column reference {expr}"))),
            },
            Expr::Nested(inner) => return self.column(inner),
            _ => return Ok(None),
        };
        if let Some(q) = qualifier
            && q != self.qualifier
        {
            return Err(Error::new(
                SqlState::UNDEFINED_TABLE,
                format!("missing FROM-clause entry for table \"{q}\""),
            ));
        }
        self.table.column_index(&name).map(Some).ok_or_else(|| {
            Error::new(
                SqlState::UNDEFINED_COLUMN,
                format!("column \"{name}\" does not exist"),
            )
        })
    }

    fn output(&self, index: usize, name: Option<String>) -> OutputColumn {
        let col = &self.table.columns[index];
        OutputColumn {
            name: name.unwrap_or_else(|| col.name.clone()),
            index,
            data_type: col.data_type,
        }
    }
}

fn select(q: &Query, catalog: &dyn CatalogReader, params: &mut Params<'_>) -> Result<Plan> {
    if q.with.is_some()
        || q.order_by.is_some()
        || q.limit_clause.is_some()
        || q.fetch.is_some()
        || !q.locks.is_empty()
    {
        return Err(unsupported("WITH / ORDER BY / LIMIT / FETCH / FOR UPDATE"));
    }
    let SetExpr::Select(s) = q.body.as_ref() else {
        return Err(unsupported("set operations and VALUES as a query"));
    };
    let grouped = !matches!(&s.group_by, GroupByExpr::Expressions(e, _) if e.is_empty());
    if s.distinct.is_some() || s.having.is_some() || grouped || s.into.is_some() {
        return Err(unsupported("DISTINCT / GROUP BY / HAVING / INTO"));
    }
    if s.from.is_empty() {
        if s.selection.is_some() {
            return Err(unsupported("WHERE without FROM"));
        }
        return constant_row(&s.projection, params);
    }
    let [from] = s.from.as_slice() else {
        return Err(unsupported("multiple FROM items"));
    };
    if !from.joins.is_empty() {
        return Err(unsupported("JOIN"));
    }
    let TableFactor::Table {
        name, alias, args, ..
    } = &from.relation
    else {
        return Err(unsupported("subqueries and table functions in FROM"));
    };
    if args.is_some() {
        return Err(unsupported("table functions"));
    }
    let table_name = table_name(name)?;
    let table = lookup(catalog, &table_name)?;
    let scope = Scope {
        table: &table,
        qualifier: alias.as_ref().map_or(table_name, |a| ident(&a.name)),
    };

    let mut output = Vec::new();
    for item in &s.projection {
        match item {
            SelectItem::Wildcard(_) => {
                output.extend((0..table.columns.len()).map(|i| scope.output(i, None)));
            }
            SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(q), _)
                if q.0.len() == 1 =>
            {
                let ObjectNamePart::Identifier(qi) = &q.0[0] else {
                    return Err(unsupported(&format!("{q}.*")));
                };
                if ident(qi) != scope.qualifier {
                    return Err(Error::new(
                        SqlState::UNDEFINED_TABLE,
                        format!("missing FROM-clause entry for table \"{}\"", ident(qi)),
                    ));
                }
                output.extend((0..table.columns.len()).map(|i| scope.output(i, None)));
            }
            SelectItem::UnnamedExpr(e) => {
                let i = scope
                    .column(e)?
                    .ok_or_else(|| unsupported(&format!("expression `{e}` in select list")))?;
                output.push(scope.output(i, None));
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let i = scope
                    .column(expr)?
                    .ok_or_else(|| unsupported(&format!("expression `{expr}` in select list")))?;
                output.push(scope.output(i, Some(ident(alias))));
            }
            other => return Err(unsupported(&format!("select item `{other}`"))),
        }
    }

    let mut filter = Vec::new();
    let mut unsatisfiable = false;
    if let Some(selection) = &s.selection {
        let mut conjuncts = Vec::new();
        split_and(selection, &mut conjuncts);
        for c in conjuncts {
            match equality(&scope, c, params)? {
                Some(pair) => filter.push(pair),
                None => unsatisfiable = true,
            }
        }
    }

    let access = if unsatisfiable {
        Access::Empty
    } else {
        let pk: Option<Vec<Value>> = table
            .primary_key
            .iter()
            .map(|k| filter.iter().find(|(c, _)| c == k).map(|(_, v)| v.clone()))
            .collect();
        pk.map_or(Access::Scan, Access::Get)
    };
    Ok(Plan::Select(SelectPlan {
        table,
        output,
        access,
        filter,
    }))
}

/// `SELECT expr, …` without FROM: constants, parameters, casts and a few
/// session functions (what drivers and tools send on connect).
fn constant_row(items: &[SelectItem], params: &mut Params<'_>) -> Result<Plan> {
    let mut columns = Vec::with_capacity(items.len());
    let mut row = Vec::with_capacity(items.len());
    for item in items {
        let (expr, alias) = match item {
            SelectItem::UnnamedExpr(e) => (e, None),
            SelectItem::ExprWithAlias { expr, alias } => (expr, Some(ident(alias))),
            other => return Err(unsupported(&format!("select item `{other}` without FROM"))),
        };
        let (scalar, dt, name) = scalar(expr, params)?;
        columns.push((alias.unwrap_or(name), dt));
        row.push(scalar);
    }
    Ok(Plan::Values { columns, row })
}

fn scalar(expr: &Expr, params: &mut Params<'_>) -> Result<(Scalar, DataType, String)> {
    let unnamed = || "?column?".to_owned();
    match expr {
        Expr::Nested(inner) => scalar(inner, params),
        Expr::Value(v) => match &v.value {
            ast::Value::Placeholder(p) => {
                let (value, dt) = params.resolve_untyped(Params::index(p)?)?;
                Ok((Scalar::Const(value), dt, unnamed()))
            }
            _ => {
                let (value, dt) = natural(&Literal::from_expr(expr)?)?;
                Ok((Scalar::Const(value), dt, unnamed()))
            }
        },
        Expr::UnaryOp { .. } => {
            let (value, dt) = natural(&Literal::from_expr(expr)?)?;
            Ok((Scalar::Const(value), dt, unnamed()))
        }
        Expr::Cast { data_type: dt, .. } => {
            let target = data_type(dt)?;
            let v = value(expr, target, short_name(target), params)?;
            Ok((Scalar::Const(v), target, short_name(target).to_owned()))
        }
        Expr::Function(f) => {
            let no_args = match &f.args {
                ast::FunctionArguments::None => true,
                ast::FunctionArguments::List(l) => l.args.is_empty(),
                ast::FunctionArguments::Subquery(_) => false,
            };
            let name = f.name.to_string().to_ascii_lowercase();
            let scalar = match name.as_str() {
                "version" | "pg_catalog.version" => Scalar::Version,
                "current_database" | "pg_catalog.current_database" => Scalar::CurrentDatabase,
                "current_schema" | "pg_catalog.current_schema" => Scalar::CurrentSchema,
                "current_user" | "session_user" | "user" => Scalar::CurrentUser,
                _ => return Err(unsupported(&format!("function {name}()"))),
            };
            if !no_args {
                return Err(Error::new(
                    SqlState::UNDEFINED_FUNCTION,
                    format!("function {name} does not accept arguments"),
                ));
            }
            let column = name.rsplit('.').next().unwrap_or(&name).to_owned();
            Ok((scalar, DataType::Text, column))
        }
        other => Err(unsupported(&format!("expression `{other}` without FROM"))),
    }
}

fn split_and<'e>(expr: &'e Expr, out: &mut Vec<&'e Expr>) {
    match expr {
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => {
            split_and(left, out);
            split_and(right, out);
        }
        Expr::Nested(inner) => split_and(inner, out),
        other => out.push(other),
    }
}

/// Binds `column = literal` (either side). `Ok(None)` means the predicate is
/// never true: a NULL comparison, or a fractional number against an integer.
fn equality(
    scope: &Scope<'_>,
    expr: &Expr,
    params: &mut Params<'_>,
) -> Result<Option<(usize, Value)>> {
    let unsupported_predicate = || {
        unsupported(&format!(
            "predicate `{expr}` (v0.1 supports `column = literal` joined by AND)"
        ))
    };
    let Expr::BinaryOp {
        left,
        op: BinaryOperator::Eq,
        right,
    } = expr
    else {
        return Err(unsupported_predicate());
    };
    let (index, other) = match (scope.column(left)?, scope.column(right)?) {
        (Some(i), None) => (i, right.as_ref()),
        (None, Some(i)) => (i, left.as_ref()),
        _ => return Err(unsupported_predicate()),
    };
    let col = &scope.table.columns[index];
    // Parameters and casts carry their own type: convert, NULL never matches.
    let is_plain_literal = !matches!(other, Expr::Cast { .. })
        && !matches!(other, Expr::Value(v) if matches!(v.value, ast::Value::Placeholder(_)));
    if !is_plain_literal {
        let v = value(other, col.data_type, &col.name, params)?;
        return Ok((!v.is_null()).then_some((index, v)));
    }
    let lit = Literal::from_expr(other)?;
    if lit == Literal::Null {
        return Ok(None);
    }
    if let Literal::Number(n) = &lit
        && col.data_type.is_integer()
        && n.parse::<i64>().is_err()
        && n.parse::<f64>().is_ok_and(|x| x.fract() != 0.0)
    {
        return Ok(None);
    }
    match coerce(&lit, col.data_type, &col.name) {
        Ok(v) => Ok(Some((index, v))),
        Err(e) if e.state == SqlState::DATATYPE_MISMATCH => Err(Error::new(
            SqlState::UNDEFINED_FUNCTION,
            format!(
                "operator does not exist: {} = {}",
                col.data_type,
                lit.type_name()
            ),
        )),
        // A value that does not fit the column type can never be equal to it.
        Err(e)
            if e.state == SqlState::NUMERIC_VALUE_OUT_OF_RANGE
                || e.state == SqlState::STRING_DATA_RIGHT_TRUNCATION =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
