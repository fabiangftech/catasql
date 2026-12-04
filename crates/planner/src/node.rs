//! The query operator tree produced for `SELECT`.
//!
//! Every node produces rows (`Vec<Value>`). A join's row is its left row
//! followed by its right row, so column positions in expressions above a
//! join count across both sides, in `FROM` order.

use catasql_catalog::DataType;

use crate::{Expr, Scan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Right,
    Full,
}

impl JoinKind {
    pub fn name(self) -> &'static str {
        match self {
            JoinKind::Inner => "Inner",
            JoinKind::Left => "Left",
            JoinKind::Right => "Right",
            JoinKind::Full => "Full",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggFunc {
    /// `count(*)`.
    CountStar,
    Count,
    Sum,
    Avg,
    Min,
    Max,
    BoolAnd,
    BoolOr,
}

impl AggFunc {
    pub fn name(self) -> &'static str {
        match self {
            AggFunc::CountStar | AggFunc::Count => "count",
            AggFunc::Sum => "sum",
            AggFunc::Avg => "avg",
            AggFunc::Min => "min",
            AggFunc::Max => "max",
            AggFunc::BoolAnd => "bool_and",
            AggFunc::BoolOr => "bool_or",
        }
    }
}

/// One aggregate call. `arg` is evaluated against the input row.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    pub func: AggFunc,
    pub arg: Option<Expr>,
    pub distinct: bool,
    /// `FILTER (WHERE …)`: rows for which it is not true are skipped.
    pub filter: Option<Expr>,
    /// Result type.
    pub ty: DataType,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub expr: Expr,
    pub desc: bool,
    pub nulls_first: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// One row with no columns (`SELECT` without `FROM`).
    One,
    /// Rows of one table, with its pushed-down filter.
    Scan {
        scan: Box<Scan>,
        /// Name used in `EXPLAIN` (the alias, if any).
        alias: String,
    },
    Filter {
        input: Box<Node>,
        predicate: Expr,
    },
    /// Every pair of rows for which `on` holds (all pairs when `None`).
    NestedLoop {
        left: Box<Node>,
        right: Box<Node>,
        kind: JoinKind,
        on: Option<Expr>,
    },
    /// Equi-join: the right side is loaded into a hash table on
    /// `right_keys`, then each left row probes it with `left_keys`.
    /// `left_keys` are evaluated on the left row, `right_keys` on the right
    /// row; `residual` on the joined row.
    HashJoin {
        left: Box<Node>,
        right: Box<Node>,
        kind: JoinKind,
        left_keys: Vec<Expr>,
        right_keys: Vec<Expr>,
        residual: Option<Expr>,
    },
    /// Output row: the `group_by` values, then one value per aggregate.
    /// Without `group_by`, exactly one row, even for empty input.
    Aggregate {
        input: Box<Node>,
        group_by: Vec<Expr>,
        aggregates: Vec<Aggregate>,
    },
    Project {
        input: Box<Node>,
        exprs: Vec<Expr>,
    },
    Distinct {
        input: Box<Node>,
    },
    Sort {
        input: Box<Node>,
        keys: Vec<SortKey>,
    },
    Limit {
        input: Box<Node>,
        limit: Option<u64>,
        offset: u64,
    },
}

impl Node {
    /// Number of columns in each output row.
    pub fn width(&self) -> usize {
        match self {
            Node::One => 0,
            Node::Scan { scan, .. } => scan.table.columns.len(),
            Node::NestedLoop { left, right, .. } | Node::HashJoin { left, right, .. } => {
                left.width() + right.width()
            }
            Node::Aggregate {
                group_by,
                aggregates,
                ..
            } => group_by.len() + aggregates.len(),
            Node::Project { exprs, .. } => exprs.len(),
            Node::Filter { input, .. }
            | Node::Distinct { input }
            | Node::Sort { input, .. }
            | Node::Limit { input, .. } => input.width(),
        }
    }

    /// Direct inputs, left to right.
    pub fn children(&self) -> Vec<&Node> {
        match self {
            Node::One | Node::Scan { .. } => Vec::new(),
            Node::NestedLoop { left, right, .. } | Node::HashJoin { left, right, .. } => {
                vec![left, right]
            }
            Node::Filter { input, .. }
            | Node::Aggregate { input, .. }
            | Node::Project { input, .. }
            | Node::Distinct { input }
            | Node::Sort { input, .. }
            | Node::Limit { input, .. } => vec![input],
        }
    }
}
