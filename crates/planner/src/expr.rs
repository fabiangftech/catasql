//! Typed scalar expressions: binding (AST → [`Expr`], with PostgreSQL-style
//! typing of untyped literals and parameters) and evaluation.
//!
//! Typing rules, as in PostgreSQL:
//! - A quoted string or `NULL` has no type of its own: it takes the type its
//!   context expects (the other side of a comparison, the target column, a
//!   cast). With no context, a string is `text`.
//! - A parameter (`$n`) is typed the same way, unless the client declared it.
//! - Numbers are `integer`, `bigint` or (with a fraction) `double precision`.
//!   Integer arithmetic widens to the wider operand and fails with `22003`
//!   on overflow; mixing an integer with a float gives a float.
//! - Comparisons work within a family (numbers, strings, booleans); anything
//!   else is `42883` ("operator does not exist").

use std::cmp::Ordering;

use catasql_catalog::{DataType, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{self, BinaryOperator, UnaryOperator};

use crate::literal::{Literal, cast_value, coerce, natural, unsupported};
use crate::params::Params;

/// Values a statement reads from its session.
pub trait EvalContext {
    /// `current_user`: the role privileges are checked against.
    fn user(&self) -> &str;
    /// `session_user`: the role that logged in (or `SET SESSION
    /// AUTHORIZATION`).
    fn session_user(&self) -> &str {
        self.user()
    }
    fn database(&self) -> &str;
    /// The value of parameter `$n` (1-based) of a generic plan.
    fn param(&self, n: usize) -> Option<&Value> {
        let _ = n;
        None
    }
}

/// Context for evaluating expressions that never touch the session.
#[derive(Debug, Clone, Copy)]
pub struct NoSession;

impl EvalContext for NoSession {
    fn user(&self) -> &str {
        ""
    }
    fn database(&self) -> &str {
        ""
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFn {
    Version,
    CurrentDatabase,
    CurrentSchema,
    CurrentUser,
    SessionUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Const(Value, DataType),
    /// Parameter `$n` of a generic plan (see [`crate::plan_generic`]): the
    /// client's value converted to `ty` when evaluated. `column` names the
    /// assignment target, for error messages.
    Param {
        n: usize,
        ty: DataType,
        column: String,
    },
    /// A column of the current row, by position.
    Column(usize, DataType),
    Session(SessionFn),
    Neg(Box<Expr>, DataType),
    Not(Box<Expr>),
    Arith {
        op: ArithOp,
        left: Box<Expr>,
        right: Box<Expr>,
        ty: DataType,
    },
    Compare {
        op: CmpOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    IsNull {
        expr: Box<Expr>,
        negated: bool,
    },
    Concat(Box<Expr>, Box<Expr>),
    InList {
        expr: Box<Expr>,
        list: Vec<Expr>,
        negated: bool,
    },
    /// Conversion to `to`. `column` names the target of an assignment (for
    /// error messages); `None` for an explicit `CAST`.
    Cast {
        expr: Box<Expr>,
        to: DataType,
        column: Option<String>,
    },
    /// First non-NULL argument.
    Coalesce(Vec<Expr>, DataType),
}

impl Expr {
    pub fn data_type(&self) -> DataType {
        match self {
            Expr::Const(_, t) | Expr::Column(_, t) | Expr::Neg(_, t) | Expr::Coalesce(_, t) => *t,
            Expr::Param { ty, .. } => *ty,
            Expr::Arith { ty, .. } => *ty,
            Expr::Cast { to, .. } => *to,
            Expr::Session(_) | Expr::Concat(..) => DataType::Text,
            Expr::Not(_)
            | Expr::Compare { .. }
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::IsNull { .. }
            | Expr::InList { .. } => DataType::Bool,
        }
    }

    /// `true` if the value does not depend on the row or the session, so it
    /// can be computed while planning (for example to pick an index).
    pub fn is_constant(&self) -> bool {
        match self {
            Expr::Const(..) => true,
            Expr::Column(..) | Expr::Session(_) | Expr::Param { .. } => false,
            Expr::Neg(e, _) | Expr::Not(e) => e.is_constant(),
            Expr::IsNull { expr, .. } | Expr::Cast { expr, .. } => expr.is_constant(),
            Expr::Arith { left, right, .. }
            | Expr::Compare { left, right, .. }
            | Expr::And(left, right)
            | Expr::Or(left, right)
            | Expr::Concat(left, right) => left.is_constant() && right.is_constant(),
            Expr::InList { expr, list, .. } => {
                expr.is_constant() && list.iter().all(Expr::is_constant)
            }
            Expr::Coalesce(args, _) => args.iter().all(Expr::is_constant),
        }
    }

    /// Whether a parameter of a generic plan appears anywhere in it.
    pub fn has_params(&self) -> bool {
        matches!(self, Expr::Param { .. }) || self.children().iter().any(|c| c.has_params())
    }

    /// Direct sub-expressions.
    fn children(&self) -> Vec<&Expr> {
        match self {
            Expr::Const(..) | Expr::Column(..) | Expr::Session(_) | Expr::Param { .. } => {
                Vec::new()
            }
            Expr::Neg(e, _) | Expr::Not(e) => vec![e],
            Expr::IsNull { expr, .. } | Expr::Cast { expr, .. } => vec![expr],
            Expr::Arith { left, right, .. }
            | Expr::Compare { left, right, .. }
            | Expr::And(left, right)
            | Expr::Or(left, right)
            | Expr::Concat(left, right) => vec![left, right],
            Expr::InList { expr, list, .. } => {
                let mut v = vec![expr.as_ref()];
                v.extend(list);
                v
            }
            Expr::Coalesce(args, _) => args.iter().collect(),
        }
    }

    /// Positions of every column the expression reads.
    pub fn columns(&self) -> std::collections::BTreeSet<usize> {
        let mut out = std::collections::BTreeSet::new();
        let mut stack = vec![self];
        while let Some(e) = stack.pop() {
            if let Expr::Column(i, _) = e {
                out.insert(*i);
            }
            stack.extend(e.children());
        }
        out
    }

    /// The same expression with every column position replaced by `f(pos)`.
    pub fn map_columns(&self, f: &dyn Fn(usize) -> usize) -> Expr {
        let m = |e: &Expr| Box::new(e.map_columns(f));
        match self {
            Expr::Column(i, t) => Expr::Column(f(*i), *t),
            Expr::Const(..) | Expr::Session(_) | Expr::Param { .. } => self.clone(),
            Expr::Neg(e, t) => Expr::Neg(m(e), *t),
            Expr::Not(e) => Expr::Not(m(e)),
            Expr::Arith {
                op,
                left,
                right,
                ty,
            } => Expr::Arith {
                op: *op,
                left: m(left),
                right: m(right),
                ty: *ty,
            },
            Expr::Compare { op, left, right } => Expr::Compare {
                op: *op,
                left: m(left),
                right: m(right),
            },
            Expr::And(l, r) => Expr::And(m(l), m(r)),
            Expr::Or(l, r) => Expr::Or(m(l), m(r)),
            Expr::IsNull { expr, negated } => Expr::IsNull {
                expr: m(expr),
                negated: *negated,
            },
            Expr::Concat(l, r) => Expr::Concat(m(l), m(r)),
            Expr::InList {
                expr,
                list,
                negated,
            } => Expr::InList {
                expr: m(expr),
                list: list.iter().map(|e| e.map_columns(f)).collect(),
                negated: *negated,
            },
            Expr::Cast { expr, to, column } => Expr::Cast {
                expr: m(expr),
                to: *to,
                column: column.clone(),
            },
            Expr::Coalesce(args, t) => {
                Expr::Coalesce(args.iter().map(|e| e.map_columns(f)).collect(), *t)
            }
        }
    }

    /// Joins `terms` with AND (`None` if empty).
    pub fn and_all(terms: Vec<Expr>) -> Option<Expr> {
        terms
            .into_iter()
            .reduce(|a, b| Expr::And(Box::new(a), Box::new(b)))
    }

    /// PostgreSQL-style text for `EXPLAIN`; `names[i]` names column `i`.
    pub fn render(&self, names: &[String]) -> String {
        let r = |e: &Expr| e.render(names);
        match self {
            Expr::Const(v, t) => match v {
                Value::Null => "NULL".into(),
                Value::Text(s) => format!("'{}'::{}", s.replace('\'', "''"), type_label(*t)),
                Value::Bool(b) => b.to_string(),
                other => other.to_string(),
            },
            Expr::Param { n, .. } => format!("${n}"),
            Expr::Column(i, _) => names.get(*i).cloned().unwrap_or_else(|| format!("${i}")),
            Expr::Session(f) => match f {
                SessionFn::Version => "version()".into(),
                SessionFn::CurrentDatabase => "current_database()".into(),
                SessionFn::CurrentSchema => "current_schema()".into(),
                SessionFn::CurrentUser => "CURRENT_USER".into(),
                SessionFn::SessionUser => "SESSION_USER".into(),
            },
            Expr::Neg(e, _) => format!("(- {})", r(e)),
            Expr::Not(e) => format!("(NOT {})", r(e)),
            Expr::Arith {
                op, left, right, ..
            } => {
                let sym = match op {
                    ArithOp::Add => "+",
                    ArithOp::Sub => "-",
                    ArithOp::Mul => "*",
                    ArithOp::Div => "/",
                    ArithOp::Mod => "%",
                };
                format!("({} {sym} {})", r(left), r(right))
            }
            Expr::Compare { op, left, right } => {
                format!("({} {} {})", r(left), cmp_symbol(*op), r(right))
            }
            Expr::And(..) => format!(
                "({})",
                self.conjuncts()
                    .iter()
                    .map(|e| r(e))
                    .collect::<Vec<_>>()
                    .join(" AND ")
            ),
            Expr::Or(l, rr) => format!("({} OR {})", r(l), r(rr)),
            Expr::IsNull { expr, negated } => format!(
                "({} IS {}NULL)",
                r(expr),
                if *negated { "NOT " } else { "" }
            ),
            Expr::Concat(l, rr) => format!("({} || {})", r(l), r(rr)),
            Expr::InList {
                expr,
                list,
                negated,
            } => format!(
                "({} {}IN ({}))",
                r(expr),
                if *negated { "NOT " } else { "" },
                list.iter().map(r).collect::<Vec<_>>().join(", ")
            ),
            Expr::Cast { expr, to, .. } => format!("({})::{}", r(expr), type_label(*to)),
            Expr::Coalesce(args, _) => format!(
                "COALESCE({})",
                args.iter().map(r).collect::<Vec<_>>().join(", ")
            ),
        }
    }

    pub fn eval(&self, row: &[Value], ctx: &dyn EvalContext) -> Result<Value> {
        Ok(match self {
            Expr::Const(v, _) => v.clone(),
            Expr::Param { n, ty, column } => {
                let v = ctx.param(*n).ok_or_else(|| crate::params::missing(*n))?;
                cast_value(v, *ty, column)?
            }
            Expr::Column(i, _) => row[*i].clone(),
            Expr::Session(f) => Value::Text(match f {
                SessionFn::Version => format!(
                    "PostgreSQL 16.0 (CataSQL {}) on CataSQL",
                    catasql_core::VERSION
                ),
                SessionFn::CurrentDatabase => ctx.database().to_owned(),
                SessionFn::CurrentSchema => "public".to_owned(),
                SessionFn::CurrentUser => ctx.user().to_owned(),
                SessionFn::SessionUser => ctx.session_user().to_owned(),
            }),
            Expr::Neg(e, ty) => match e.eval(row, ctx)? {
                Value::Null => Value::Null,
                Value::Int(i) => check_range(i.checked_neg(), *ty)?,
                Value::Float(x) => Value::Float(-x),
                other => return Err(Error::internal(format!("negate {other:?}"))),
            },
            Expr::Not(e) => match e.eval(row, ctx)? {
                Value::Bool(b) => Value::Bool(!b),
                _ => Value::Null,
            },
            Expr::Arith {
                op,
                left,
                right,
                ty,
            } => arith(*op, left.eval(row, ctx)?, right.eval(row, ctx)?, *ty)?,
            Expr::Compare { op, left, right } => {
                match compare(&left.eval(row, ctx)?, &right.eval(row, ctx)?) {
                    None => Value::Null,
                    Some(ord) => Value::Bool(match op {
                        CmpOp::Eq => ord == Ordering::Equal,
                        CmpOp::NotEq => ord != Ordering::Equal,
                        CmpOp::Lt => ord == Ordering::Less,
                        CmpOp::LtEq => ord != Ordering::Greater,
                        CmpOp::Gt => ord == Ordering::Greater,
                        CmpOp::GtEq => ord != Ordering::Less,
                    }),
                }
            }
            Expr::And(l, r) => match (truth(&l.eval(row, ctx)?), truth(&r.eval(row, ctx)?)) {
                (Some(false), _) | (_, Some(false)) => Value::Bool(false),
                (Some(true), Some(true)) => Value::Bool(true),
                _ => Value::Null,
            },
            Expr::Or(l, r) => match (truth(&l.eval(row, ctx)?), truth(&r.eval(row, ctx)?)) {
                (Some(true), _) | (_, Some(true)) => Value::Bool(true),
                (Some(false), Some(false)) => Value::Bool(false),
                _ => Value::Null,
            },
            Expr::IsNull { expr, negated } => {
                Value::Bool(expr.eval(row, ctx)?.is_null() != *negated)
            }
            Expr::Concat(l, r) => match (l.eval(row, ctx)?, r.eval(row, ctx)?) {
                (Value::Null, _) | (_, Value::Null) => Value::Null,
                (a, b) => Value::Text(format!("{}{}", text_of(&a), text_of(&b))),
            },
            Expr::InList {
                expr,
                list,
                negated,
            } => {
                let v = expr.eval(row, ctx)?;
                let mut saw_null = v.is_null();
                let mut found = false;
                if !saw_null {
                    for item in list {
                        match compare(&v, &item.eval(row, ctx)?) {
                            Some(Ordering::Equal) => {
                                found = true;
                                break;
                            }
                            None => saw_null = true,
                            Some(_) => {}
                        }
                    }
                }
                if found {
                    Value::Bool(!negated)
                } else if saw_null {
                    Value::Null
                } else {
                    Value::Bool(*negated)
                }
            }
            Expr::Cast { expr, to, column } => cast(expr.eval(row, ctx)?, *to, column.as_deref())?,
            Expr::Coalesce(args, _) => {
                for a in args {
                    let v = a.eval(row, ctx)?;
                    if !v.is_null() {
                        return Ok(v);
                    }
                }
                Value::Null
            }
        })
    }

    /// `true` only when the expression evaluates to TRUE (WHERE semantics).
    pub fn holds(&self, row: &[Value], ctx: &dyn EvalContext) -> Result<bool> {
        Ok(matches!(self.eval(row, ctx)?, Value::Bool(true)))
    }

    /// Splits a conjunction into its terms.
    pub fn conjuncts(&self) -> Vec<&Expr> {
        match self {
            Expr::And(l, r) => {
                let mut out = l.conjuncts();
                out.extend(r.conjuncts());
                out
            }
            other => vec![other],
        }
    }
}

fn truth(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        _ => None,
    }
}

/// Text form used by `||` and casts to text: like the PostgreSQL output
/// format, except that booleans read `true`/`false` (as `bool::text` does).
fn text_of(v: &Value) -> String {
    match v {
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        other => other.to_string(),
    }
}

/// PostgreSQL ordering of two non-NULL values of comparable types. Floats
/// order NaN above everything and equal to itself. `None` if either is NULL.
pub fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    fn float_cmp(x: f64, y: f64) -> Ordering {
        match (x.is_nan(), y.is_nan()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        }
    }
    Some(match (a, b) {
        (Value::Null, _) | (_, Value::Null) => return None,
        (Value::Int(x), Value::Int(y)) => x.cmp(y),
        (Value::Int(x), Value::Float(y)) => float_cmp(*x as f64, *y),
        (Value::Float(x), Value::Int(y)) => float_cmp(*x, *y as f64),
        (Value::Float(x), Value::Float(y)) => float_cmp(*x, *y),
        (Value::Text(x), Value::Text(y)) => x.as_bytes().cmp(y.as_bytes()),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => return None,
    })
}

fn out_of_range(ty: DataType) -> Error {
    let name = match ty {
        DataType::Int2 => "smallint",
        DataType::Int8 => "bigint",
        _ => "integer",
    };
    Error::new(
        SqlState::NUMERIC_VALUE_OUT_OF_RANGE,
        format!("{name} out of range"),
    )
}

fn int_bounds(ty: DataType) -> (i64, i64) {
    match ty {
        DataType::Int2 => (i16::MIN.into(), i16::MAX.into()),
        DataType::Int4 => (i32::MIN.into(), i32::MAX.into()),
        _ => (i64::MIN, i64::MAX),
    }
}

fn check_range(v: Option<i64>, ty: DataType) -> Result<Value> {
    let (lo, hi) = int_bounds(ty);
    match v {
        Some(i) if (lo..=hi).contains(&i) => Ok(Value::Int(i)),
        _ => Err(out_of_range(ty)),
    }
}

fn division_by_zero() -> Error {
    Error::new(SqlState::new(b"22012"), "division by zero")
}

fn arith(op: ArithOp, a: Value, b: Value, ty: DataType) -> Result<Value> {
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => Ok(Value::Null),
        (Value::Int(x), Value::Int(y)) => {
            if matches!(op, ArithOp::Div | ArithOp::Mod) && y == 0 {
                return Err(division_by_zero());
            }
            let r = match op {
                ArithOp::Add => x.checked_add(y),
                ArithOp::Sub => x.checked_sub(y),
                ArithOp::Mul => x.checked_mul(y),
                ArithOp::Div => x.checked_div(y),
                ArithOp::Mod => x.checked_rem(y),
            };
            check_range(r, ty)
        }
        (a, b) => {
            let (Some(x), Some(y)) = (as_f64(&a), as_f64(&b)) else {
                return Err(Error::internal(format!("arithmetic on {a:?} and {b:?}")));
            };
            if matches!(op, ArithOp::Div | ArithOp::Mod) && y == 0.0 {
                return Err(division_by_zero());
            }
            Ok(Value::Float(match op {
                ArithOp::Add => x + y,
                ArithOp::Sub => x - y,
                ArithOp::Mul => x * y,
                ArithOp::Div => x / y,
                ArithOp::Mod => x % y,
            }))
        }
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(x) => Some(*x),
        _ => None,
    }
}

/// Converts a typed value to `to`. Assignment casts (`column` is set) follow
/// PostgreSQL's assignment rules; explicit casts also allow text → any.
pub(crate) fn cast(v: Value, to: DataType, column: Option<&str>) -> Result<Value> {
    let col = column.unwrap_or("?column?");
    match (v, to) {
        (Value::Null, _) => Ok(Value::Null),
        (Value::Int(i), t) if t.is_integer() => check_range(Some(i), t),
        (Value::Int(i), DataType::Float8) => Ok(Value::Float(i as f64)),
        (Value::Float(x), t) if t.is_integer() => {
            // Round half away from zero, as PostgreSQL does.
            let r = x.round();
            let (lo, hi) = int_bounds(t);
            // `hi as f64 + 1.0` is exact for i16/i32 and rounds to 2^63 for
            // i64, so `<` rejects 2^63 (which `hi as f64` itself equals).
            if r.is_finite() && r >= lo as f64 && r < hi as f64 + 1.0 {
                Ok(Value::Int(r as i64))
            } else {
                Err(out_of_range(t))
            }
        }
        (Value::Float(x), DataType::Float8) => Ok(Value::Float(x)),
        (Value::Bool(b), DataType::Bool) => Ok(Value::Bool(b)),
        (Value::Text(s), t) => coerce(&Literal::Str(s), t, col),
        (v, t) if t.is_string() => coerce(&Literal::Str(text_of(&v)), t, col),
        (v, t) => Err(Error::new(
            SqlState::new(b"42846"),
            format!("cannot cast type {} to {t}", value_type_name(&v)),
        )),
    }
}

fn value_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "unknown",
        Value::Bool(_) => "boolean",
        Value::Int(_) => "bigint",
        Value::Float(_) => "double precision",
        Value::Text(_) => "text",
    }
}

