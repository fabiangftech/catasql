//! `SELECT` binding: `FROM` with joins, `WHERE` (pushed down to scans and
//! joins where that keeps the meaning), `GROUP BY`/aggregates/`HAVING`,
//! `DISTINCT`, `ORDER BY` and `LIMIT`/`OFFSET`.
//!
//! The join tree is left-deep, in `FROM` order. Each table's row occupies a
//! fixed range of positions in the joined row (`Rel::offset`), so an
//! expression bound against the whole `FROM` clause stays valid at every
//! level of the tree.
//!
//! **Pushdown rules.** A `WHERE` condition runs as early as possible but
//! never below an outer join that can NULL-extend a table it reads:
//! - one table, never NULL-extended: into that table's scan (where it can
//!   pick an index);
//! - several tables, joined by an inner join: into that join (equalities
//!   become hash keys);
//! - otherwise: a filter right after the join that completes its tables, or
//!   on top when a later `RIGHT`/`FULL` join could NULL-extend them.
//!
//! `ON` conditions stay with their join, except those that read only the
//! join's new table on an inner or `LEFT` join, which go into its scan.

use std::collections::HashSet;

use catasql_catalog::{DataType, TableDef, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{
    self, Distinct, FunctionArg, FunctionArgExpr, FunctionArguments, GroupByExpr, Ident,
    JoinConstraint, JoinOperator, LimitClause, ObjectNamePart, OrderByKind, OrderBySort, Query,
    SelectItem, SelectItemQualifiedWildcardKind, SetExpr, TableFactor, TableWithJoins,
};

use crate::bind::{ident, lookup, object_name, scan};
use crate::expr::{
    AGGREGATES, Binder, CmpOp, Columns, Expr, NoColumns, NoSession, family, is_numeric,
    output_name, type_label,
};
use crate::literal::unsupported;
use crate::node::{AggFunc, Aggregate, JoinKind, Node, SortKey};
use crate::params::Params;
use crate::{CatalogReader, SelectPlan};

// ---------------------------------------------------------------- FROM scope

/// One table of the `FROM` clause.
struct Rel {
    qualifier: String,
    table: TableDef,
    /// Position of its first column in the joined row.
    offset: usize,
}

/// The columns visible to a `SELECT`: every `FROM` table, in order.
#[derive(Default)]
struct FromScope {
    rels: Vec<Rel>,
    /// The right-hand copy of each `USING` column, which unqualified names
    /// and `*` skip.
    hidden: HashSet<usize>,
    /// `USING` columns as `*` lists them first: name and position.
    using: Vec<(String, usize)>,
}

fn undefined_column(name: &str) -> Error {
    Error::new(
        SqlState::UNDEFINED_COLUMN,
        format!("column \"{name}\" does not exist"),
    )
}

fn missing_from(q: &str) -> Error {
    Error::new(
        SqlState::UNDEFINED_TABLE,
        format!("missing FROM-clause entry for table \"{q}\""),
    )
}

impl FromScope {
    fn width(&self) -> usize {
        self.rels
            .last()
            .map_or(0, |r| r.offset + r.table.columns.len())
    }

    fn data_type(&self, pos: usize) -> DataType {
        let r = &self.rels[self.rel_of(pos)];
        r.table.columns[pos - r.offset].data_type
    }

    fn rel_of(&self, pos: usize) -> usize {
        self.rels
            .iter()
            .rposition(|r| r.offset <= pos)
            .expect("position inside the FROM clause")
    }

    /// `table.column` for every position, as PostgreSQL names columns in
    /// grouping errors.
    fn qualified_names(&self) -> Vec<String> {
        self.rels
            .iter()
            .flat_map(|r| {
                r.table
                    .columns
                    .iter()
                    .map(move |c| format!("{}.{}", r.qualifier, c.name))
            })
            .collect()
    }

    fn rel_named(&self, q: &str) -> Result<&Rel> {
        self.rels
            .iter()
            .find(|r| r.qualifier == q)
            .ok_or_else(|| missing_from(q))
    }

    /// Positions of an unqualified column name among tables `0..upto`.
    fn candidates(&self, name: &str, upto: usize) -> Vec<usize> {
        self.rels[..upto]
            .iter()
            .filter_map(|r| {
                r.table
                    .column_index(name)
                    .map(|i| r.offset + i)
                    .filter(|p| !self.hidden.contains(p))
            })
            .collect()
    }

    fn unqualified(&self, name: &str, upto: usize) -> Result<usize> {
        match self.candidates(name, upto).as_slice() {
            [] => Err(undefined_column(name)),
            [p] => Ok(*p),
            _ => Err(Error::new(
                SqlState::new(b"42702"),
                format!("column reference \"{name}\" is ambiguous"),
            )),
        }
    }

    fn position(&self, expr: &ast::Expr) -> Result<Option<usize>> {
        Ok(Some(match expr {
            ast::Expr::Identifier(c) => self.unqualified(&ident(c), self.rels.len())?,
            ast::Expr::CompoundIdentifier(parts) => {
                let (q, c) = match parts.as_slice() {
                    [q, c] => (ident(q), ident(c)),
                    [s, q, c] if ident(s) == "public" => (ident(q), ident(c)),
                    _ => return Err(unsupported(&format!("column reference {expr}"))),
                };
                let rel = self.rel_named(&q)?;
                let i = rel
                    .table
                    .column_index(&c)
                    .ok_or_else(|| undefined_column(&format!("{q}.{c}")))?;
                rel.offset + i
            }
            _ => return Ok(None),
        }))
    }

    /// `*` (all tables) or `q.*`.
    fn star(&self, qualifier: Option<&str>) -> Result<Vec<(String, Expr)>> {
        let col = |r: &Rel, i: usize| {
            let c = &r.table.columns[i];
            (c.name.clone(), Expr::Column(r.offset + i, c.data_type))
        };
        if let Some(q) = qualifier {
            let r = self.rel_named(q)?;
            return Ok((0..r.table.columns.len()).map(|i| col(r, i)).collect());
        }
        if self.rels.is_empty() {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "SELECT * with no tables specified is not valid",
            ));
        }
        let first: HashSet<usize> = self.using.iter().map(|(_, p)| *p).collect();
        let mut out: Vec<(String, Expr)> = self
            .using
            .iter()
            .map(|(n, p)| (n.clone(), Expr::Column(*p, self.data_type(*p))))
            .collect();
        for r in &self.rels {
            for i in 0..r.table.columns.len() {
                let p = r.offset + i;
                if !self.hidden.contains(&p) && !first.contains(&p) {
                    out.push(col(r, i));
                }
            }
        }
        Ok(out)
    }
}

