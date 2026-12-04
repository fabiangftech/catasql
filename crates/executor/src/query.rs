//! Executes a `SELECT` operator tree ([`Node`]).
//!
//! Every node materializes its rows (v0.1 favours simplicity over memory).
//! When `counts` is set, each node records how many rows it produced, in
//! preorder, for `EXPLAIN ANALYZE`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use catasql_catalog::Value;
use catasql_core::{Error, Result, SqlState};
use catasql_planner::{AggFunc, Aggregate, EvalContext, Expr, JoinKind, Node, SortKey, compare};
use catasql_storage::KvEngine;
use catasql_transaction::Transaction;

use crate::exec::fetch;

type Row = Vec<Value>;

/// A value as a hash key: NULLs equal each other (as `GROUP BY` and
/// `DISTINCT` require), `-0.0` equals `0.0` and every NaN is the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Null,
    Bool(bool),
    Int(i64),
    Float(u64),
    Text(String),
}

fn key(v: &Value) -> Key {
    match v {
        Value::Null => Key::Null,
        Value::Bool(b) => Key::Bool(*b),
        Value::Int(i) => Key::Int(*i),
        Value::Float(x) => Key::Float(if x.is_nan() {
            f64::NAN.to_bits()
        } else if *x == 0.0 {
            0f64.to_bits()
        } else {
            x.to_bits()
        }),
        Value::Text(s) => Key::Text(s.clone()),
    }
}

fn row_key(values: &[Value]) -> Vec<Key> {
    values.iter().map(key).collect()
}

pub(crate) struct Runner<'a, E: KvEngine> {
    pub(crate) txn: &'a Transaction<E>,
    pub(crate) ctx: &'a dyn EvalContext,
    /// Rows produced per node, in preorder (`EXPLAIN ANALYZE`).
    pub(crate) counts: Option<Vec<u64>>,
}

fn size(node: &Node) -> usize {
    1 + node.children().into_iter().map(size).sum::<usize>()
}

impl<E: KvEngine> Runner<'_, E> {
    pub(crate) fn rows(&mut self, root: &Node) -> Result<Vec<Row>> {
        if self.counts.is_some() {
            self.counts = Some(vec![0; size(root)]);
        }
        self.run(root, 0)
    }

    fn run(&mut self, node: &Node, id: usize) -> Result<Vec<Row>> {
        let rows = self.produce(node, id)?;
        if let Some(c) = &mut self.counts {
            c[id] = rows.len() as u64;
        }
        Ok(rows)
    }

    fn produce(&mut self, node: &Node, id: usize) -> Result<Vec<Row>> {
        let ctx = self.ctx;
        Ok(match node {
            Node::One => vec![Vec::new()],
            Node::Scan { scan, .. } => fetch(self.txn, scan, ctx)?
                .into_iter()
                .map(|(_, row)| row)
                .collect(),
            Node::Filter { input, predicate } => {
                let mut out = Vec::new();
                for row in self.run(input, id + 1)? {
                    if predicate.holds(&row, ctx)? {
                        out.push(row);
                    }
                }
                out
            }
            Node::Project { input, exprs } => self
                .run(input, id + 1)?
                .iter()
                .map(|row| exprs.iter().map(|e| e.eval(row, ctx)).collect())
                .collect::<Result<_>>()?,
            Node::NestedLoop {
                left,
                right,
                kind,
                on,
            } => {
                let l = self.run(left, id + 1)?;
                let r = self.run(right, id + 1 + size(left))?;
                let mut pairs = Vec::new();
                for (i, a) in l.iter().enumerate() {
                    for (j, b) in r.iter().enumerate() {
                        let row = concat(a, b);
                        if on.as_ref().map_or(Ok(true), |e| e.holds(&row, ctx))? {
                            pairs.push((i, j, row));
                        }
                    }
                }
                outer(pairs, &l, &r, *kind, left.width(), right.width())
            }
            Node::HashJoin {
                left,
                right,
                kind,
                left_keys,
                right_keys,
                residual,
            } => {
                let l = self.run(left, id + 1)?;
                let r = self.run(right, id + 1 + size(left))?;
                // A NULL key never matches, so such rows are not hashed.
                let keys_of = |row: &Row, exprs: &[Expr]| -> Result<Option<Vec<Key>>> {
                    let vals = exprs
                        .iter()
                        .map(|e| e.eval(row, ctx))
                        .collect::<Result<Vec<_>>>()?;
                    Ok((!vals.iter().any(Value::is_null)).then(|| row_key(&vals)))
                };
                let mut table: HashMap<Vec<Key>, Vec<usize>> = HashMap::new();
                for (j, b) in r.iter().enumerate() {
                    if let Some(k) = keys_of(b, right_keys)? {
                        table.entry(k).or_default().push(j);
                    }
                }
                let mut pairs = Vec::new();
                for (i, a) in l.iter().enumerate() {
                    let Some(k) = keys_of(a, left_keys)? else {
                        continue;
                    };
                    for &j in table.get(&k).map(Vec::as_slice).unwrap_or(&[]) {
                        let row = concat(a, &r[j]);
                        if residual.as_ref().map_or(Ok(true), |e| e.holds(&row, ctx))? {
                            pairs.push((i, j, row));
                        }
                    }
                }
                outer(pairs, &l, &r, *kind, left.width(), right.width())
            }
            Node::Aggregate {
                input,
                group_by,
                aggregates,
            } => {
                let rows = self.run(input, id + 1)?;
                aggregate(&rows, group_by, aggregates, ctx)?
            }
            Node::Distinct { input } => {
                let mut seen = HashSet::new();
                self.run(input, id + 1)?
                    .into_iter()
                    .filter(|row| seen.insert(row_key(row)))
                    .collect()
            }
            Node::Sort { input, keys } => {
                let rows = self.run(input, id + 1)?;
                sort(rows, keys, ctx)?
            }
            Node::Limit {
                input,
                limit,
                offset,
            } => {
                let rows = self.run(input, id + 1)?;
                let skip = usize::try_from(*offset).unwrap_or(usize::MAX);
                let take = limit.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(usize::MAX));
                rows.into_iter().skip(skip).take(take).collect()
            }
        })
    }
}