pub(crate) fn is_numeric(t: DataType) -> bool {
    t.is_integer() || t == DataType::Float8
}

pub(crate) fn family(t: DataType) -> u8 {
    if is_numeric(t) {
        0
    } else if t.is_string() {
        1
    } else {
        2
    }
}

pub(crate) fn wider(a: DataType, b: DataType) -> DataType {
    let rank = |t: DataType| match t {
        DataType::Int2 => 0,
        DataType::Int4 => 1,
        DataType::Int8 => 2,
        _ => 3,
    };
    if a == DataType::Float8 || b == DataType::Float8 {
        DataType::Float8
    } else if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

/// PostgreSQL's display name of a type in operator errors.
pub(crate) fn type_label(t: DataType) -> String {
    match t {
        DataType::Varchar(_) => "character varying".into(),
        other => other.to_string(),
    }
}

fn no_operator(op: &str, l: DataType, r: DataType) -> Error {
    Error::new(
        SqlState::UNDEFINED_FUNCTION,
        format!(
            "operator does not exist: {} {op} {}",
            type_label(l),
            type_label(r)
        ),
    )
}

fn must_be_bool(what: &str, t: DataType) -> Error {
    Error::new(
        SqlState::DATATYPE_MISMATCH,
        format!("argument of {what} must be type boolean, not type {t}"),
    )
}

// ---------------------------------------------------------------- binding

/// Resolves column references for the binder.
pub(crate) trait Columns {
    /// `Ok(None)` if `expr` is not a column reference.
    fn column(&self, expr: &ast::Expr) -> Result<Option<(usize, DataType)>>;
}

/// No columns in scope (`VALUES`, `DEFAULT`, `SELECT` without `FROM`).
pub(crate) struct NoColumns;

impl Columns for NoColumns {
    fn column(&self, expr: &ast::Expr) -> Result<Option<(usize, DataType)>> {
        match expr {
            ast::Expr::Identifier(i) => Err(Error::new(
                SqlState::UNDEFINED_COLUMN,
                format!("column \"{}\" does not exist", i.value.to_ascii_lowercase()),
            )),
            ast::Expr::CompoundIdentifier(_) => Err(Error::new(
                SqlState::UNDEFINED_TABLE,
                format!("missing FROM-clause entry for {expr}"),
            )),
            _ => Ok(None),
        }
    }
}

/// An expression whose type may still depend on context.
enum Bound {
    Typed(Expr),
    /// Quoted string literal.
    Str(String),
    Null,
    Param(usize),
}

impl Bound {
    fn known_type(&self) -> Option<DataType> {
        match self {
            Bound::Typed(e) => Some(e.data_type()),
            _ => None,
        }
    }
}

pub(crate) struct Binder<'c, 'p, 'a> {
    pub(crate) columns: &'c dyn Columns,
    pub(crate) params: &'p mut Params<'a>,
}