impl Columns for FromScope {
    fn column(&self, expr: &ast::Expr) -> Result<Option<(usize, DataType)>> {
        if is_marker(expr) {
            return Err(Error::new(
                SqlState::new(b"42803"),
                "aggregate functions are not allowed here",
            ));
        }
        Ok(self.position(expr)?.map(|p| (p, self.data_type(p))))
    }
}

// ---------------------------------------------------------------- FROM / joins

/// One step of the left-deep join tree: table `rel` joined to everything
/// before it.
struct Step {
    kind: JoinKind,
    /// `ON` / `USING` conjuncts (positions in the joined row).
    on: Vec<Expr>,
}

fn add_table(
    scope: &mut FromScope,
    factor: &TableFactor,
    catalog: &dyn CatalogReader,
) -> Result<()> {
    let TableFactor::Table {
        name, alias, args, ..
    } = factor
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
    if scope.rels.iter().any(|r| r.qualifier == qualifier) {
        return Err(Error::new(
            SqlState::new(b"42712"),
            format!("table name \"{qualifier}\" specified more than once"),
        ));
    }
    let offset = scope.width();
    scope.rels.push(Rel {
        qualifier,
        table,
        offset,
    });
    Ok(())
}

fn join_kind(op: &JoinOperator) -> Result<(JoinKind, Option<&JoinConstraint>)> {
    Ok(match op {
        JoinOperator::Join(c) | JoinOperator::Inner(c) => (JoinKind::Inner, Some(c)),
        JoinOperator::Left(c) | JoinOperator::LeftOuter(c) => (JoinKind::Left, Some(c)),
        JoinOperator::Right(c) | JoinOperator::RightOuter(c) => (JoinKind::Right, Some(c)),
        JoinOperator::FullOuter(c) => (JoinKind::Full, Some(c)),
        JoinOperator::CrossJoin(JoinConstraint::None) => (JoinKind::Inner, None),
        other => return Err(unsupported(&format!("join {other:?}"))),
    })
}

/// `USING (a, b)`: equalities between the left and right copies; the right
/// copy (left for `RIGHT JOIN`) is hidden from `*` and unqualified names.
fn using_conditions(
    scope: &mut FromScope,
    kind: JoinKind,
    columns: &[ast::ObjectName],
) -> Result<Vec<Expr>> {
    if kind == JoinKind::Full {
        return Err(unsupported("FULL JOIN … USING"));
    }
    let right = scope.rels.len() - 1;
    let mut out = Vec::new();
    for name in columns {
        let [ObjectNamePart::Identifier(i)] = name.0.as_slice() else {
            return Err(unsupported(&format!("USING column {name}")));
        };
        let c = ident(i);
        let l = match scope.candidates(&c, right).as_slice() {
            [p] => *p,
            [] => {
                return Err(Error::new(
                    SqlState::UNDEFINED_COLUMN,
                    format!(
                        "column \"{c}\" specified in USING clause does not exist in left table"
                    ),
                ));
            }
            _ => {
                return Err(Error::new(
                    SqlState::new(b"42702"),
                    format!("common column name \"{c}\" appears more than once in left table"),
                ));
            }
        };
        let rel = &scope.rels[right];
        let r = rel.offset
            + rel.table.column_index(&c).ok_or_else(|| {
                Error::new(
                    SqlState::UNDEFINED_COLUMN,
                    format!(
                        "column \"{c}\" specified in USING clause does not exist in right table"
                    ),
                )
            })?;
        let (lt, rt) = (scope.data_type(l), scope.data_type(r));
        if family(lt) != family(rt) {
            return Err(Error::new(
                SqlState::UNDEFINED_FUNCTION,
                format!(
                    "operator does not exist: {} = {}",
                    type_label(lt),
                    type_label(rt)
                ),
            ));
        }
        let (keep, hide) = if kind == JoinKind::Right {
            (r, l)
        } else {
            (l, r)
        };
        scope.hidden.insert(hide);
        scope.using.push((c, keep));
        out.push(Expr::Compare {
            op: CmpOp::Eq,
            left: Box::new(Expr::Column(l, lt)),
            right: Box::new(Expr::Column(r, rt)),
        });
    }
    Ok(out)
}

