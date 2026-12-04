//! Constant literals and their coercion to column types, PostgreSQL-style:
//! quoted strings are untyped and parsed by the target type, numbers with a
//! fraction are rounded (half away from zero) into integer columns.

use catasql_catalog::{DataType, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{self, Expr, UnaryOperator};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Literal {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
}

impl Literal {
    pub(crate) fn from_expr(expr: &Expr) -> Result<Self> {
        match expr {
            Expr::Value(v) => match &v.value {
                ast::Value::Null => Ok(Literal::Null),
                ast::Value::Boolean(b) => Ok(Literal::Bool(*b)),
                ast::Value::Number(n, _) => Ok(Literal::Number(n.clone())),
                ast::Value::SingleQuotedString(s) => Ok(Literal::Str(s.clone())),
                other => Err(unsupported(&format!("literal {other}"))),
            },
            Expr::Nested(inner) => Literal::from_expr(inner),
            Expr::UnaryOp { op, expr } => match (op, Literal::from_expr(expr)?) {
                (UnaryOperator::Plus, Literal::Number(n)) => Ok(Literal::Number(n)),
                (UnaryOperator::Minus, Literal::Number(n)) => Ok(Literal::Number(
                    n.strip_prefix('-')
                        .map_or_else(|| format!("-{n}"), str::to_owned),
                )),
                (op, lit) => Err(Error::new(
                    SqlState::UNDEFINED_FUNCTION,
                    format!("operator does not exist: {op} {}", lit.type_name()),
                )),
            },
            other => Err(unsupported(&format!(
                "expression `{other}` (only constant literals in v0.1)"
            ))),
        }
    }

    /// PostgreSQL's name for the literal's own type, for error messages.
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Literal::Null | Literal::Str(_) => "unknown",
            Literal::Bool(_) => "boolean",
            Literal::Number(n) if n.parse::<i64>().is_ok() => "integer",
            Literal::Number(_) => "numeric",
        }
    }
}

pub(crate) fn unsupported(what: &str) -> Error {
    Error::new(
        SqlState::FEATURE_NOT_SUPPORTED,
        format!("{what} is not supported yet"),
    )
}

/// Coerces a literal into a value of `ty`. `column` names the target for
/// error messages.
pub(crate) fn coerce(lit: &Literal, ty: DataType, column: &str) -> Result<Value> {
    match (lit, ty) {
        (Literal::Null, _) => Ok(Value::Null),
        (Literal::Bool(b), DataType::Bool) => Ok(Value::Bool(*b)),
        (Literal::Number(n), t) if t.is_integer() => number_to_int(n, t),
        (Literal::Number(n), DataType::Float8) => n
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .map(Value::Float)
            .ok_or_else(|| out_of_range(ty)),
        (Literal::Str(s), DataType::Bool) => parse_bool(s)
            .map(Value::Bool)
            .ok_or_else(|| invalid_input(ty, s)),
        (Literal::Str(s), t) if t.is_integer() => {
            let trimmed = s.trim();
            match trimmed.parse::<i64>() {
                Ok(i) => check_int_range(i, t),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::num::IntErrorKind::PosOverflow | std::num::IntErrorKind::NegOverflow
                    ) =>
                {
                    Err(out_of_range(t))
                }
                Err(_) => Err(invalid_input(t, s)),
            }
        }
        (Literal::Str(s), DataType::Float8) => parse_float(s)
            .map(Value::Float)
            .ok_or_else(|| invalid_input(ty, s)),
        (Literal::Str(s), DataType::Text | DataType::Varchar(None)) => Ok(Value::Text(s.clone())),
        (Literal::Str(s), DataType::Varchar(Some(max))) => {
            if s.chars().count() > max as usize {
                Err(Error::new(
                    SqlState::STRING_DATA_RIGHT_TRUNCATION,
                    format!("value too long for type {ty}"),
                ))
            } else {
                Ok(Value::Text(s.clone()))
            }
        }
        (lit, ty) => Err(Error::new(
            SqlState::DATATYPE_MISMATCH,
            format!(
                "column \"{column}\" is of type {ty} but expression is of type {}",
                lit.type_name()
            ),
        )),
    }
}