impl Binder<'_, '_, '_> {
    /// Binds `expr`; untyped parts take `hint` (or their default type).
    pub(crate) fn bind(&mut self, expr: &ast::Expr, hint: Option<DataType>) -> Result<Expr> {
        let b = self.bind_inner(expr)?;
        self.resolve(b, hint)
    }

    /// Binds a predicate: the result must be boolean.
    pub(crate) fn bind_predicate(&mut self, expr: &ast::Expr, what: &str) -> Result<Expr> {
        let e = self.bind(expr, Some(DataType::Bool))?;
        if e.data_type() != DataType::Bool {
            return Err(must_be_bool(what, e.data_type()));
        }
        Ok(e)
    }

    /// Binds a value assigned to `column` (INSERT, UPDATE, DEFAULT).
    pub(crate) fn bind_assignment(
        &mut self,
        expr: &ast::Expr,
        ty: DataType,
        column: &str,
    ) -> Result<Expr> {
        let e = match self.bind_inner(expr)? {
            // Untyped literals are parsed by the column type directly, which
            // also keeps PostgreSQL's error messages for bad input.
            Bound::Str(s) => Expr::Const(coerce(&Literal::Str(s), ty, column)?, ty),
            Bound::Null => Expr::Const(Value::Null, ty),
            Bound::Param(n) => self.params.expr(n, ty, column)?,
            Bound::Typed(e) => e,
        };
        assign(e, ty, column)
    }

    fn resolve(&mut self, b: Bound, hint: Option<DataType>) -> Result<Expr> {
        Ok(match b {
            Bound::Typed(e) => e,
            Bound::Str(s) => {
                let ty = hint.unwrap_or(DataType::Text);
                Expr::Const(coerce(&Literal::Str(s), ty, "?column?")?, ty)
            }
            Bound::Null => Expr::Const(Value::Null, hint.unwrap_or(DataType::Text)),
            Bound::Param(n) => match hint {
                Some(ty) => self.params.expr(n, ty, "?column?")?,
                None => self.params.untyped_expr(n)?,
            },
        })
    }

    /// Resolves two operands, each taking the other's type when it has none.
    fn resolve_pair(&mut self, l: Bound, r: Bound) -> Result<(Expr, Expr)> {
        let (lt, rt) = (l.known_type(), r.known_type());
        let l = self.resolve(l, rt)?;
        let r = self.resolve(r, lt.or(Some(l.data_type())))?;
        Ok((l, r))
    }

    fn bind_inner(&mut self, expr: &ast::Expr) -> Result<Bound> {
        use ast::Expr as A;
        // A reserved word in PostgreSQL, so never a column.
        if let A::Identifier(i) = expr
            && i.quote_style.is_none()
            && i.value.eq_ignore_ascii_case("current_role")
        {
            return Ok(Bound::Typed(Expr::Session(SessionFn::CurrentUser)));
        }
        if let Some((i, ty)) = self.columns.column(expr)? {
            return Ok(Bound::Typed(Expr::Column(i, ty)));
        }
        Ok(match expr {
            A::Nested(inner) => self.bind_inner(inner)?,
            A::Value(v) => match &v.value {
                ast::Value::Null => Bound::Null,
                ast::Value::SingleQuotedString(s) => Bound::Str(s.clone()),
                ast::Value::Placeholder(p) => Bound::Param(Params::index(p)?),
                ast::Value::Boolean(b) => {
                    Bound::Typed(Expr::Const(Value::Bool(*b), DataType::Bool))
                }
                ast::Value::Number(..) => {
                    let (v, t) = natural(&Literal::from_expr(expr)?)?;
                    Bound::Typed(Expr::Const(v, t))
                }
                other => return Err(unsupported(&format!("literal {other}"))),
            },
            A::UnaryOp { op, expr: inner } => match op {
                UnaryOperator::Minus | UnaryOperator::Plus if matches!(inner.as_ref(), A::Value(v) if matches!(v.value, ast::Value::Number(..))) =>
                {
                    // Fold signed number literals so i64::MIN parses.
                    let (v, t) = natural(&Literal::from_expr(expr)?)?;
                    Bound::Typed(Expr::Const(v, t))
                }
                UnaryOperator::Minus | UnaryOperator::Plus => {
                    let b = self.bind_inner(inner)?;
                    let e = self.resolve(b, None)?;
                    let t = e.data_type();
                    if !is_numeric(t) {
                        return Err(Error::new(
                            SqlState::UNDEFINED_FUNCTION,
                            format!("operator does not exist: {op} {}", type_label(t)),
                        ));
                    }
                    if *op == UnaryOperator::Plus {
                        Bound::Typed(e)
                    } else {
                        Bound::Typed(Expr::Neg(Box::new(e), t))
                    }
                }
                UnaryOperator::Not => {
                    let e = self.bind(inner, Some(DataType::Bool))?;
                    if e.data_type() != DataType::Bool {
                        return Err(must_be_bool("NOT", e.data_type()));
                    }
                    Bound::Typed(Expr::Not(Box::new(e)))
                }
                other => return Err(unsupported(&format!("operator {other}"))),
            },
            A::BinaryOp { left, op, right } => self.binary(left, op, right)?,
            A::IsNull(inner) | A::IsNotNull(inner) => {
                let e = self.bind(inner, Some(DataType::Text))?;
                Bound::Typed(Expr::IsNull {
                    expr: Box::new(e),
                    negated: matches!(expr, A::IsNotNull(_)),
                })
            }
            A::In {
                expr: inner,
                target,
                negated,
                ..
            } => {
                let ast::InTarget::List(list) = target else {
                    return Err(unsupported("IN with a subquery"));
                };
                let target = self.bind_inner(inner)?;
                let mut items: Vec<Bound> = list
                    .iter()
                    .map(|e| self.bind_inner(e))
                    .collect::<Result<_>>()?;
                let ty = target
                    .known_type()
                    .or_else(|| items.iter().find_map(Bound::known_type));
                let target = self.resolve(target, ty)?;
                let ty = target.data_type();
                let list = items
                    .drain(..)
                    .map(|b| {
                        let e = self.resolve(b, Some(ty))?;
                        comparable("=", ty, e.data_type())?;
                        Ok(e)
                    })
                    .collect::<Result<_>>()?;
                Bound::Typed(Expr::InList {
                    expr: Box::new(target),
                    list,
                    negated: *negated,
                })
            }
            A::Between {
                expr: inner,
                negated,
                low,
                high,
            } => {
                let ge = self.compare_exprs(inner, CmpOp::GtEq, low)?;
                let le = self.compare_exprs(inner, CmpOp::LtEq, high)?;
                let both = Expr::And(Box::new(ge), Box::new(le));
                Bound::Typed(if *negated {
                    Expr::Not(Box::new(both))
                } else {
                    both
                })
            }
            A::Cast {
                expr: inner,
                data_type,
                format: None,
                ..
            } => {
                let to = crate::bind::data_type(data_type)?;
                let e = match self.bind_inner(inner)? {
                    Bound::Str(s) => Expr::Const(coerce(&Literal::Str(s), to, "?column?")?, to),
                    Bound::Null => Expr::Const(Value::Null, to),
                    Bound::Param(n) => self.params.expr(n, to, "?column?")?,
                    Bound::Typed(e) if e.data_type() == to => e,
                    Bound::Typed(e) => {
                        let from = e.data_type();
                        let ok = from == to
                            || (is_numeric(from) && is_numeric(to))
                            || to.is_string()
                            || from.is_string();
                        if !ok {
                            return Err(Error::new(
                                SqlState::new(b"42846"),
                                format!(
                                    "cannot cast type {} to {}",
                                    type_label(from),
                                    type_label(to)
                                ),
                            ));
                        }
                        fold(Expr::Cast {
                            expr: Box::new(e),
                            to,
                            column: None,
                        })?
                    }
                };
                Bound::Typed(e)
            }
            A::Function(f) if f.name.to_string().eq_ignore_ascii_case("coalesce") => {
                Bound::Typed(self.coalesce(f)?)
            }
            A::Function(f) => Bound::Typed(session_function(f)?),
            other => return Err(unsupported(&format!("expression `{other}`"))),
        })
    }

    fn coalesce(&mut self, f: &ast::Function) -> Result<Expr> {
        let args = plain_args(f)?;
        if args.is_empty() {
            return Err(Error::new(
                SqlState::SYNTAX_ERROR,
                "COALESCE needs at least one argument",
            ));
        }
        let bound: Vec<Bound> = args
            .iter()
            .map(|a| self.bind_inner(a))
            .collect::<Result<_>>()?;
        // The result type is the widest typed argument (text if none is typed).
        let mut ty: Option<DataType> = None;
        for t in bound.iter().filter_map(Bound::known_type) {
            ty = Some(match ty {
                None => t,
                Some(prev) if family(prev) != family(t) => {
                    return Err(Error::new(
                        SqlState::DATATYPE_MISMATCH,
                        format!(
                            "COALESCE types {} and {} cannot be matched",
                            type_label(prev),
                            type_label(t)
                        ),
                    ));
                }
                Some(prev) if is_numeric(prev) => wider(prev, t),
                Some(prev) => prev,
            });
        }
        let ty = ty.unwrap_or(DataType::Text);
        let args = bound
            .into_iter()
            .map(|b| {
                let e = self.resolve(b, Some(ty))?;
                Ok(if e.data_type() == ty || !is_numeric(ty) {
                    e
                } else {
                    fold(Expr::Cast {
                        expr: Box::new(e),
                        to: ty,
                        column: None,
                    })?
                })
            })
            .collect::<Result<_>>()?;
        fold(Expr::Coalesce(args, ty))
    }

    fn compare_exprs(&mut self, l: &ast::Expr, op: CmpOp, r: &ast::Expr) -> Result<Expr> {
        let (l, r) = (self.bind_inner(l)?, self.bind_inner(r)?);
        let (l, r) = self.resolve_pair(l, r)?;
        comparable(cmp_symbol(op), l.data_type(), r.data_type())?;
        Ok(Expr::Compare {
            op,
            left: Box::new(l),
            right: Box::new(r),
        })
    }

    fn binary(
        &mut self,
        left: &ast::Expr,
        op: &BinaryOperator,
        right: &ast::Expr,
    ) -> Result<Bound> {
        use BinaryOperator as B;
        let cmp = match op {
            B::Eq => Some(CmpOp::Eq),
            B::NotEq => Some(CmpOp::NotEq),
            B::Lt => Some(CmpOp::Lt),
            B::LtEq => Some(CmpOp::LtEq),
            B::Gt => Some(CmpOp::Gt),
            B::GtEq => Some(CmpOp::GtEq),
            _ => None,
        };
        if let Some(op) = cmp {
            return Ok(Bound::Typed(self.compare_exprs(left, op, right)?));
        }
        match op {
            B::And | B::Or => {
                let what = if *op == B::And { "AND" } else { "OR" };
                let l = self.bind(left, Some(DataType::Bool))?;
                let r = self.bind(right, Some(DataType::Bool))?;
                for e in [&l, &r] {
                    if e.data_type() != DataType::Bool {
                        return Err(must_be_bool(what, e.data_type()));
                    }
                }
                let (l, r) = (Box::new(l), Box::new(r));
                Ok(Bound::Typed(if *op == B::And {
                    Expr::And(l, r)
                } else {
                    Expr::Or(l, r)
                }))
            }
            B::StringConcat => {
                let l = self.bind(left, Some(DataType::Text))?;
                let r = self.bind(right, Some(DataType::Text))?;
                Ok(Bound::Typed(Expr::Concat(Box::new(l), Box::new(r))))
            }
            B::Plus | B::Minus | B::Multiply | B::Divide | B::Modulo => {
                let arith_op = match op {
                    B::Plus => ArithOp::Add,
                    B::Minus => ArithOp::Sub,
                    B::Multiply => ArithOp::Mul,
                    B::Divide => ArithOp::Div,
                    _ => ArithOp::Mod,
                };
                let (l, r) = (self.bind_inner(left)?, self.bind_inner(right)?);
                if l.known_type().is_none() && r.known_type().is_none() {
                    return Err(Error::new(
                        SqlState::new(b"42725"),
                        format!("operator is not unique: unknown {op} unknown"),
                    ));
                }
                let (l, r) = self.resolve_pair(l, r)?;
                let (lt, rt) = (l.data_type(), r.data_type());
                if !is_numeric(lt) || !is_numeric(rt) {
                    return Err(no_operator(&op.to_string(), lt, rt));
                }
                let ty = wider(lt, rt);
                Ok(Bound::Typed(fold(Expr::Arith {
                    op: arith_op,
                    left: Box::new(l),
                    right: Box::new(r),
                    ty,
                })?))
            }
            other => Err(unsupported(&format!("operator {other}"))),
        }
    }
}

