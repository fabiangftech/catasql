//! `EXPLAIN` output, laid out like PostgreSQL's text format:
//!
//! ```text
//! Hash Join
//!   Hash Cond: (o.customer = c.id)
//!   ->  Seq Scan on orders o
//!   ->  Hash
//!         ->  Seq Scan on customers c
//!               Filter: (country = 'CL'::text)
//! ```
//!
//! Costs are never printed. With `ANALYZE`, each node also shows
//! `(actual rows=N loops=1)`; `counts` holds the rows each node produced, in
//! preorder (the order of [`Node::children`], projections included).

use crate::node::{Aggregate, JoinKind, Node};
use crate::{Access, CmpOp, Expr, Plan, Scan};

/// A filter folded into the node below it, as PostgreSQL shows `HAVING`
/// and join filters: its text and the filter node's preorder id.
struct Folded {
    text: String,
    id: usize,
}

/// Whether `c` is `column = constant` on one of `key` (already shown as the
/// index condition).
fn covered_by_key(c: &Expr, key: &[usize]) -> bool {
    match c {
        Expr::Compare {
            op: CmpOp::Eq,
            left,
            right,
        } => match (left.as_ref(), right.as_ref()) {
            (Expr::Column(i, _), o) | (o, Expr::Column(i, _)) => o.is_constant() && key.contains(i),
            _ => false,
        },
        _ => false,
    }
}

/// Lines of the `QUERY PLAN` column.
pub fn explain(plan: &Plan, counts: Option<&[u64]>) -> Vec<String> {
    let mut out = Out {
        lines: Vec::new(),
        counts,
    };
    match plan {
        Plan::Select(s) => {
            let qualify = scans(&s.root) > 1;
            out.node(&s.root, 0, 0, qualify, None);
        }
        Plan::Update { scan, .. } | Plan::Delete { scan } => {
            let verb = if matches!(plan, Plan::Update { .. }) {
                "Update"
            } else {
                "Delete"
            };
            out.lines.push(format!("{verb} on {}", scan.table.name));
            out.scan(scan, &scan.table.name, 1, None, false);
        }
        Plan::Insert { table, rows, .. } => {
            out.lines.push(format!("Insert on {}", table.name));
            out.lines.push(format!(
                "  ->  {}",
                if rows.len() == 1 {
                    "Result".to_owned()
                } else {
                    format!("Values Scan ({} rows)", rows.len())
                }
            ));
        }
        other => out.lines.push(format!("{other:?}")),
    }
    out.lines
}

fn scans(node: &Node) -> usize {
    match node {
        Node::Scan { .. } => 1,
        n => n.children().into_iter().map(scans).sum(),
    }
}

/// Number of nodes in the subtree (for preorder ids).
fn size(node: &Node) -> usize {
    1 + node.children().into_iter().map(size).sum::<usize>()
}

fn agg_text(a: &Aggregate, names: &[String]) -> String {
    let arg = match &a.arg {
        None => "*".to_owned(),
        Some(e) => {
            let t = e.render(names);
            if a.distinct {
                format!("DISTINCT {t}")
            } else {
                t
            }
        }
    };
    let call = format!("{}({arg})", a.func.name());
    match &a.filter {
        Some(f) => format!("{call} FILTER (WHERE {})", f.render(names)),
        None => call,
    }
}

/// Column names of a node's output, for rendering expressions above it.
fn names(node: &Node, qualify: bool) -> Vec<String> {
    match node {
        Node::One => Vec::new(),
        Node::Scan { scan, alias } => scan
            .table
            .columns
            .iter()
            .map(|c| {
                if qualify {
                    format!("{alias}.{}", c.name)
                } else {
                    c.name.clone()
                }
            })
            .collect(),
        Node::NestedLoop { left, right, .. } | Node::HashJoin { left, right, .. } => {
            let mut v = names(left, qualify);
            v.extend(names(right, qualify));
            v
        }
        Node::Aggregate {
            input,
            group_by,
            aggregates,
        } => {
            let inner = names(input, qualify);
            group_by
                .iter()
                .map(|e| e.render(&inner))
                .chain(aggregates.iter().map(|a| agg_text(a, &inner)))
                .collect()
        }
        Node::Project { input, exprs } => {
            let inner = names(input, qualify);
            exprs.iter().map(|e| e.render(&inner)).collect()
        }
        Node::Filter { input, .. }
        | Node::Distinct { input }
        | Node::Sort { input, .. }
        | Node::Limit { input, .. } => names(input, qualify),
    }
}