fn concat(a: &[Value], b: &[Value]) -> Row {
    let mut row = Vec::with_capacity(a.len() + b.len());
    row.extend_from_slice(a);
    row.extend_from_slice(b);
    row
}

/// Adds the NULL-extended rows an outer join keeps: unmatched left rows for
/// LEFT/FULL, unmatched right rows for RIGHT/FULL. `pairs` are the matches
/// `(left index, right index, joined row)` in left-major order.
fn outer(
    pairs: Vec<(usize, usize, Row)>,
    l: &[Row],
    r: &[Row],
    kind: JoinKind,
    lw: usize,
    rw: usize,
) -> Vec<Row> {
    if kind == JoinKind::Inner {
        return pairs.into_iter().map(|(_, _, row)| row).collect();
    }
    let mut left_hit = vec![false; l.len()];
    let mut right_hit = vec![false; r.len()];
    for (i, j, _) in &pairs {
        left_hit[*i] = true;
        right_hit[*j] = true;
    }
    let keep_left = matches!(kind, JoinKind::Left | JoinKind::Full);
    let keep_right = matches!(kind, JoinKind::Right | JoinKind::Full);
    let mut out = Vec::with_capacity(pairs.len());
    let mut pairs = pairs.into_iter().peekable();
    for (i, a) in l.iter().enumerate() {
        while let Some((_, _, row)) = pairs.next_if(|(pi, _, _)| *pi == i) {
            out.push(row);
        }
        if keep_left && !left_hit[i] {
            out.push(concat(a, &vec![Value::Null; rw]));
        }
    }
    if keep_right {
        for (j, b) in r.iter().enumerate() {
            if !right_hit[j] {
                out.push(concat(&vec![Value::Null; lw], b));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- aggregation

/// Running state of one aggregate in one group.
#[derive(Debug, Clone)]
enum Acc {
    Count(i64),
    /// Integer sum, exact until the end (overflow is checked then).
    SumInt(Option<i128>),
    SumFloat(Option<f64>),
    Avg {
        sum: f64,
        int_sum: i128,
        n: i64,
        ints: bool,
    },
    Min(Option<Value>),
    Max(Option<Value>),
    BoolAnd(Option<bool>),
    BoolOr(Option<bool>),
}

impl Acc {
    fn new(a: &Aggregate) -> Self {
        let int_arg = a.arg.as_ref().is_some_and(|e| e.data_type().is_integer());
        match a.func {
            AggFunc::CountStar | AggFunc::Count => Acc::Count(0),
            AggFunc::Sum if int_arg => Acc::SumInt(None),
            AggFunc::Sum => Acc::SumFloat(None),
            AggFunc::Avg => Acc::Avg {
                sum: 0.0,
                int_sum: 0,
                n: 0,
                ints: int_arg,
            },
            AggFunc::Min => Acc::Min(None),
            AggFunc::Max => Acc::Max(None),
            AggFunc::BoolAnd => Acc::BoolAnd(None),
            AggFunc::BoolOr => Acc::BoolOr(None),
        }
    }

    /// Feeds one input value (`None` for `count(*)`). NULLs are skipped by
    /// every aggregate except `count(*)`.
    fn add(&mut self, v: Option<Value>) {
        let Some(v) = v else {
            if let Acc::Count(n) = self {
                *n += 1;
            }
            return;
        };
        if v.is_null() {
            return;
        }
        let better = |cur: &Option<Value>, want: Ordering| {
            cur.as_ref().is_none_or(|c| compare(&v, c) == Some(want))
        };
        match self {
            Acc::Count(n) => *n += 1,
            Acc::SumInt(s) => {
                if let Value::Int(i) = v {
                    *s = Some(s.unwrap_or(0) + i128::from(i));
                }
            }
            Acc::SumFloat(s) => {
                if let Value::Float(x) = v {
                    *s = Some(s.unwrap_or(0.0) + x);
                }
            }
            Acc::Avg {
                sum, int_sum, n, ..
            } => {
                match v {
                    Value::Int(i) => *int_sum += i128::from(i),
                    Value::Float(x) => *sum += x,
                    _ => {}
                }
                *n += 1;
            }
            Acc::Min(cur) => {
                if better(cur, Ordering::Less) {
                    *cur = Some(v);
                }
            }
            Acc::Max(cur) => {
                if better(cur, Ordering::Greater) {
                    *cur = Some(v);
                }
            }
            Acc::BoolAnd(b) => {
                if let Value::Bool(x) = v {
                    *b = Some(b.unwrap_or(true) && x);
                }
            }
            Acc::BoolOr(b) => {
                if let Value::Bool(x) = v {
                    *b = Some(b.unwrap_or(false) || x);
                }
            }
        }
    }

    fn finish(self) -> Result<Value> {
        Ok(match self {
            Acc::Count(n) => Value::Int(n),
            Acc::SumInt(None) | Acc::SumFloat(None) => Value::Null,
            Acc::SumInt(Some(s)) => Value::Int(i64::try_from(s).map_err(|_| {
                Error::new(SqlState::NUMERIC_VALUE_OUT_OF_RANGE, "bigint out of range")
            })?),
            Acc::SumFloat(Some(s)) => Value::Float(s),
            Acc::Avg { n: 0, .. } => Value::Null,
            Acc::Avg {
                sum,
                int_sum,
                n,
                ints,
            } => Value::Float(if ints {
                int_sum as f64 / n as f64
            } else {
                sum / n as f64
            }),
            Acc::Min(v) | Acc::Max(v) => v.unwrap_or(Value::Null),
            Acc::BoolAnd(b) | Acc::BoolOr(b) => b.map_or(Value::Null, Value::Bool),
        })
    }
}

struct Group {
    keys: Row,
    accs: Vec<Acc>,
    /// Values already fed to each `DISTINCT` aggregate.
    seen: Vec<HashSet<Key>>,
}

fn aggregate(
    rows: &[Row],
    group_by: &[Expr],
    aggregates: &[Aggregate],
    ctx: &dyn EvalContext,
) -> Result<Vec<Row>> {
    let new_group = |keys: Row| Group {
        keys,
        accs: aggregates.iter().map(Acc::new).collect(),
        seen: vec![HashSet::new(); aggregates.len()],
    };
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<Vec<Key>, usize> = HashMap::new();
    if group_by.is_empty() {
        groups.push(new_group(Vec::new())); // one row even for no input
    }
    for row in rows {
        let keys = group_by
            .iter()
            .map(|e| e.eval(row, ctx))
            .collect::<Result<Vec<_>>>()?;
        let g = if group_by.is_empty() {
            0
        } else {
            *index.entry(row_key(&keys)).or_insert_with(|| {
                groups.push(new_group(keys));
                groups.len() - 1
            })
        };
        let group = &mut groups[g];
        for (i, a) in aggregates.iter().enumerate() {
            if let Some(f) = &a.filter
                && !f.holds(row, ctx)?
            {
                continue;
            }
            let v = match &a.arg {
                None => None,
                Some(e) => Some(e.eval(row, ctx)?),
            };
            if a.distinct
                && let Some(v) = &v
                && !v.is_null()
                && !group.seen[i].insert(key(v))
            {
                continue;
            }
            group.accs[i].add(v);
        }
    }
    groups
        .into_iter()
        .map(|g| {
            let mut out = g.keys;
            for acc in g.accs {
                out.push(acc.finish()?);
            }
            Ok(out)
        })
        .collect()
}

// ---------------------------------------------------------------- sorting

fn sort(rows: Vec<Row>, keys: &[SortKey], ctx: &dyn EvalContext) -> Result<Vec<Row>> {
    let mut keyed = rows
        .into_iter()
        .map(|row| {
            let k = keys
                .iter()
                .map(|k| k.expr.eval(&row, ctx))
                .collect::<Result<Vec<_>>>()?;
            Ok((k, row))
        })
        .collect::<Result<Vec<_>>>()?;
    // Stable, so equal keys keep their input order.
    keyed.sort_by(|(a, _), (b, _)| {
        for (k, (x, y)) in keys.iter().zip(a.iter().zip(b)) {
            let ord = match (x.is_null(), y.is_null()) {
                (true, true) => Ordering::Equal,
                (true, false) => {
                    if k.nulls_first {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                }
                (false, true) => {
                    if k.nulls_first {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }
                }
                (false, false) => {
                    let o = compare(x, y).unwrap_or(Ordering::Equal);
                    if k.desc { o.reverse() } else { o }
                }
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    });
    Ok(keyed.into_iter().map(|(_, row)| row).collect())
}