/// Evaluates constant subtrees at bind time (casts and arithmetic on
/// literals), so errors such as `'abc'::int` surface while planning.
fn fold(e: Expr) -> Result<Expr> {
    if e.is_constant() && !matches!(e, Expr::Const(..)) {
        let ty = e.data_type();
        Ok(Expr::Const(e.eval(&[], &NoSession)?, ty))
    } else {
        Ok(e)
    }
}

fn cmp_symbol(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "=",
        CmpOp::NotEq => "<>",
        CmpOp::Lt => "<",
        CmpOp::LtEq => "<=",
        CmpOp::Gt => ">",
        CmpOp::GtEq => ">=",
    }
}

fn comparable(op: &str, l: DataType, r: DataType) -> Result<()> {
    if family(l) == family(r) {
        Ok(())
    } else {
        Err(no_operator(op, l, r))
    }
}

/// Wraps `e` so its value is converted to column type `ty` on assignment.
/// Rejects the conversions PostgreSQL has no assignment cast for.
pub(crate) fn assign(e: Expr, ty: DataType, column: &str) -> Result<Expr> {
    let from = e.data_type();
    let exact = from == ty && !matches!(ty, DataType::Varchar(Some(_)));
    if exact {
        return Ok(e);
    }
    let allowed = (is_numeric(from) && is_numeric(ty))
        || ty.is_string()
        || (from == DataType::Bool && ty == DataType::Bool);
    if !allowed {
        return Err(Error::new(
            SqlState::DATATYPE_MISMATCH,
            format!(
                "column \"{column}\" is of type {ty} but expression is of type {}",
                type_label(from)
            ),
        ));
    }
    fold(Expr::Cast {
        expr: Box::new(e),
        to: ty,
        column: Some(column.to_owned()),
    })
}