fn join_label(prefix: &str, kind: JoinKind) -> String {
    match kind {
        JoinKind::Inner => prefix.to_owned(),
        k => format!("{prefix} {} Join", k.name()),
    }
}

struct Out<'a> {
    lines: Vec<String>,
    counts: Option<&'a [u64]>,
}

impl Out<'_> {
    /// Header and details of a node with `extra` folded into it.
    fn folded(&mut self, extra: Option<&Folded>, id: usize, depth: usize) {
        if let Some(f) = extra {
            self.detail(format!("Filter: {}", f.text), depth);
            if let Some(c) = self.counts {
                self.detail(
                    format!("Rows Removed by Filter: {}", c[id].saturating_sub(c[f.id])),
                    depth,
                );
            }
        }
    }

    fn header(&mut self, label: &str, depth: usize, id: Option<usize>) {
        let actual = match (self.counts, id) {
            (Some(c), Some(id)) => format!("  (actual rows={} loops=1)", c[id]),
            _ => String::new(),
        };
        if depth == 0 {
            self.lines.push(format!("{label}{actual}"));
        } else {
            let pad = " ".repeat(2 + 6 * (depth - 1));
            self.lines.push(format!("{pad}->  {label}{actual}"));
        }
    }

    fn detail(&mut self, text: String, depth: usize) {
        self.lines
            .push(format!("{}{text}", " ".repeat(2 + 6 * depth)));
    }

    fn scan(&mut self, scan: &Scan, alias: &str, depth: usize, id: Option<usize>, qualify: bool) {
        let t = &scan.table;
        let on = if alias == t.name {
            t.name.clone()
        } else {
            format!("{} {alias}", t.name)
        };
        let names: Vec<String> = t
            .columns
            .iter()
            .map(|c| {
                if qualify {
                    format!("{alias}.{}", c.name)
                } else {
                    c.name.clone()
                }
            })
            .collect();
        let key = |cols: &[usize], vals: &[Expr]| {
            let parts: Vec<String> = cols
                .iter()
                .zip(vals)
                .map(|(c, v)| {
                    let lit = match v {
                        Expr::Const(catasql_catalog::Value::Text(s), _) => {
                            format!("'{}'", s.replace('\'', "''"))
                        }
                        Expr::Const(other, _) => other.to_string(),
                        Expr::Param { n, .. } => format!("${n}"),
                        other => other.render(&[]),
                    };
                    format!("{} = {lit}", t.columns[*c].name)
                })
                .collect();
            format!("Index Cond: ({})", parts.join(" AND "))
        };
        let key_cols: &[usize] = match &scan.access {
            Access::Scan => {
                self.header(&format!("Seq Scan on {on}"), depth, id);
                &[]
            }
            Access::Get(pk) => {
                self.header(
                    &format!("Index Scan using {}_pkey on {on}", t.name),
                    depth,
                    id,
                );
                self.detail(key(&t.primary_key, pk), depth);
                &t.primary_key
            }
            Access::Index { index, values } => {
                self.header(
                    &format!("Index Scan using {} on {on}", index.name),
                    depth,
                    id,
                );
                let cols = &index.columns[..values.len()];
                self.detail(key(cols, values), depth);
                cols
            }
            Access::Empty => {
                self.header("Result", depth, id);
                self.detail("One-Time Filter: false".into(), depth);
                return;
            }
        };
        if let Some(f) = &scan.filter {
            let rest: Vec<Expr> = f
                .conjuncts()
                .into_iter()
                .filter(|c| !covered_by_key(c, key_cols))
                .cloned()
                .collect();
            if let Some(rest) = Expr::and_all(rest) {
                self.detail(format!("Filter: {}", rest.render(&names)), depth);
            }
        }
    }

    /// Renders `node` (preorder id `id`) at `depth`. `extra` is a filter
    /// node above it, shown as part of this node.
    fn node(&mut self, node: &Node, depth: usize, id: usize, qualify: bool, extra: Option<Folded>) {
        let mut child_id = id + 1;
        let mut children = node.children().into_iter();
        let mut next_child = |out: &mut Self, depth: usize, extra: Option<Folded>| {
            if let Some(c) = children.next() {
                out.node(c, depth, child_id, qualify, extra);
                child_id += size(c);
            }
        };
        // The header shows the rows that survive the folded filter.
        let shown = Some(extra.as_ref().map_or(id, |f| f.id));
        match node {
            // Projections are not shown, as in PostgreSQL.
            Node::Project { .. } => next_child(self, depth, extra),
            Node::One => {
                self.header("Result", depth, shown);
                self.folded(extra.as_ref(), id, depth);
            }
            Node::Scan { scan, alias } => {
                self.scan(scan, alias, depth, shown, qualify);
                self.folded(extra.as_ref(), id, depth);
            }
            Node::Filter { input, predicate } => {
                let mut text = predicate.render(&names(input, qualify));
                let mut outer = id;
                if let Some(f) = extra {
                    text = format!("{text} AND {}", f.text);
                    outer = f.id;
                }
                next_child(self, depth, Some(Folded { text, id: outer }));
            }
            Node::NestedLoop { kind, on, .. } => {
                self.header(&join_label("Nested Loop", *kind), depth, shown);
                if let Some(on) = on {
                    let all = names(node, qualify);
                    self.detail(format!("Join Filter: {}", on.render(&all)), depth);
                }
                self.folded(extra.as_ref(), id, depth);
                next_child(self, depth + 1, None);
                next_child(self, depth + 1, None);
            }
            Node::HashJoin {
                left,
                right,
                kind,
                left_keys,
                right_keys,
                residual,
            } => {
                let label = match kind {
                    JoinKind::Inner => "Hash Join".to_owned(),
                    k => join_label("Hash", *k),
                };
                self.header(&label, depth, shown);
                let (ln, rn) = (names(left, qualify), names(right, qualify));
                let conds: Vec<String> = left_keys
                    .iter()
                    .zip(right_keys)
                    .map(|(l, r)| format!("({} = {})", l.render(&ln), r.render(&rn)))
                    .collect();
                self.detail(format!("Hash Cond: {}", conds.join(" AND ")), depth);
                if let Some(r) = residual {
                    let all = names(node, qualify);
                    self.detail(format!("Join Filter: {}", r.render(&all)), depth);
                }
                self.folded(extra.as_ref(), id, depth);
                next_child(self, depth + 1, None);
                self.header("Hash", depth + 1, None);
                next_child(self, depth + 2, None);
            }
            Node::Aggregate {
                input, group_by, ..
            } => {
                if group_by.is_empty() {
                    self.header("Aggregate", depth, shown);
                } else {
                    self.header("HashAggregate", depth, shown);
                    let inner = names(input, qualify);
                    let keys: Vec<String> = group_by.iter().map(|e| e.render(&inner)).collect();
                    self.detail(format!("Group Key: {}", keys.join(", ")), depth);
                }
                self.folded(extra.as_ref(), id, depth);
                next_child(self, depth + 1, None);
            }
            Node::Distinct { .. } => {
                self.header("Unique", depth, shown);
                self.folded(extra.as_ref(), id, depth);
                next_child(self, depth + 1, None);
            }
            Node::Sort { input, keys } => {
                self.header("Sort", depth, shown);
                let inner = names(input, qualify);
                let keys: Vec<String> = keys
                    .iter()
                    .map(|k| {
                        let mut t = k.expr.render(&inner);
                        if k.desc {
                            t.push_str(" DESC");
                        }
                        if k.nulls_first != k.desc {
                            t.push_str(if k.nulls_first {
                                " NULLS FIRST"
                            } else {
                                " NULLS LAST"
                            });
                        }
                        t
                    })
                    .collect();
                self.detail(format!("Sort Key: {}", keys.join(", ")), depth);
                self.folded(extra.as_ref(), id, depth);
                next_child(self, depth + 1, None);
            }
            Node::Limit { .. } => {
                self.header("Limit", depth, shown);
                self.folded(extra.as_ref(), id, depth);
                next_child(self, depth + 1, None);
            }
        }
    }
}
