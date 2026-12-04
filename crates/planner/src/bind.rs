use std::collections::{BTreeMap, HashSet};

use catasql_catalog::{CheckConstraint, Column, DataType, IndexDef, TableDef, TableSpec, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{
    self, AssignmentTarget, CharacterLength, ColumnOption, CreateIndex, CreateTable, Delete,
    FromTable, GroupByExpr, Ident, IndexColumn, Insert, ObjectName, ObjectNamePart, ObjectType,
    Query, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement, TableConstraint,
    TableFactor, TableObject, TableWithJoins, Update,
};

use crate::expr::{self, Binder, CmpOp, Columns, Expr, NoColumns, NoSession, output_name};
use crate::literal::unsupported;
use crate::params::Params;
use crate::{Access, BoundCheck, CatalogReader, Plan, Scan, SelectPlan, Source};

pub(crate) fn statement(
    stmt: &Statement,
    catalog: &dyn CatalogReader,
    params: &mut Params<'_>,
) -> Result<Plan> {
    match stmt {
        Statement::CreateTable(ct) => create_table(ct),
        Statement::CreateIndex(ci) => create_index(ci, catalog),
        Statement::Drop {
            object_type,
            if_exists,
            names,
            temporary: false,
            purge: false,
            ..
        } => drop(*object_type, *if_exists, names),
        Statement::Insert(ins) => insert(ins, catalog, params),
        Statement::Update(up) => update(up, catalog, params),
        Statement::Delete(del) => delete(del, catalog, params),
        Statement::Query(q) => select(q, catalog, params),
        other => Err(unsupported(&format!("statement `{}`", first_words(other)))),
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
pub(crate) fn ident(i: &Ident) -> String {
    if i.quote_style.is_some() {
        i.value.clone()
    } else {
        i.value.to_ascii_lowercase()
    }
}

/// `name` or `public.name`.
fn object_name(name: &ObjectName) -> Result<String> {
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

/// `DEFAULT` written as a value (`VALUES (1, DEFAULT)`, `SET c = DEFAULT`).
fn is_default_keyword(e: &ast::Expr) -> bool {
    matches!(e, ast::Expr::Identifier(i) if i.quote_style.is_none() && i.value.eq_ignore_ascii_case("default"))
}

pub(crate) fn data_type(dt: &ast::DataType) -> Result<DataType> {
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

// ---------------------------------------------------------------- scopes

/// The columns of one table, referred to by bare name or `qualifier.name`.
struct Scope<'a> {
    columns: &'a [Column],
    qualifier: &'a str,
}

impl Scope<'_> {
    fn position(&self, name: &str) -> Result<usize> {
        self.columns
            .iter()
            .position(|c| c.name == name)
            .ok_or_else(|| {
                Error::new(
                    SqlState::UNDEFINED_COLUMN,
                    format!("column \"{name}\" does not exist"),
                )
            })
    }
}

impl Columns for Scope<'_> {
    fn column(&self, expr: &ast::Expr) -> Result<Option<(usize, DataType)>> {
        let name = match expr {
            ast::Expr::Identifier(c) => ident(c),
            ast::Expr::CompoundIdentifier(parts) => match parts.as_slice() {
                [q, c] => {
                    let q = ident(q);
                    if q != self.qualifier {
                        return Err(Error::new(
                            SqlState::UNDEFINED_TABLE,
                            format!("missing FROM-clause entry for table \"{q}\""),
                        ));
                    }
                    ident(c)
                }
                _ => return Err(unsupported(&format!("column reference {expr}"))),
            },
            _ => return Ok(None),
        };
        let i = self.position(&name)?;
        Ok(Some((i, self.columns[i].data_type)))
    }
}

fn no_params_used(params: &Params<'_>, what: &str) -> Result<()> {
    if params.used() {
        return Err(Error::new(
            SqlState::new(b"42P02"),
            format!("there is no parameter in {what}"),
        ));
    }
    Ok(())
}

/// Binds the `DEFAULT` of `col`, as stored in the catalog.
fn bind_default(col: &Column) -> Result<Option<Expr>> {
    let Some(sql) = &col.default else {
        return Ok(None);
    };
    let ast = catasql_parser::parse_expr(sql)?;
    let mut params = Params::infer(&[]);
    let e = Binder {
        columns: &NoColumns,
        params: &mut params,
    }
    .bind_assignment(&ast, col.data_type, &col.name)
    .map_err(|e| {
        if e.state == SqlState::UNDEFINED_COLUMN {
            Error::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                "cannot use column reference in DEFAULT expression",
            )
        } else {
            e
        }
    })?;
    no_params_used(&params, "a DEFAULT expression")?;
    Ok(Some(e))
}

/// The value a column gets when the statement gives none.
fn default_or_null(col: &Column) -> Result<Expr> {
    Ok(bind_default(col)?.unwrap_or(Expr::Const(Value::Null, col.data_type)))
}

fn bind_check(columns: &[Column], table: &str, sql: &str) -> Result<Expr> {
    let ast = catasql_parser::parse_expr(sql)?;
    let scope = Scope {
        columns,
        qualifier: table,
    };
    let mut params = Params::infer(&[]);
    let e = Binder {
        columns: &scope,
        params: &mut params,
    }
    .bind_predicate(&ast, "CHECK constraint")?;
    no_params_used(&params, "a CHECK constraint")?;
    Ok(e)
}

fn bind_checks(table: &TableDef) -> Result<Vec<BoundCheck>> {
    table
        .checks
        .iter()
        .map(|c| {
            Ok(BoundCheck {
                name: c.name.clone(),
                expr: bind_check(&table.columns, &table.name, &c.expr)?,
            })
        })
        .collect()
}

fn first_column(e: &Expr) -> Option<usize> {
    match e {
        Expr::Column(i, _) => Some(*i),
        Expr::Const(..) | Expr::Session(_) => None,
        Expr::Neg(x, _) | Expr::Not(x) => first_column(x),
        Expr::IsNull { expr, .. } | Expr::Cast { expr, .. } => first_column(expr),
        Expr::Arith { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Concat(left, right) => first_column(left).or_else(|| first_column(right)),
        Expr::InList { expr, list, .. } => {
            first_column(expr).or_else(|| list.iter().find_map(first_column))
        }
    }
}

// ---------------------------------------------------------------- CREATE TABLE

/// PostgreSQL-style generated names: `base`, then `base1`, `base2`, …
fn fresh_name(base: String, taken: &mut HashSet<String>) -> String {
    let mut name = base.clone();
    let mut n = 1;
    while taken.contains(&name) {
        name = format!("{base}{n}");
        n += 1;
    }
    taken.insert(name.clone());
    name
}

fn key_columns(
    columns: &[Column],
    keys: &[IndexColumn],
    what: &str,
    table: &str,
) -> Result<Vec<usize>> {
    let scope = Scope {
        columns,
        qualifier: table,
    };
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        let ast::Expr::Identifier(id) = &key.column.expr else {
            return Err(unsupported(&format!("expression in {what}")));
        };
        let ascending = matches!(key.column.options.sort, None | Some(ast::OrderBySort::Asc));
        if !ascending || key.column.options.nulls_first.is_some() || key.operator_class.is_some() {
            return Err(unsupported(&format!(
                "DESC, NULLS FIRST/LAST or operator class in {what}"
            )));
        }
        let col = ident(id);
        let pos = scope.position(&col).map_err(|_| {
            Error::new(
                SqlState::UNDEFINED_COLUMN,
                format!("column \"{col}\" named in key does not exist"),
            )
        })?;
        if out.contains(&pos) {
            return Err(Error::new(
                SqlState::DUPLICATE_COLUMN,
                format!("column \"{col}\" appears twice in {what}"),
            ));
        }
        out.push(pos);
    }
    Ok(out)
}

struct PendingCheck {
    name: Option<String>,
    column: Option<usize>,
    expr: ast::Expr,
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
    let name = object_name(&ct.name)?;
    let multiple_pk = || {
        Error::new(
            SqlState::INVALID_TABLE_DEFINITION,
            format!("multiple primary keys for table \"{name}\" are not allowed"),
        )
    };

    let mut columns = Vec::with_capacity(ct.columns.len());
    let mut primary_key: Vec<usize> = Vec::new();
    let mut uniques: Vec<(Option<String>, Vec<usize>)> = Vec::new();
    let mut checks: Vec<PendingCheck> = Vec::new();
    for (i, def) in ct.columns.iter().enumerate() {
        let mut col = Column::new(ident(&def.name), data_type(&def.data_type)?, true);
        for opt in &def.options {
            let constraint_name = opt.name.as_ref().map(ident);
            match &opt.option {
                ColumnOption::Null => col.nullable = true,
                ColumnOption::NotNull => col.nullable = false,
                ColumnOption::PrimaryKey(_) => {
                    if !primary_key.is_empty() {
                        return Err(multiple_pk());
                    }
                    primary_key.push(i);
                }
                ColumnOption::Unique(u) => {
                    if u.characteristics.is_some()
                        || u.nulls_distinct != ast::NullsDistinctOption::None
                    {
                        return Err(unsupported("DEFERRABLE / NULLS NOT DISTINCT"));
                    }
                    uniques.push((constraint_name, vec![i]));
                }
                ColumnOption::Default(e) => col.default = Some(e.to_string()),
                ColumnOption::Check(c) => checks.push(PendingCheck {
                    name: constraint_name.or_else(|| c.name.as_ref().map(ident)),
                    column: Some(i),
                    expr: c.expr.as_ref().clone(),
                }),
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
                primary_key = key_columns(&columns, &pk.columns, "primary key constraint", &name)?;
            }
            TableConstraint::Unique(u) => {
                if u.characteristics.is_some() || u.nulls_distinct != ast::NullsDistinctOption::None
                {
                    return Err(unsupported("DEFERRABLE / NULLS NOT DISTINCT"));
                }
                let cols = key_columns(&columns, &u.columns, "unique constraint", &name)?;
                uniques.push((u.name.as_ref().map(ident), cols));
            }
            TableConstraint::Check(c) => checks.push(PendingCheck {
                name: c.name.as_ref().map(ident),
                column: None,
                expr: c.expr.as_ref().clone(),
            }),
            other => return Err(unsupported(&format!("table constraint `{other}`"))),
        }
    }

    // Validate defaults and checks against the new columns now, so a bad
    // definition fails at CREATE TABLE rather than at the first INSERT.
    for col in &columns {
        bind_default(col)?;
    }
    let mut taken: HashSet<String> = HashSet::from([name.clone(), format!("{name}_pkey")]);
    for (n, _) in &uniques {
        if let Some(n) = n
            && !taken.insert(n.clone())
        {
            return Err(Error::new(
                SqlState::DUPLICATE_TABLE,
                format!("relation \"{n}\" already exists"),
            ));
        }
    }
    let mut check_defs = Vec::with_capacity(checks.len());
    for c in checks {
        let sql = c.expr.to_string();
        let bound = bind_check(&columns, &name, &sql)?;
        let cname = match c.name {
            Some(n) => {
                if !taken.insert(n.clone()) {
                    return Err(Error::new(
                        SqlState::DUPLICATE_OBJECT,
                        format!("constraint \"{n}\" for relation \"{name}\" already exists"),
                    ));
                }
                n
            }
            None => {
                let base = match c.column.or_else(|| first_column(&bound)) {
                    Some(i) => format!("{name}_{}_check", columns[i].name),
                    None => format!("{name}_check"),
                };
                fresh_name(base, &mut taken)
            }
        };
        check_defs.push(CheckConstraint {
            name: cname,
            expr: sql,
        });
    }
    let uniques = uniques
        .into_iter()
        .map(|(n, cols)| {
            let n = n.unwrap_or_else(|| {
                let joined: Vec<&str> = cols.iter().map(|&i| columns[i].name.as_str()).collect();
                fresh_name(format!("{name}_{}_key", joined.join("_")), &mut taken)
            });
            (n, cols)
        })
        .collect();

    Ok(Plan::CreateTable {
        spec: TableSpec {
            name,
            columns,
            primary_key,
            uniques,
            checks: check_defs,
        },
        if_not_exists: ct.if_not_exists,
    })
}

// ---------------------------------------------------------------- INDEX / DROP

fn create_index(ci: &CreateIndex, catalog: &dyn CatalogReader) -> Result<Plan> {
    if ci.concurrently
        || !ci.include.is_empty()
        || ci.predicate.is_some()
        || ci.nulls_distinct.is_some()
        || !ci.with.is_empty()
    {
        return Err(unsupported(
            "CONCURRENTLY / INCLUDE / WHERE / NULLS NOT DISTINCT / WITH in CREATE INDEX",
        ));
    }
    if let Some(using) = &ci.using
        && !using.to_string().eq_ignore_ascii_case("btree")
    {
        return Err(unsupported(&format!("index method {using}")));
    }
    let table = lookup(catalog, &object_name(&ci.table_name)?)?;
    let columns = key_columns(&table.columns, &ci.columns, "index", &table.name)?;
    let name = match &ci.name {
        Some(n) => object_name(n)?,
        None => {
            let joined: Vec<&str> = columns
                .iter()
                .map(|&i| table.columns[i].name.as_str())
                .collect();
            let base = format!("{}_{}_idx", table.name, joined.join("_"));
            let mut name = base.clone();
            let mut n = 1;
            while catalog.relation_exists(&name)? {
                name = format!("{base}{n}");
                n += 1;
            }
            name
        }
    };
    Ok(Plan::CreateIndex {
        table: table.name,
        name,
        columns,
        unique: ci.unique,
        if_not_exists: ci.if_not_exists,
    })
}

fn drop(object_type: ObjectType, if_exists: bool, names: &[ObjectName]) -> Result<Plan> {
    let names = names.iter().map(object_name).collect::<Result<Vec<_>>>()?;
    match object_type {
        ObjectType::Table => Ok(Plan::DropTable { names, if_exists }),
        ObjectType::Index => Ok(Plan::DropIndex { names, if_exists }),
        other => Err(unsupported(&format!("DROP {other}"))),
    }
}

// ---------------------------------------------------------------- INSERT

fn insert(ins: &Insert, catalog: &dyn CatalogReader, params: &mut Params<'_>) -> Result<Plan> {
    if ins.on.is_some() || ins.returning.is_some() || !ins.assignments.is_empty() {
        return Err(unsupported("INSERT … ON CONFLICT / RETURNING / SET"));
    }
    let TableObject::TableName(name) = &ins.table else {
        return Err(unsupported("INSERT INTO a table function"));
    };
    let table = lookup(catalog, &object_name(name)?)?;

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

    let defaults: Vec<Expr> = table
        .columns
        .iter()
        .map(default_or_null)
        .collect::<Result<_>>()?;
    let mut rows = Vec::new();
    match &ins.source {
        None => rows.push(defaults.clone()), // INSERT … DEFAULT VALUES
        Some(source) => {
            let SetExpr::Values(values) = source.body.as_ref() else {
                return Err(unsupported("INSERT … SELECT"));
            };
            if source.order_by.is_some() || source.limit_clause.is_some() || source.with.is_some() {
                return Err(unsupported("ORDER BY / LIMIT / WITH in INSERT"));
            }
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
                let mut row = defaults.clone();
                for (e, &pos) in exprs.iter().zip(&targets) {
                    if is_default_keyword(e) {
                        continue;
                    }
                    let col = &table.columns[pos];
                    row[pos] = Binder {
                        columns: &NoColumns,
                        params,
                    }
                    .bind_assignment(e, col.data_type, &col.name)?;
                }
                rows.push(row);
            }
        }
    }
    let checks = bind_checks(&table)?;
    Ok(Plan::Insert {
        table,
        rows,
        checks,
    })
}

