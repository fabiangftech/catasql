//! CataSQL values → PostgreSQL wire values (text or binary format).

use std::sync::Arc;

use catasql_executor::catasql_catalog::{DataType, Value};
use pgwire::api::Type;
use pgwire::api::portal::Format;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo};
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::data::DataRow;

pub(crate) fn pg_type(dt: DataType) -> Type {
    Type::from_oid(dt.pg_oid()).unwrap_or(Type::TEXT)
}

pub(crate) fn schema(columns: &[(String, DataType)], format: &Format) -> Arc<Vec<FieldInfo>> {
    Arc::new(
        columns
            .iter()
            .enumerate()
            .map(|(i, (name, dt))| {
                FieldInfo::new(name.clone(), None, None, pg_type(*dt), format.format_for(i))
            })
            .collect(),
    )
}

fn mismatch(v: &Value, dt: DataType) -> PgWireError {
    PgWireError::ApiError(format!("value {v:?} does not match column type {dt}").into())
}

/// PostgreSQL spells non-finite floats `NaN`, `Infinity`, `-Infinity` in text
/// format (pgwire would print `inf`).
fn float_text(x: f64) -> Option<String> {
    if x.is_nan() {
        Some("NaN".to_owned())
    } else if x.is_infinite() {
        Some(if x > 0.0 { "Infinity" } else { "-Infinity" }.to_owned())
    } else {
        None
    }
}

fn encode_value(
    enc: &mut DataRowEncoder,
    v: &Value,
    dt: DataType,
    format: FieldFormat,
) -> PgWireResult<()> {
    let int = |v: &Value| match v {
        Value::Null => Ok(None),
        Value::Int(i) => Ok(Some(*i)),
        other => Err(mismatch(other, dt)),
    };
    match dt {
        // Values were range-checked on insert, so the casts cannot truncate.
        DataType::Int2 => enc.encode_field(&int(v)?.map(|i| i as i16)),
        DataType::Int4 => enc.encode_field(&int(v)?.map(|i| i as i32)),
        DataType::Int8 => enc.encode_field(&int(v)?),
        DataType::Float8 => match v {
            Value::Null => enc.encode_field(&None::<f64>),
            Value::Float(x) => match (format, float_text(*x)) {
                (FieldFormat::Text, Some(s)) => enc.encode_field(&s),
                _ => enc.encode_field(x),
            },
            other => Err(mismatch(other, dt)),
        },
        DataType::Bool => match v {
            Value::Null => enc.encode_field(&None::<bool>),
            Value::Bool(b) => enc.encode_field(b),
            other => Err(mismatch(other, dt)),
        },
        DataType::Text | DataType::Varchar(_) => match v {
            Value::Null => enc.encode_field(&None::<String>),
            Value::Text(s) => enc.encode_field(s),
            other => Err(mismatch(other, dt)),
        },
    }
}

pub(crate) fn rows(
    schema: &Arc<Vec<FieldInfo>>,
    types: &[DataType],
    rows: Vec<Vec<Value>>,
) -> PgWireResult<Vec<PgWireResult<DataRow>>> {
    let mut enc = DataRowEncoder::new(Arc::clone(schema));
    rows.into_iter()
        .map(|row| {
            for ((v, dt), field) in row.iter().zip(types).zip(schema.iter()) {
                encode_value(&mut enc, v, *dt, field.format())?;
            }
            Ok(Ok(enc.take_row()))
        })
        .collect()
}
