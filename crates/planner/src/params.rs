//! Statement parameters (`$1`, `$2`, …) for the extended query protocol.
//!
//! Planning runs in one of two modes:
//! - **infer** (Parse/Describe): each `$n` takes the type of its context (the
//!   target column of an INSERT, the column it is compared with, or an
//!   explicit cast) unless the client declared it. A dummy value of that type
//!   stands in for the parameter so planning can go on.
//! - **bind** (Execute): `$n` is replaced by the client's value, converted to
//!   the context type.
//! - **generic** (cached plans): `$n` becomes [`Expr::Param`], evaluated at
//!   execution. A context that needs the value while planning (`LIMIT $1`)
//!   makes the plan non-generic.

use catasql_catalog::{DataType, Value};
use catasql_core::{Error, Result, SqlState};

use crate::Expr;
use crate::literal::cast_value;

#[derive(Debug)]
pub(crate) struct Params<'a> {
    types: Vec<Option<DataType>>,
    values: Option<&'a [Value]>,
    max_index: usize,
    generic: bool,
    /// Generic mode only: a value was needed while planning.
    pub(crate) needs_values: bool,
}

impl<'a> Params<'a> {
    pub(crate) fn infer(declared: &[Option<DataType>]) -> Self {
        Self {
            types: declared.to_vec(),
            values: None,
            max_index: 0,
            generic: false,
            needs_values: false,
        }
    }

    pub(crate) fn generic(declared: &[Option<DataType>]) -> Self {
        Self {
            generic: true,
            ..Self::infer(declared)
        }
    }

    pub(crate) fn bind(types: &[Option<DataType>], values: &'a [Value]) -> Self {
        Self {
            types: types.to_vec(),
            values: Some(values),
            max_index: 0,
            generic: false,
            needs_values: false,
        }
    }

    /// Parses `$n` into a 1-based index.
    pub(crate) fn index(placeholder: &str) -> Result<usize> {
        placeholder
            .strip_prefix('$')
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n >= 1)
            .ok_or_else(|| {
                Error::new(
                    SqlState::SYNTAX_ERROR,
                    format!("unsupported placeholder {placeholder} (use $1, $2, …)"),
                )
            })
    }

    fn slot(&mut self, n: usize) -> &mut Option<DataType> {
        self.max_index = self.max_index.max(n);
        if self.types.len() < n {
            self.types.resize(n, None);
        }
        &mut self.types[n - 1]
    }

    /// The value of `$n` in a context that expects `target`.
    pub(crate) fn resolve(&mut self, n: usize, target: DataType, column: &str) -> Result<Value> {
        let slot = self.slot(n);
        if slot.is_none() {
            *slot = Some(target);
        }
        if self.generic {
            self.needs_values = true;
        }
        match self.values {
            None => Ok(dummy(target)),
            Some(values) => {
                let v = values.get(n - 1).ok_or_else(|| missing(n))?;
                cast_value(v, target, column)
            }
        }
    }

    /// `$n` in a context that expects `target`, as an expression: a
    /// [`Expr::Param`] in generic mode, else the (converted) value.
    pub(crate) fn expr(&mut self, n: usize, target: DataType, column: &str) -> Result<Expr> {
        if self.generic {
            let slot = self.slot(n);
            if slot.is_none() {
                *slot = Some(target);
            }
            return Ok(Expr::Param {
                n,
                ty: target,
                column: column.to_owned(),
            });
        }
        Ok(Expr::Const(self.resolve(n, target, column)?, target))
    }

    /// [`expr`](Self::expr) where the context gives no type.
    pub(crate) fn untyped_expr(&mut self, n: usize) -> Result<Expr> {
        let ty = self.slot(n).ok_or_else(|| undetermined(n))?;
        self.expr(n, ty, "?column?")
    }

    /// Whether any `$n` was referenced.
    pub(crate) fn used(&self) -> bool {
        self.max_index > 0
    }

    /// Parameter types after inference; every `$n` up to the highest one
    /// used (or declared) must have a type.
    pub(crate) fn finish(self) -> Result<Vec<DataType>> {
        let count = self.max_index.max(self.types.len());
        (1..=count)
            .map(|n| {
                self.types
                    .get(n - 1)
                    .copied()
                    .flatten()
                    .ok_or_else(|| undetermined(n))
            })
            .collect()
    }
}

pub(crate) fn missing(n: usize) -> Error {
    Error::new(
        SqlState::new(b"08P01"),
        format!("missing value for parameter ${n}"),
    )
}

fn undetermined(n: usize) -> Error {
    Error::new(
        SqlState::new(b"42P18"),
        format!("could not determine data type of parameter ${n}"),
    )
}

/// A non-NULL placeholder value of `ty`, so infer-mode planning passes NOT NULL
/// and length checks.
fn dummy(ty: DataType) -> Value {
    match ty {
        DataType::Bool => Value::Bool(false),
        DataType::Int2 | DataType::Int4 | DataType::Int8 => Value::Int(0),
        DataType::Float8 => Value::Float(0.0),
        DataType::Text | DataType::Varchar(_) => Value::Text(String::new()),
    }
}