/// Binds the `FROM` clause: the scope and one step per table.
fn from_clause(
    from: &[TableWithJoins],
    catalog: &dyn CatalogReader,
    params: &mut Params<'_>,
) -> Result<(FromScope, Vec<Step>)> {
    let mut scope = FromScope::default();
    let mut steps = Vec::new();
    for (n, item) in from.iter().enumerate() {
        add_table(&mut scope, &item.relation, catalog)?;
        steps.push(Step {
            kind: JoinKind::Inner,
            on: Vec::new(),
        });
        for join in &item.joins {
            let (kind, constraint) = join_kind(&join.join_operator)?;
            if n > 0 && matches!(kind, JoinKind::Right | JoinKind::Full) {
                // `a, b RIGHT JOIN c` is `a × (b ⟖ c)`; a left-deep tree
                // would compute `(a × b) ⟖ c` instead.
                return Err(unsupported("RIGHT or FULL JOIN after a comma in FROM"));
            }
            add_table(&mut scope, &join.relation, catalog)?;
            let on = match constraint {
                None => Vec::new(),
                Some(JoinConstraint::On(e)) => {
                    let p = Binder {
                        columns: &scope,
                        params,
                    }
                    .bind_predicate(e, "JOIN/ON")?;
                    p.conjuncts().into_iter().cloned().collect()
                }
                Some(JoinConstraint::Using(cols)) => using_conditions(&mut scope, kind, cols)?,
                Some(JoinConstraint::None) => Vec::new(),
                Some(other) => return Err(unsupported(&format!("join constraint {other:?}"))),
            };
            steps.push(Step { kind, on });
        }
    }
    Ok((scope, steps))
}

/// Whether a hash table can match values of these types by equality of
/// their stored form.
fn hashable(l: DataType, r: DataType) -> bool {
    (l.is_integer() && r.is_integer())
        || (l == DataType::Float8 && r == DataType::Float8)
        || (l.is_string() && r.is_string())
        || (l == DataType::Bool && r == DataType::Bool)
}