// ---------------------------------------------------------------- UPDATE / DELETE

/// The single table a statement reads or writes, with its alias.
fn target_table(from: &TableWithJoins, catalog: &dyn CatalogReader) -> Result<(TableDef, String)> {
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
    if alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
        return Err(unsupported("column aliases"));
    }
    let table_name = object_name(name)?;
    let table = lookup(catalog, &table_name)?;
    let qualifier = alias.as_ref().map_or(table_name, |a| ident(&a.name));
    Ok((table, qualifier))
}

fn bind_where(
    table: &TableDef,
    qualifier: &str,
    selection: Option<&ast::Expr>,
    params: &mut Params<'_>,
) -> Result<Option<Expr>> {
    let Some(selection) = selection else {
        return Ok(None);
    };
    let scope = Scope {
        columns: &table.columns,
        qualifier,
    };
    Binder {
        columns: &scope,
        params,
    }
    .bind_predicate(selection, "WHERE")
    .map(Some)
}

fn update(up: &Update, catalog: &dyn CatalogReader, params: &mut Params<'_>) -> Result<Plan> {
    if up.from.is_some() || up.returning.is_some() || up.limit.is_some() || !up.order_by.is_empty()
    {
        return Err(unsupported("UPDATE … FROM / RETURNING / ORDER BY / LIMIT"));
    }
    let (table, qualifier) = target_table(&up.table, catalog)?;
    let scope = Scope {
        columns: &table.columns,
        qualifier: &qualifier,
    };
    let mut assignments: Vec<(usize, Expr)> = Vec::with_capacity(up.assignments.len());
    for a in &up.assignments {
        let AssignmentTarget::ColumnName(target) = &a.target else {
            return Err(unsupported("multiple-column assignment"));
        };
        let col_name = match target.0.as_slice() {
            [ObjectNamePart::Identifier(i)] => ident(i),
            _ => return Err(unsupported(&format!("assignment target {target}"))),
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
        if assignments.iter().any(|(p, _)| *p == pos) {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                format!("multiple assignments to same column \"{col_name}\""),
            ));
        }
        let col = &table.columns[pos];
        let value = if is_default_keyword(&a.value) {
            default_or_null(col)?
        } else {
            Binder {
                columns: &scope,
                params,
            }
            .bind_assignment(&a.value, col.data_type, &col.name)?
        };
        assignments.push((pos, value));
    }
    let filter = bind_where(&table, &qualifier, up.selection.as_ref(), params)?;
    let checks = bind_checks(&table)?;
    Ok(Plan::Update {
        scan: scan(table, filter)?,
        assignments,
        checks,
    })
}