/// Names of the aggregate functions CataSQL implements.
pub(crate) const AGGREGATES: [&str; 8] = [
    "count", "sum", "avg", "min", "max", "bool_and", "bool_or", "every",
];

/// The positional arguments of a plain function call.
pub(crate) fn plain_args(f: &ast::Function) -> Result<Vec<&ast::Expr>> {
    match &f.args {
        ast::FunctionArguments::None => Ok(Vec::new()),
        ast::FunctionArguments::Subquery(_) => Err(unsupported("subquery as a function argument")),
        ast::FunctionArguments::List(l) => {
            if l.duplicate_treatment.is_some() || !l.clauses.is_empty() {
                return Err(unsupported(&format!(
                    "{} with DISTINCT or ORDER BY",
                    f.name
                )));
            }
            l.args
                .iter()
                .map(|a| match a {
                    ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(e)) => Ok(e),
                    other => Err(unsupported(&format!("function argument {other}"))),
                })
                .collect()
        }
    }
}

fn session_function(f: &ast::Function) -> Result<Expr> {
    let no_args = match &f.args {
        ast::FunctionArguments::None => true,
        ast::FunctionArguments::List(l) => l.args.is_empty(),
        ast::FunctionArguments::Subquery(_) => false,
    };
    let name = f.name.to_string().to_ascii_lowercase();
    let func = match name.as_str() {
        "version" | "pg_catalog.version" => SessionFn::Version,
        "current_database" | "pg_catalog.current_database" => SessionFn::CurrentDatabase,
        "current_schema" | "pg_catalog.current_schema" => SessionFn::CurrentSchema,
        "current_user" | "current_role" | "user" => SessionFn::CurrentUser,
        "session_user" => SessionFn::SessionUser,
        n if AGGREGATES.contains(&n) => {
            return Err(Error::new(
                SqlState::new(b"42803"),
                "aggregate functions are not allowed here",
            ));
        }
        _ => return Err(unsupported(&format!("function {name}()"))),
    };
    if !no_args {
        return Err(Error::new(
            SqlState::UNDEFINED_FUNCTION,
            format!("function {name} does not accept arguments"),
        ));
    }
    Ok(Expr::Session(func))
}