/// Builds the join tree for `scope`/`steps` and places the `WHERE`
/// conjuncts (see the module docs).
fn join_tree(scope: &FromScope, mut steps: Vec<Step>, filter: Vec<Expr>) -> Result<Node> {
    let n = scope.rels.len();
    let rel_set = |e: &Expr| -> Vec<usize> {
        let mut v: Vec<usize> = e.columns().iter().map(|p| scope.rel_of(*p)).collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    // A table is NULL-extended above step k by a later RIGHT/FULL join, or
    // at its own step by LEFT/FULL.
    let kinds: Vec<JoinKind> = steps.iter().map(|s| s.kind).collect();
    let extended_later = |k: usize| {
        kinds[k + 1..]
            .iter()
            .any(|k| matches!(k, JoinKind::Right | JoinKind::Full))
    };

    let mut scan_filters: Vec<Vec<Expr>> = vec![Vec::new(); n];
    let mut after_join: Vec<Vec<Expr>> = vec![Vec::new(); n];
    let mut on_top = Vec::new();

    for c in filter {
        let rels = rel_set(&c);
        let Some(&k) = rels.last() else {
            // A constant: in the first scan it can turn into an empty read,
            // unless a RIGHT/FULL join could produce rows without that table.
            if extended_later(0) {
                on_top.push(c);
            } else {
                scan_filters[0].push(c);
            }
            continue;
        };
        if extended_later(k) {
            on_top.push(c);
        } else if rels.len() == 1 && matches!(kinds[k], JoinKind::Inner | JoinKind::Right) {
            scan_filters[k].push(c);
        } else if kinds[k] == JoinKind::Inner && k > 0 {
            steps[k].on.push(c);
        } else {
            after_join[k].push(c);
        }
    }
    // ON conditions that read only the new table of an inner or LEFT join
    // filter that table's input.
    for (k, step) in steps.iter_mut().enumerate() {
        if matches!(step.kind, JoinKind::Inner | JoinKind::Left) {
            let (own, rest): (Vec<Expr>, Vec<Expr>) = std::mem::take(&mut step.on)
                .into_iter()
                .partition(|c| rel_set(c) == [k]);
            scan_filters[k].extend(own);
            step.on = rest;
        }
    }

    let mut tree: Option<Node> = None;
    for (k, step) in steps.into_iter().enumerate() {
        let rel = &scope.rels[k];
        let offset = rel.offset;
        let local = Expr::and_all(
            std::mem::take(&mut scan_filters[k])
                .iter()
                .map(|e| e.map_columns(&|p| p - offset))
                .collect(),
        );
        let right = Node::Scan {
            scan: Box::new(scan(rel.table.clone(), local)?),
            alias: rel.qualifier.clone(),
        };
        let joined = match tree.take() {
            None => right,
            Some(left) => {
                let (mut left_keys, mut right_keys, mut residual) =
                    (Vec::new(), Vec::new(), Vec::new());
                for c in step.on {
                    if let Expr::Compare {
                        op: CmpOp::Eq,
                        left: a,
                        right: b,
                    } = &c
                    {
                        let side = |e: &Expr| {
                            let cols = e.columns();
                            if cols.is_empty() {
                                None
                            } else if cols.iter().all(|p| *p >= offset) {
                                Some(true)
                            } else if cols.iter().all(|p| *p < offset) {
                                Some(false)
                            } else {
                                None
                            }
                        };
                        let pair = match (side(a), side(b)) {
                            (Some(false), Some(true)) => Some((a, b)),
                            (Some(true), Some(false)) => Some((b, a)),
                            _ => None,
                        };
                        if let Some((l, r)) = pair
                            && hashable(l.data_type(), r.data_type())
                        {
                            left_keys.push((**l).clone());
                            right_keys.push(r.map_columns(&|p| p - offset));
                            continue;
                        }
                    }
                    residual.push(c);
                }
                let residual = Expr::and_all(residual);
                if left_keys.is_empty() {
                    Node::NestedLoop {
                        left: Box::new(left),
                        right: Box::new(right),
                        kind: step.kind,
                        on: residual,
                    }
                } else {
                    Node::HashJoin {
                        left: Box::new(left),
                        right: Box::new(right),
                        kind: step.kind,
                        left_keys,
                        right_keys,
                        residual,
                    }
                }
            }
        };
        tree = Some(match Expr::and_all(std::mem::take(&mut after_join[k])) {
            Some(predicate) => Node::Filter {
                input: Box::new(joined),
                predicate,
            },
            None => joined,
        });
    }
    let tree = tree.expect("FROM has at least one table");
    Ok(match Expr::and_all(on_top) {
        Some(predicate) => Node::Filter {
            input: Box::new(tree),
            predicate,
        },
        None => tree,
    })
}

// ---------------------------------------------------------------- AST rewriting

/// Prefix of the marker identifiers that stand for a group key (`g`) or an
/// aggregate (`a`) once the select list is rewritten. No SQL identifier can
/// contain it.
const MARK: char = '\u{1}';

fn marker(kind: char, i: usize) -> ast::Expr {
    ast::Expr::Identifier(Ident::with_quote('"', format!("{MARK}{kind}{i}")))
}

fn is_marker(e: &ast::Expr) -> bool {
    matches!(e, ast::Expr::Identifier(i) if i.value.starts_with(MARK))
}

fn parse_marker(e: &ast::Expr) -> Option<(char, usize)> {
    let ast::Expr::Identifier(i) = e else {
        return None;
    };
    let rest = i.value.strip_prefix(MARK)?;
    let kind = rest.chars().next()?;
    Some((kind, rest[1..].parse().ok()?))
}

/// Rewrites `e` top-down: where `f` returns a replacement, it is used and
/// not descended into. Only the expression forms the binder supports are
/// descended into; anything else is left for the binder to reject.
fn rewrite(
    e: &ast::Expr,
    f: &mut dyn FnMut(&ast::Expr) -> Result<Option<ast::Expr>>,
) -> Result<ast::Expr> {
    use ast::Expr as A;
    if let Some(r) = f(e)? {
        return Ok(r);
    }
    let mut out = e.clone();
    let sub = |b: &mut Box<A>, f: &mut dyn FnMut(&A) -> Result<Option<A>>| -> Result<()> {
        **b = rewrite(b, f)?;
        Ok(())
    };
    match &mut out {
        A::Nested(x) | A::IsNull(x) | A::IsNotNull(x) => sub(x, f)?,
        A::UnaryOp { expr, .. } | A::Cast { expr, .. } => sub(expr, f)?,
        A::BinaryOp { left, right, .. } => {
            sub(left, f)?;
            sub(right, f)?;
        }
        A::Between {
            expr, low, high, ..
        } => {
            sub(expr, f)?;
            sub(low, f)?;
            sub(high, f)?;
        }
        A::In {
            expr,
            target: ast::InTarget::List(list),
            ..
        } => {
            sub(expr, f)?;
            for item in list {
                *item = rewrite(item, f)?;
            }
        }
        A::Function(func) => {
            if let FunctionArguments::List(l) = &mut func.args {
                for a in &mut l.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) = a {
                        *x = rewrite(x, f)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(out)
}

fn aggregate_name(e: &ast::Expr) -> Option<String> {
    let ast::Expr::Function(f) = e else {
        return None;
    };
    let name = f.name.to_string().to_ascii_lowercase();
    let name = name.strip_prefix("pg_catalog.").unwrap_or(&name).to_owned();
    AGGREGATES.contains(&name.as_str()).then_some(name)
}

fn contains_aggregate(e: &ast::Expr) -> Result<bool> {
    let mut found = false;
    rewrite(e, &mut |x| {
        if aggregate_name(x).is_some() {
            found = true;
            return Ok(Some(x.clone()));
        }
        Ok(None)
    })?;
    Ok(found)
}

/// The text of `e` with unquoted identifiers lower-cased, to recognise a
/// `GROUP BY` expression repeated in the select list.
fn normalized(e: &ast::Expr) -> Result<String> {
    Ok(rewrite(e, &mut |x| {
        Ok(match x {
            ast::Expr::Identifier(i) if i.quote_style.is_none() => Some(ast::Expr::Identifier(
                Ident::new(i.value.to_ascii_lowercase()),
            )),
            ast::Expr::CompoundIdentifier(parts) => Some(ast::Expr::CompoundIdentifier(
                parts
                    .iter()
                    .map(|i| {
                        if i.quote_style.is_none() {
                            Ident::new(i.value.to_ascii_lowercase())
                        } else {
                            i.clone()
                        }
                    })
                    .collect(),
            )),
            _ => None,
        })
    })?
    .to_string())
}

// ---------------------------------------------------------------- grouping

/// State of a grouped query: group keys and aggregates collected so far.
struct Grouping {
    keys: Vec<Expr>,
    /// For each key: its column position when it is a plain column, and its
    /// normalized text.
    key_columns: Vec<Option<usize>>,
    key_texts: Vec<String>,
    aggregates: Vec<Aggregate>,
    /// Normalized text of each aggregate call, to reuse duplicates.
    aggregate_texts: Vec<String>,
}

/// Columns after aggregation: markers for keys and aggregates; any other
/// column reference is an error.
struct GroupScope<'a> {
    from: &'a dyn Columns,
    grouping: &'a Grouping,
    names: &'a [String],
}

impl Columns for GroupScope<'_> {
    fn column(&self, expr: &ast::Expr) -> Result<Option<(usize, DataType)>> {
        if let Some((kind, i)) = parse_marker(expr) {
            let g = &self.grouping;
            return Ok(Some(match kind {
                'g' => (i, g.keys[i].data_type()),
                _ => (g.keys.len() + i, g.aggregates[i].ty),
            }));
        }
        match self.from.column(expr)? {
            None => Ok(None),
            Some((p, _)) => Err(Error::new(
                SqlState::new(b"42803"),
                format!(
                    "column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function",
                    self.names
                        .get(p)
                        .cloned()
                        .unwrap_or_else(|| expr.to_string())
                ),
            )),
        }
    }
}

fn function_name_error(name: &str, t: Option<DataType>) -> Error {
    Error::new(
        SqlState::UNDEFINED_FUNCTION,
        format!(
            "function {name}({}) does not exist",
            t.map_or_else(String::new, type_label)
        ),
    )
}

/// Binds one aggregate call; its argument and filter read the input row.
fn bind_aggregate(
    name: &str,
    f: &ast::Function,
    from: &dyn Columns,
    params: &mut Params<'_>,
) -> Result<Aggregate> {
    if f.over.is_some() {
        return Err(unsupported("window functions"));
    }
    if !f.within_group.is_empty() || f.null_treatment.is_some() {
        return Err(unsupported(&format!("{name} with WITHIN GROUP / NULLS")));
    }
    let (distinct, args): (bool, Vec<&FunctionArgExpr>) = match &f.args {
        FunctionArguments::List(l) => {
            if !l.clauses.is_empty() {
                return Err(unsupported(&format!("{name} with ORDER BY")));
            }
            let args = l
                .args
                .iter()
                .map(|a| match a {
                    FunctionArg::Unnamed(x) => Ok(x),
                    other => Err(unsupported(&format!("argument {other}"))),
                })
                .collect::<Result<_>>()?;
            (
                matches!(
                    l.duplicate_treatment,
                    Some(ast::DuplicateTreatment::Distinct)
                ),
                args,
            )
        }
        FunctionArguments::None => (false, Vec::new()),
        FunctionArguments::Subquery(_) => return Err(unsupported("subquery as an argument")),
    };
    let filter = match &f.filter {
        None => None,
        Some(e) => {
            if contains_aggregate(e)? {
                return Err(nested_aggregate());
            }
            Some(
                Binder {
                    columns: from,
                    params,
                }
                .bind_predicate(e, "FILTER")?,
            )
        }
    };
    let arg = match args.as_slice() {
        [FunctionArgExpr::Wildcard] if name == "count" && !distinct => None,
        [FunctionArgExpr::Expr(e)] => {
            if contains_aggregate(e)? {
                return Err(nested_aggregate());
            }
            Some(
                Binder {
                    columns: from,
                    params,
                }
                .bind(e, None)?,
            )
        }
        _ => return Err(function_name_error(name, None)),
    };
    let t = arg.as_ref().map(Expr::data_type);
    let (func, ty) = match (name, t) {
        ("count", None) => (AggFunc::CountStar, DataType::Int8),
        ("count", Some(_)) => (AggFunc::Count, DataType::Int8),
        // PostgreSQL returns numeric for sum(bigint) and avg(integer);
        // CataSQL has no numeric type yet (see the docs).
        ("sum", Some(t)) if t.is_integer() => (AggFunc::Sum, DataType::Int8),
        ("sum", Some(DataType::Float8)) => (AggFunc::Sum, DataType::Float8),
        ("avg", Some(t)) if is_numeric(t) => (AggFunc::Avg, DataType::Float8),
        ("min" | "max", Some(t)) if is_numeric(t) || t.is_string() => (
            if name == "min" {
                AggFunc::Min
            } else {
                AggFunc::Max
            },
            t,
        ),
        ("bool_and" | "every", Some(DataType::Bool)) => (AggFunc::BoolAnd, DataType::Bool),
        ("bool_or", Some(DataType::Bool)) => (AggFunc::BoolOr, DataType::Bool),
        _ => return Err(function_name_error(name, t)),
    };
    Ok(Aggregate {
        func,
        arg,
        distinct,
        filter,
        ty,
    })
}

fn nested_aggregate() -> Error {
    Error::new(
        SqlState::new(b"42803"),
        "aggregate function calls cannot be nested",
    )
}

impl Grouping {
    /// Rewrites a select-list, `HAVING` or `ORDER BY` expression so that
    /// group keys and aggregate calls become markers, registering new
    /// aggregates on the way.
    fn rewrite(
        &mut self,
        e: &ast::Expr,
        from: &FromScopeOrNone<'_>,
        params: &mut Params<'_>,
    ) -> Result<ast::Expr> {
        rewrite(e, &mut |x| {
            if let Some(name) = aggregate_name(x) {
                let ast::Expr::Function(f) = x else {
                    unreachable!("aggregate_name matched a function")
                };
                let text = normalized(x)?;
                let i = match self.aggregate_texts.iter().position(|t| *t == text) {
                    Some(i) => i,
                    None => {
                        let agg = bind_aggregate(&name, f, from.columns(), params)?;
                        self.aggregates.push(agg);
                        self.aggregate_texts.push(text);
                        self.aggregates.len() - 1
                    }
                };
                return Ok(Some(marker('a', i)));
            }
            if let Some(p) = from.position(x)? {
                if let Some(i) = self.key_columns.iter().position(|c| *c == Some(p)) {
                    return Ok(Some(marker('g', i)));
                }
                return Ok(None);
            }
            if matches!(x, ast::Expr::Value(_)) {
                return Ok(None);
            }
            let text = normalized(x)?;
            Ok(self
                .key_texts
                .iter()
                .position(|t| *t == text)
                .map(|i| marker('g', i)))
        })
    }
}

/// The `FROM` scope, or none for `SELECT` without `FROM`.
enum FromScopeOrNone<'a> {
    From(&'a FromScope),
    None,
}

impl FromScopeOrNone<'_> {
    fn columns(&self) -> &dyn Columns {
        match self {
            FromScopeOrNone::From(s) => *s,
            FromScopeOrNone::None => &NoColumns,
        }
    }

    fn position(&self, e: &ast::Expr) -> Result<Option<usize>> {
        match self {
            // A reference that does not resolve is reported when binding.
            FromScopeOrNone::From(s) => Ok(s.position(e).ok().flatten()),
            FromScopeOrNone::None => Ok(None),
        }
    }

    fn names(&self) -> Vec<String> {
        match self {
            FromScopeOrNone::From(s) => s.qualified_names(),
            FromScopeOrNone::None => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- SELECT

fn constant_count(
    e: &ast::Expr,
    params: &mut Params<'_>,
    what: &str,
    state: &'static [u8; 5],
) -> Result<Option<u64>> {
    let bound = Binder {
        columns: &NoColumns,
        params,
    }
    .bind(e, Some(DataType::Int8))?;
    if bound.has_params() {
        // Generic planning: the count is needed now.
        params.needs_values = true;
        return Ok(None);
    }
    if !bound.data_type().is_integer() {
        return Err(Error::new(
            SqlState::DATATYPE_MISMATCH,
            format!(
                "argument of {what} must be type bigint, not type {}",
                bound.data_type()
            ),
        ));
    }
    match bound.eval(&[], &NoSession)? {
        Value::Null => Ok(None),
        Value::Int(n) if n < 0 => Err(Error::new(
            SqlState::new(state),
            format!("{what} must not be negative"),
        )),
        Value::Int(n) => Ok(Some(n as u64)),
        other => Err(Error::internal(format!("{what} evaluated to {other:?}"))),
    }
}

/// `LIMIT`/`OFFSET`/`FETCH FIRST`: `(limit, offset)`.
fn limits(q: &Query, params: &mut Params<'_>) -> Result<(Option<u64>, u64)> {
    let (mut limit, mut offset) = (None, 0);
    match &q.limit_clause {
        None => {}
        Some(LimitClause::LimitOffset {
            limit: l,
            offset: o,
            limit_by,
        }) => {
            if !limit_by.is_empty() {
                return Err(unsupported("LIMIT BY"));
            }
            if let Some(l) = l {
                limit = constant_count(l, params, "LIMIT", b"2201W")?;
            }
            if let Some(o) = o {
                offset = constant_count(&o.value, params, "OFFSET", b"2201X")?.unwrap_or(0);
            }
        }
        Some(LimitClause::OffsetCommaLimit { .. }) => {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "LIMIT #,# syntax is not supported; use separate LIMIT and OFFSET clauses",
            ));
        }
    }
    if let Some(fetch) = &q.fetch {
        if fetch.with_ties || fetch.percent {
            return Err(unsupported("FETCH … WITH TIES / PERCENT"));
        }
        limit = match &fetch.quantity {
            None => Some(1),
            Some(e) => constant_count(e, params, "FETCH FIRST", b"2201W")?,
        };
    }
    Ok((limit, offset))
}

pub(crate) fn select(
    q: &Query,
    catalog: &dyn CatalogReader,
    params: &mut Params<'_>,
) -> Result<SelectPlan> {
    if q.with.is_some() || !q.locks.is_empty() || q.for_clause.is_some() {
        return Err(unsupported("WITH / FOR UPDATE"));
    }
    let SetExpr::Select(s) = q.body.as_ref() else {
        return Err(unsupported("set operations and VALUES as a query"));
    };
    if s.into.is_some() || !s.lateral_views.is_empty() || s.top.is_some() {
        return Err(unsupported("SELECT INTO / TOP"));
    }
    let distinct = match &s.distinct {
        None | Some(Distinct::All) => false,
        Some(Distinct::Distinct) => true,
        Some(other) => return Err(unsupported(&format!("{other}"))),
    };

    // FROM and WHERE.
    let (scope, input) = if s.from.is_empty() {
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
        let node = match filter {
            None => Node::One,
            Some(predicate) => Node::Filter {
                input: Box::new(Node::One),
                predicate,
            },
        };
        (None, node)
    } else {
        let (scope, steps) = from_clause(&s.from, catalog, params)?;
        let filter = match &s.selection {
            None => Vec::new(),
            Some(w) => Binder {
                columns: &scope,
                params,
            }
            .bind_predicate(w, "WHERE")?
            .conjuncts()
            .into_iter()
            .cloned()
            .collect(),
        };
        let tree = join_tree(&scope, steps, filter)?;
        (Some(scope), tree)
    };
    let from = match &scope {
        Some(s) => FromScopeOrNone::From(s),
        None => FromScopeOrNone::None,
    };
    let input_names = from.names();

    // The select list, with `*` expanded.
    enum Item<'a> {
        Expr(&'a ast::Expr, String),
        Bound(String, Expr),
    }
    let mut items = Vec::new();
    for item in &s.projection {
        match item {
            SelectItem::UnnamedExpr(e) => items.push(Item::Expr(e, output_name(e))),
            SelectItem::ExprWithAlias { expr, alias } => items.push(Item::Expr(expr, ident(alias))),
            SelectItem::Wildcard(_) => match &scope {
                Some(sc) => {
                    items.extend(sc.star(None)?.into_iter().map(|(n, e)| Item::Bound(n, e)))
                }
                None => {
                    return Err(Error::new(
                        SqlState::SYNTAX_ERROR,
                        "SELECT * with no tables specified is not valid",
                    ));
                }
            },
            SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(q), _) => {
                let [ObjectNamePart::Identifier(qi)] = q.0.as_slice() else {
                    return Err(unsupported(&format!("{q}.*")));
                };
                let sc = scope.as_ref().ok_or_else(|| missing_from(&ident(qi)))?;
                items.extend(
                    sc.star(Some(&ident(qi)))?
                        .into_iter()
                        .map(|(n, e)| Item::Bound(n, e)),
                );
            }
            other => return Err(unsupported(&format!("select item `{other}`"))),
        }
    }

    let group_exprs: Vec<&ast::Expr> = match &s.group_by {
        GroupByExpr::Expressions(e, modifiers) if modifiers.is_empty() => e.iter().collect(),
        _ => return Err(unsupported("GROUP BY ALL / ROLLUP / CUBE")),
    };
    let order_exprs: Vec<&ast::OrderByExpr> = match &q.order_by {
        None => Vec::new(),
        Some(o) => match &o.kind {
            OrderByKind::Expressions(e) if o.interpolate.is_none() => e.iter().collect(),
            _ => return Err(unsupported("ORDER BY ALL / INTERPOLATE")),
        },
    };
    let mut any_aggregate = false;
    for item in &items {
        if let Item::Expr(e, _) = item {
            any_aggregate |= contains_aggregate(e)?;
        }
    }
    for o in &order_exprs {
        any_aggregate |= contains_aggregate(&o.expr)?;
    }
    let grouped = !group_exprs.is_empty() || s.having.is_some() || any_aggregate;

    let output_names: Vec<String> = items
        .iter()
        .map(|i| match i {
            Item::Expr(_, n) | Item::Bound(n, _) => n.clone(),
        })
        .collect();
    let mut outputs: Vec<Expr>;
    let mut node;
    // Each ORDER BY expression bound in the scope of the select list. An
    // error is kept rather than raised: it does not matter when the item
    // turns out to be an output name or position.
    let order_bound: Vec<Result<Expr>>;

    if grouped {
        let mut g = Grouping {
            keys: Vec::new(),
            key_columns: Vec::new(),
            key_texts: Vec::new(),
            aggregates: Vec::new(),
            aggregate_texts: Vec::new(),
        };
        for e in &group_exprs {
            // GROUP BY 2 or GROUP BY <output name> refer to the select list.
            let resolved: &ast::Expr = match e {
                ast::Expr::Value(v) if matches!(v.value, ast::Value::Number(..)) => {
                    let n: usize = v.value.to_string().parse().unwrap_or(0);
                    match items.get(n.wrapping_sub(1)) {
                        Some(Item::Expr(x, _)) => x,
                        Some(Item::Bound(..)) => {
                            return Err(unsupported("GROUP BY position of a * column"));
                        }
                        None => {
                            return Err(Error::new(
                                SqlState::new(b"42P10"),
                                format!("GROUP BY position {n} is not in select list"),
                            ));
                        }
                    }
                }
                ast::Expr::Identifier(i) if from.position(e)?.is_none() => {
                    let name = ident(i);
                    match items
                        .iter()
                        .find(|it| matches!(it, Item::Expr(_, n) if *n == name))
                    {
                        Some(Item::Expr(x, _)) => x,
                        _ => e,
                    }
                }
                _ => e,
            };
            if contains_aggregate(resolved)? {
                return Err(Error::new(
                    SqlState::new(b"42803"),
                    "aggregate functions are not allowed in GROUP BY",
                ));
            }
            let key = Binder {
                columns: from.columns(),
                params,
            }
            .bind(resolved, None)?;
            g.key_columns.push(match key {
                Expr::Column(p, _) => Some(p),
                _ => None,
            });
            g.key_texts.push(normalized(resolved)?);
            g.keys.push(key);
        }
        // Rewrite everything that is evaluated after aggregation first, so
        // that all aggregates are known before binding.
        let mut rewritten_items = Vec::with_capacity(items.len());
        for item in &items {
            rewritten_items.push(match item {
                Item::Expr(e, _) => Some(g.rewrite(e, &from, params)?),
                Item::Bound(..) => None,
            });
        }
        let having = match &s.having {
            Some(h) => Some(g.rewrite(h, &from, params)?),
            None => None,
        };
        let mut rewritten_order = Vec::with_capacity(order_exprs.len());
        for o in &order_exprs {
            rewritten_order.push(g.rewrite(&o.expr, &from, params)?);
        }
        let gs = GroupScope {
            from: from.columns(),
            grouping: &g,
            names: &input_names,
        };
        outputs = Vec::with_capacity(items.len());
        for (item, rewritten) in items.iter().zip(&rewritten_items) {
            outputs.push(match (item, rewritten) {
                (_, Some(r)) => Binder {
                    columns: &gs,
                    params,
                }
                .bind(r, None)?,
                (Item::Bound(_, Expr::Column(p, _)), None) => {
                    // `*` in a grouped query: every column must be a key.
                    match g.key_columns.iter().position(|c| *c == Some(*p)) {
                        Some(i) => Expr::Column(i, g.keys[i].data_type()),
                        None => {
                            return Err(Error::new(
                                SqlState::new(b"42803"),
                                format!(
                                    "column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function",
                                    input_names[*p]
                                ),
                            ));
                        }
                    }
                }
                _ => return Err(Error::internal("unexpected select item")),
            });
        }
        let having = match having {
            Some(h) => Some(
                Binder {
                    columns: &gs,
                    params,
                }
                .bind_predicate(&h, "HAVING")?,
            ),
            None => None,
        };
        order_bound = rewritten_order
            .iter()
            .map(|r| {
                Binder {
                    columns: &gs,
                    params,
                }
                .bind(r, None)
            })
            .collect();
        node = Node::Aggregate {
            input: Box::new(input),
            group_by: g.keys.clone(),
            aggregates: g.aggregates.clone(),
        };
        if let Some(predicate) = having {
            node = Node::Filter {
                input: Box::new(node),
                predicate,
            };
        }
    } else {
        outputs = Vec::with_capacity(items.len());
        for item in &items {
            outputs.push(match item {
                Item::Expr(e, _) => Binder {
                    columns: from.columns(),
                    params,
                }
                .bind(e, None)?,
                Item::Bound(_, e) => e.clone(),
            });
        }
        node = input;
        order_bound = order_exprs
            .iter()
            .map(|o| {
                Binder {
                    columns: from.columns(),
                    params,
                }
                .bind(&o.expr, None)
            })
            .collect();
    }

    // ORDER BY: a position, an output name, or an expression (computed as a
    // hidden extra column when it is not in the select list).
    let visible = outputs.len();
    let mut keys = Vec::with_capacity(order_exprs.len());
    for (o, bound) in order_exprs.iter().zip(order_bound) {
        let desc = match o.options.sort {
            None | Some(OrderBySort::Asc) => false,
            Some(OrderBySort::Desc) => true,
            Some(_) => return Err(unsupported("ORDER BY … USING")),
        };
        let nulls_first = o.options.nulls_first.unwrap_or(desc);
        let by_position = match &o.expr {
            ast::Expr::Value(v) if matches!(v.value, ast::Value::Number(..)) => {
                let n: usize = v.value.to_string().parse().unwrap_or(0);
                if n == 0 || n > visible {
                    return Err(Error::new(
                        SqlState::new(b"42P10"),
                        format!("ORDER BY position {n} is not in select list"),
                    ));
                }
                Some(n - 1)
            }
            ast::Expr::Identifier(i) => {
                let name = ident(i);
                let hits: Vec<usize> = output_names
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| **n == name)
                    .map(|(i, _)| i)
                    .collect();
                match hits.as_slice() {
                    [] => None,
                    [p] => Some(*p),
                    _ => {
                        return Err(Error::new(
                            SqlState::new(b"42702"),
                            format!("ORDER BY \"{name}\" is ambiguous"),
                        ));
                    }
                }
            }
            _ => None,
        };
        let pos = match by_position {
            Some(p) => p,
            None => {
                let e = bound?;
                match outputs.iter().position(|x| *x == e) {
                    Some(p) => p,
                    None if distinct => {
                        return Err(Error::new(
                            SqlState::new(b"42P10"),
                            "for SELECT DISTINCT, ORDER BY expressions must appear in select list",
                        ));
                    }
                    None => {
                        outputs.push(e);
                        outputs.len() - 1
                    }
                }
            }
        };
        keys.push(SortKey {
            expr: Expr::Column(pos, outputs[pos].data_type()),
            desc,
            nulls_first,
        });
    }

    let columns: Vec<(String, DataType)> = output_names
        .into_iter()
        .zip(&outputs)
        .map(|(n, e)| (n, e.data_type()))
        .collect();
    let width = outputs.len();
    node = Node::Project {
        input: Box::new(node),
        exprs: outputs,
    };
    if distinct {
        node = Node::Distinct {
            input: Box::new(node),
        };
    }
    if !keys.is_empty() {
        node = Node::Sort {
            input: Box::new(node),
            keys,
        };
    }
    let (limit, offset) = limits(q, params)?;
    if limit.is_some() || offset > 0 {
        node = Node::Limit {
            input: Box::new(node),
            limit,
            offset,
        };
    }
    if width > visible {
        node = Node::Project {
            input: Box::new(node),
            exprs: columns
                .iter()
                .enumerate()
                .map(|(i, (_, t))| Expr::Column(i, *t))
                .collect(),
        };
    }
    Ok(SelectPlan {
        root: node,
        columns,
    })
}