fn delete(del: &Delete, catalog: &dyn CatalogReader, params: &mut Params<'_>) -> Result<Plan> {
    if !del.tables.is_empty()
        || del.using.is_some()
        || del.returning.is_some()
        || del.limit.is_some()
        || !del.order_by.is_empty()
    {
        return Err(unsupported("DELETE … USING / RETURNING / ORDER BY / LIMIT"));
    }
    let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &del.from;
    let [from] = from.as_slice() else {
        return Err(unsupported("DELETE from several tables"));
    };
    let (table, qualifier) = target_table(from, catalog)?;
    let filter = bind_where(&table, &qualifier, del.selection.as_ref(), params)?;
    Ok(Plan::Delete {
        scan: scan(table, filter)?,
    })
}

// ---------------------------------------------------------------- SELECT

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
        let mut output = Vec::with_capacity(s.projection.len());
        for item in &s.projection {
            let (e, alias) = match item {
                SelectItem::UnnamedExpr(e) => (e, None),
                SelectItem::ExprWithAlias { expr, alias } => (expr, Some(ident(alias))),
                other => return Err(unsupported(&format!("select item `{other}` without FROM"))),
            };
            let bound = Binder {
                columns: &NoColumns,
                params,
            }
            .bind(e, None)?;
            output.push((alias.unwrap_or_else(|| output_name(e)), bound));
        }
        let filter = match &s.selection {
            None => None,
            Some(w) => Some(
                Binder {
                    columns: &NoColumns,
                    params,
                }
                .bind_predicate(w, "WHERE")?,
            ),
        };
        return Ok(Plan::Select(SelectPlan {
            source: Source::One { filter },
            output,
        }));
    }

    let [from] = s.from.as_slice() else {
        return Err(unsupported("multiple FROM items"));
    };
    let (table, qualifier) = target_table(from, catalog)?;
    let scope = Scope {
        columns: &table.columns,
        qualifier: &qualifier,
    };
    let all_columns = |out: &mut Vec<(String, Expr)>| {
        for (i, c) in table.columns.iter().enumerate() {
            out.push((c.name.clone(), Expr::Column(i, c.data_type)));
        }
    };
    let mut output = Vec::new();
    for item in &s.projection {
        match item {
            SelectItem::Wildcard(_) => all_columns(&mut output),
            SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(q), _)
                if q.0.len() == 1 =>
            {
                let ObjectNamePart::Identifier(qi) = &q.0[0] else {
                    return Err(unsupported(&format!("{q}.*")));
                };
                if ident(qi) != qualifier {
                    return Err(Error::new(
                        SqlState::UNDEFINED_TABLE,
                        format!("missing FROM-clause entry for table \"{}\"", ident(qi)),
                    ));
                }
                all_columns(&mut output);
            }
            SelectItem::UnnamedExpr(e) => {
                let bound = Binder {
                    columns: &scope,
                    params,
                }
                .bind(e, None)?;
                output.push((output_name(e), bound));
            }
            SelectItem::ExprWithAlias { expr, alias } => {
                let bound = Binder {
                    columns: &scope,
                    params,
                }
                .bind(expr, None)?;
                output.push((ident(alias), bound));
            }
            other => return Err(unsupported(&format!("select item `{other}`"))),
        }
    }
    let filter = bind_where(&table, &qualifier, s.selection.as_ref(), params)?;
    Ok(Plan::Select(SelectPlan {
        source: Source::Table(Box::new(scan(table, filter)?)),
        output,
    }))
}