/// Column name PostgreSQL gives a select-list expression.
pub(crate) fn output_name(expr: &ast::Expr) -> String {
    use ast::Expr as A;
    match expr {
        A::Identifier(i) => crate::bind::ident(i),
        A::CompoundIdentifier(parts) => parts
            .last()
            .map_or_else(|| "?column?".into(), crate::bind::ident),
        A::Nested(inner) => output_name(inner),
        A::Cast {
            expr: inner,
            data_type,
            ..
        } => match inner.as_ref() {
            A::Identifier(_) | A::CompoundIdentifier(_) | A::Cast { .. } => output_name(inner),
            _ => crate::bind::data_type(data_type)
                .map(|t| short_name(t).to_owned())
                .unwrap_or_else(|_| "?column?".into()),
        },
        A::Function(f) => f
            .name
            .to_string()
            .to_ascii_lowercase()
            .rsplit('.')
            .next()
            .unwrap_or("?column?")
            .to_owned(),
        _ => "?column?".into(),
    }
}

/// PostgreSQL's short type name, used as the column name of a cast.
pub(crate) fn short_name(dt: DataType) -> &'static str {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn eval_sql(sql: &str) -> Result<Value> {
        let ast = catasql_parser::parse_expr(sql)?;
        let mut params = Params::infer(&[]);
        let mut b = Binder {
            columns: &NoColumns,
            params: &mut params,
        };
        b.bind(&ast, None)?.eval(&[], &NoSession)
    }

    fn state(sql: &str) -> String {
        eval_sql(sql).unwrap_err().state.as_str().to_owned()
    }

    #[test]
    fn arithmetic_and_overflow() {
        assert_eq!(eval_sql("1 + 2 * 3").unwrap(), Value::Int(7));
        assert_eq!(eval_sql("7 / 2").unwrap(), Value::Int(3));
        assert_eq!(eval_sql("-7 % 3").unwrap(), Value::Int(-1));
        assert_eq!(eval_sql("1 + 0.5").unwrap(), Value::Float(1.5));
        assert_eq!(
            eval_sql("2147483647 + 1").unwrap_err().state.as_str(),
            "22003"
        );
        assert_eq!(
            eval_sql("2147483648 + 1").unwrap(),
            Value::Int(2_147_483_649)
        );
        assert_eq!(state("1 / 0"), "22012");
        assert_eq!(state("1.0 / 0"), "22012");
        assert_eq!(
            eval_sql("-9223372036854775808").unwrap(),
            Value::Int(i64::MIN)
        );
        assert_eq!(state("1 + 'abc'"), "22P02");
        assert_eq!(eval_sql("1 + '2'").unwrap(), Value::Int(3));
        assert_eq!(state("'1' + '2'"), "42725");
        assert_eq!(state("true + 1"), "42883");
    }

    #[test]
    fn three_valued_logic() {
        assert_eq!(eval_sql("NULL AND false").unwrap(), Value::Bool(false));
        assert_eq!(eval_sql("NULL AND true").unwrap(), Value::Null);
        assert_eq!(eval_sql("NULL OR true").unwrap(), Value::Bool(true));
        assert_eq!(eval_sql("NOT (1 = NULL)").unwrap(), Value::Null);
        assert_eq!(eval_sql("NULL IS NULL").unwrap(), Value::Bool(true));
        assert_eq!(eval_sql("2 IN (1, 2)").unwrap(), Value::Bool(true));
        assert_eq!(eval_sql("3 IN (1, NULL)").unwrap(), Value::Null);
        assert_eq!(eval_sql("3 NOT IN (1, 2)").unwrap(), Value::Bool(true));
        assert_eq!(eval_sql("2 BETWEEN 1 AND 3").unwrap(), Value::Bool(true));
        assert_eq!(state("1 AND true"), "42804");
    }

    #[test]
    fn comparisons_and_casts() {
        assert_eq!(eval_sql("1 = 1.0").unwrap(), Value::Bool(true));
        assert_eq!(eval_sql("'b' > 'a'").unwrap(), Value::Bool(true));
        assert_eq!(
            eval_sql("'NaN'::float8 > 1e308").unwrap(),
            Value::Bool(true)
        );
        assert_eq!(state("1 = 'x'::text"), "42883");
        assert_eq!(eval_sql("'12'::int8 + 1").unwrap(), Value::Int(13));
        assert_eq!(eval_sql("2.5::int").unwrap(), Value::Int(3));
        assert_eq!(eval_sql("true::text").unwrap(), Value::Text("true".into()));
        assert_eq!(
            eval_sql("'a' || 1 || true").unwrap(),
            Value::Text("a1true".into())
        );
        assert_eq!(state("70000::smallint"), "22003");
        assert_eq!(state("9223372036854775808::int8"), "22003");
        assert_eq!(
            eval_sql("(-9223372036854775808.0)::int8").unwrap(),
            Value::Int(i64::MIN)
        );
        assert_eq!(state("true::int"), "42846");
    }
}