/// Converts an already typed value (a bound parameter or a cast result) to
/// `ty`, with PostgreSQL's assignment-cast rules.
pub(crate) fn cast_value(v: &Value, ty: DataType, column: &str) -> Result<Value> {
    match (v, ty) {
        (Value::Null, _) => Ok(Value::Null),
        (Value::Int(i), t) if t.is_integer() => check_int_range(*i, t),
        (Value::Int(i), DataType::Float8) => Ok(Value::Float(*i as f64)),
        (Value::Float(x), t) if t.is_integer() => {
            if x.is_finite() {
                number_to_int(&x.to_string(), t)
            } else {
                Err(out_of_range(t))
            }
        }
        (Value::Float(x), DataType::Float8) => Ok(Value::Float(*x)),
        (Value::Bool(b), DataType::Bool) => Ok(Value::Bool(*b)),
        (Value::Text(s), t) => coerce(&Literal::Str(s.clone()), t, column),
        (v, t) if t.is_string() => coerce(&Literal::Str(v.to_string()), t, column),
        (v, t) => Err(Error::new(
            SqlState::DATATYPE_MISMATCH,
            format!(
                "column \"{column}\" is of type {t} but expression is of type {}",
                value_type_name(v)
            ),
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

/// Type of an untyped literal in a context without a target type
/// (`SELECT 1`): `integer`, `bigint`, `double precision` (PostgreSQL would
/// say `numeric`), `text` or `boolean`.
pub(crate) fn natural(lit: &Literal) -> Result<(Value, DataType)> {
    Ok(match lit {
        Literal::Null => (Value::Null, DataType::Text),
        Literal::Bool(b) => (Value::Bool(*b), DataType::Bool),
        Literal::Str(s) => (Value::Text(s.clone()), DataType::Text),
        Literal::Number(n) => match n.parse::<i64>() {
            Ok(i) if i32::try_from(i).is_ok() => (Value::Int(i), DataType::Int4),
            Ok(i) => (Value::Int(i), DataType::Int8),
            Err(_) => {
                let x: f64 = n.parse().map_err(|_| invalid_input(DataType::Float8, n))?;
                (Value::Float(x), DataType::Float8)
            }
        },
    })
}

fn number_to_int(n: &str, ty: DataType) -> Result<Value> {
    if let Ok(i) = n.parse::<i64>() {
        return check_int_range(i, ty);
    }
    let x: f64 = n.parse().map_err(|_| invalid_input(ty, n))?;
    let r = x.round();
    // i64::MAX as f64 rounds up to 2^63, which is already out of range.
    if !r.is_finite() || r < i64::MIN as f64 || r >= i64::MAX as f64 {
        return Err(out_of_range(ty));
    }
    check_int_range(r as i64, ty)
}

fn check_int_range(i: i64, ty: DataType) -> Result<Value> {
    let ok = match ty {
        DataType::Int2 => i16::try_from(i).is_ok(),
        DataType::Int4 => i32::try_from(i).is_ok(),
        _ => true,
    };
    if ok {
        Ok(Value::Int(i))
    } else {
        Err(out_of_range(ty))
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "t" | "true" | "y" | "yes" | "on" | "1" => Some(true),
        "f" | "false" | "n" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn parse_float(s: &str) -> Option<f64> {
    match s.trim().to_ascii_lowercase().as_str() {
        "nan" => Some(f64::NAN),
        "infinity" | "inf" | "+infinity" | "+inf" => Some(f64::INFINITY),
        "-infinity" | "-inf" => Some(f64::NEG_INFINITY),
        t => t.parse::<f64>().ok().filter(|x| x.is_finite()),
    }
}

fn out_of_range(ty: DataType) -> Error {
    let msg = match ty {
        DataType::Float8 => "value out of range for type double precision".to_owned(),
        t => format!("{t} out of range"),
    };
    Error::new(SqlState::NUMERIC_VALUE_OUT_OF_RANGE, msg)
}

fn invalid_input(ty: DataType, s: &str) -> Error {
    Error::new(
        SqlState::INVALID_TEXT_REPRESENTATION,
        format!("invalid input syntax for type {ty}: \"{s}\""),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(n: &str) -> Literal {
        Literal::Number(n.into())
    }

    #[test]
    fn integers_round_and_check_range() {
        assert_eq!(
            coerce(&num("2.5"), DataType::Int4, "c").unwrap(),
            Value::Int(3)
        );
        assert_eq!(
            coerce(&num("-2.5"), DataType::Int4, "c").unwrap(),
            Value::Int(-3)
        );
        assert_eq!(
            coerce(&num("32768"), DataType::Int2, "c")
                .unwrap_err()
                .state,
            SqlState::NUMERIC_VALUE_OUT_OF_RANGE
        );
        assert_eq!(
            coerce(&num("9223372036854775808"), DataType::Int8, "c")
                .unwrap_err()
                .state,
            SqlState::NUMERIC_VALUE_OUT_OF_RANGE
        );
        assert_eq!(
            coerce(&Literal::Str(" 42 ".into()), DataType::Int8, "c").unwrap(),
            Value::Int(42)
        );
    }

    #[test]
    fn strings_are_parsed_by_the_target_type() {
        assert_eq!(
            coerce(&Literal::Str("yes".into()), DataType::Bool, "c").unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            coerce(&Literal::Str("abc".into()), DataType::Int4, "c")
                .unwrap_err()
                .state,
            SqlState::INVALID_TEXT_REPRESENTATION
        );
        assert_eq!(
            coerce(
                &Literal::Str("abcd".into()),
                DataType::Varchar(Some(3)),
                "c"
            )
            .unwrap_err()
            .state,
            SqlState::STRING_DATA_RIGHT_TRUNCATION
        );
        assert_eq!(
            coerce(&num("1"), DataType::Text, "c").unwrap_err().state,
            SqlState::DATATYPE_MISMATCH
        );
    }
}