// ---------------------------------------------------------------- access paths

/// How an equality `column = constant` can be used for a key lookup.
enum KeyUse {
    Value(Value),
    /// The equality can never hold (NULL, or a value the column cannot hold).
    Never,
    /// Not usable in a key (float columns); the filter still applies.
    NotKeyable,
}

fn key_value(v: Value, ty: DataType) -> KeyUse {
    match (v, ty) {
        (Value::Null, _) => KeyUse::Never,
        (_, DataType::Float8) => KeyUse::NotKeyable,
        (Value::Int(i), t) if t.is_integer() => match expr::cast(Value::Int(i), t, None) {
            Ok(v) => KeyUse::Value(v),
            Err(_) => KeyUse::Never,
        },
        (Value::Float(x), t) if t.is_integer() => {
            if x.fract() == 0.0 && x.is_finite() && x.abs() < 9.3e18 {
                key_value(Value::Int(x as i64), t)
            } else {
                KeyUse::Never
            }
        }
        (Value::Text(s), DataType::Varchar(Some(n))) if s.chars().count() > n as usize => {
            KeyUse::Never
        }
        (v @ Value::Text(_), t) if t.is_string() => KeyUse::Value(v),
        (v @ Value::Bool(_), DataType::Bool) => KeyUse::Value(v),
        _ => KeyUse::NotKeyable,
    }
}

/// Picks the access path for `filter`: a primary key lookup when every key
/// column is fixed by `col = constant`, else the index with the most fixed
/// leading columns, else a full scan. The filter is always re-applied.
fn scan(table: TableDef, filter: Option<Expr>) -> Result<Scan> {
    let access = match &filter {
        None => Access::Scan,
        Some(f) if f.is_constant() => {
            if f.holds(&[], &NoSession)? {
                Access::Scan
            } else {
                Access::Empty
            }
        }
        Some(f) => choose_access(&table, f)?,
    };
    Ok(Scan {
        table,
        access,
        filter,
    })
}

fn choose_access(table: &TableDef, filter: &Expr) -> Result<Access> {
    let mut fixed: BTreeMap<usize, Value> = BTreeMap::new();
    for c in filter.conjuncts() {
        if c.is_constant() {
            if !c.holds(&[], &NoSession)? {
                return Ok(Access::Empty);
            }
            continue;
        }
        let Expr::Compare {
            op: CmpOp::Eq,
            left,
            right,
        } = c
        else {
            continue;
        };
        let (col, other) = match (left.as_ref(), right.as_ref()) {
            (Expr::Column(i, _), o) if o.is_constant() => (*i, o),
            (o, Expr::Column(i, _)) if o.is_constant() => (*i, o),
            _ => continue,
        };
        match key_value(other.eval(&[], &NoSession)?, table.columns[col].data_type) {
            KeyUse::Never => return Ok(Access::Empty),
            KeyUse::NotKeyable => {}
            KeyUse::Value(v) => {
                if let Some(prev) = fixed.get(&col)
                    && expr::compare(prev, &v) != Some(std::cmp::Ordering::Equal)
                {
                    return Ok(Access::Empty); // col = 1 AND col = 2
                }
                fixed.insert(col, v);
            }
        }
    }
    let pk: Option<Vec<Value>> = table
        .primary_key
        .iter()
        .map(|k| fixed.get(k).cloned())
        .collect();
    if let Some(pk) = pk {
        return Ok(Access::Get(pk));
    }
    let leading = |idx: &IndexDef| {
        idx.columns
            .iter()
            .take_while(|c| fixed.contains_key(c))
            .count()
    };
    let best = table
        .indexes
        .iter()
        .map(|idx| {
            (
                leading(idx),
                idx.unique && leading(idx) == idx.columns.len(),
                idx,
            )
        })
        .filter(|(n, _, _)| *n > 0)
        .max_by_key(|(n, full_unique, _)| (*full_unique, *n));
    Ok(match best {
        Some((n, _, idx)) => Access::Index {
            index: idx.clone(),
            values: idx.columns[..n].iter().map(|c| fixed[c].clone()).collect(),
        },
        None => Access::Scan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Plan;

    struct Catalog(TableDef);

    impl CatalogReader for Catalog {
        fn table(&self, name: &str) -> Result<Option<TableDef>> {
            Ok((name == self.0.name).then(|| self.0.clone()))
        }
        fn relation_exists(&self, name: &str) -> Result<bool> {
            Ok(name == self.0.name || self.0.index(name).is_some())
        }
    }

    fn catalog() -> Catalog {
        let mut t = TableDef::new(
            1000,
            "t".into(),
            vec![
                Column::new("id", DataType::Int4, false),
                Column::new("a", DataType::Text, true),
                Column::new("b", DataType::Int8, true),
                Column::new("f", DataType::Float8, true),
            ],
            vec![0],
        )
        .unwrap();
        t.indexes = vec![
            IndexDef {
                id: 1001,
                name: "t_a_b".into(),
                columns: vec![1, 2],
                unique: false,
                constraint: false,
            },
            IndexDef {
                id: 1002,
                name: "t_b_key".into(),
                columns: vec![2],
                unique: true,
                constraint: true,
            },
        ];
        Catalog(t)
    }

    fn access(sql: &str) -> Access {
        let stmt = catasql_parser::parse(sql).unwrap().remove(0);
        match crate::plan(&stmt, &catalog()).unwrap() {
            Plan::Select(SelectPlan {
                source: Source::Table(scan),
                ..
            }) => scan.access,
            other => panic!("unexpected plan {other:?}"),
        }
    }

    fn index_name(a: &Access) -> Option<(&str, usize)> {
        match a {
            Access::Index { index, values } => Some((index.name.as_str(), values.len())),
            _ => None,
        }
    }

    #[test]
    fn picks_primary_key_then_indexes() {
        assert_eq!(
            access("SELECT * FROM t WHERE id = 7"),
            Access::Get(vec![Value::Int(7)])
        );
        assert_eq!(
            access("SELECT * FROM t WHERE 7.0 = id AND a = 'x'"),
            Access::Get(vec![Value::Int(7)])
        );
        // Unique index fully fixed beats a longer non-unique prefix.
        assert_eq!(
            index_name(&access("SELECT * FROM t WHERE a = 'x' AND b = 2")),
            Some(("t_b_key", 1))
        );
        assert_eq!(
            index_name(&access("SELECT * FROM t WHERE a = 'x'")),
            Some(("t_a_b", 1))
        );
        assert_eq!(
            index_name(&access("SELECT * FROM t WHERE b = 2 + 3")),
            Some(("t_b_key", 1))
        );
        // Only leading columns count; ranges and floats fall back to a scan.
        assert_eq!(access("SELECT * FROM t WHERE id > 3"), Access::Scan);
        assert_eq!(access("SELECT * FROM t WHERE f = 1.5"), Access::Scan);
        assert_eq!(
            access("SELECT * FROM t WHERE a = 'x' OR b = 2"),
            Access::Scan
        );
    }

    #[test]
    fn impossible_predicates_read_nothing() {
        assert_eq!(access("SELECT * FROM t WHERE id = 1.5"), Access::Empty);
        assert_eq!(access("SELECT * FROM t WHERE id = NULL"), Access::Empty);
        assert_eq!(
            access("SELECT * FROM t WHERE id = 3000000000"),
            Access::Empty
        );
        assert_eq!(
            access("SELECT * FROM t WHERE id = 1 AND id = 2"),
            Access::Empty
        );
        assert_eq!(
            access("SELECT * FROM t WHERE false AND a = 'x'"),
            Access::Empty
        );
        assert_eq!(access("SELECT * FROM t WHERE 1 = 1"), Access::Scan);
    }
}
