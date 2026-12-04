//! Session settings: `SET`, `SHOW`, `RESET`, `DISCARD ALL`, and transaction
//! modes (`BEGIN ISOLATION LEVEL …`, `SET TRANSACTION …`).

use std::collections::BTreeMap;

use catasql_catalog::{DataType, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{
    self, Expr, Ident, ObjectName, TransactionAccessMode, TransactionIsolationLevel,
    TransactionMode,
};

use crate::Output;

/// `server_version` as reported to clients: a real PostgreSQL version
/// first, so drivers enable the right features.
pub fn server_version() -> String {
    format!("16.0 (CataSQL {})", catasql_core::VERSION)
}

fn defaults() -> BTreeMap<String, String> {
    [
        ("application_name", ""),
        ("client_encoding", "UTF8"),
        ("datestyle", "ISO, MDY"),
        ("default_transaction_isolation", "repeatable read"),
        ("extra_float_digits", "1"),
        ("integer_datetimes", "on"),
        ("intervalstyle", "postgres"),
        ("is_superuser", "on"),
        ("max_identifier_length", "63"),
        ("search_path", "\"$user\", public"),
        ("server_encoding", "UTF8"),
        ("standard_conforming_strings", "on"),
        ("timezone", "UTC"),
        ("transaction_isolation", "repeatable read"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect::<BTreeMap<_, _>>()
}

/// Parameters that cannot be changed.
const READ_ONLY: [&str; 5] = [
    "server_version",
    "server_encoding",
    "integer_datetimes",
    "max_identifier_length",
    "is_superuser",
];

#[derive(Debug)]
pub(crate) struct Settings {
    values: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { values: defaults() }
    }
}

fn name_of(parts: &[Ident]) -> String {
    parts
        .iter()
        .map(|i| i.value.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(".")
}

fn object_name(name: &ObjectName) -> String {
    name.to_string().to_ascii_lowercase()
}

fn setting_text(values: &[Expr]) -> Result<String> {
    let parts: Vec<String> = values
        .iter()
        .map(|e| match e {
            Expr::Value(v) => match &v.value {
                ast::Value::SingleQuotedString(s) => Ok(s.clone()),
                ast::Value::Number(n, _) => Ok(n.clone()),
                ast::Value::Boolean(b) => Ok(if *b { "on" } else { "off" }.to_owned()),
                other => Ok(other.to_string()),
            },
            Expr::Identifier(i) => Ok(i.value.clone()),
            Expr::UnaryOp { .. } => Ok(e.to_string()),
            other => Err(Error::new(
                SqlState::SYNTAX_ERROR,
                format!("invalid value {other} for SET"),
            )),
        })
        .collect::<Result<_>>()?;
    Ok(parts.join(", "))
}

/// Isolation levels CataSQL can honour today. Snapshot isolation satisfies
/// READ COMMITTED and REPEATABLE READ; SERIALIZABLE needs read-set
/// validation (v0.1 step 6), so it is refused rather than silently weakened.
pub(crate) fn check_modes(modes: &[TransactionMode]) -> Result<()> {
    for mode in modes {
        match mode {
            TransactionMode::IsolationLevel(
                TransactionIsolationLevel::ReadUncommitted
                | TransactionIsolationLevel::ReadCommitted
                | TransactionIsolationLevel::RepeatableRead,
            )
            | TransactionMode::AccessMode(TransactionAccessMode::ReadWrite) => {}
            other => {
                return Err(Error::new(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    format!(
                        "{other} is not supported yet (snapshot isolation only until v0.1 step 6)"
                    ),
                ));
            }
        }
    }
    Ok(())
}

impl Settings {
    pub(crate) fn set(&mut self, name: &str, value: String) -> Result<Output> {
        if READ_ONLY.contains(&name) {
            return Err(Error::new(
                SqlState::new(b"55P02"),
                format!("parameter \"{name}\" cannot be changed"),
            ));
        }
        if name == "client_encoding"
            && !matches!(
                value.to_ascii_uppercase().as_str(),
                "UTF8" | "UTF-8" | "UNICODE"
            )
        {
            return Err(Error::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                format!("client_encoding {value} is not supported; use UTF8"),
            ));
        }
        self.values.insert(name.to_owned(), value);
        Ok(Output::command("SET"))
    }

    pub(crate) fn reset(&mut self, name: Option<&str>) -> Output {
        match name {
            None => self.values = defaults(),
            Some(n) => match defaults().remove(n) {
                Some(v) => {
                    self.values.insert(n.to_owned(), v);
                }
                None => {
                    self.values.remove(n);
                }
            },
        }
        Output::command("RESET")
    }

    pub(crate) fn show(&self, name: &str) -> Result<Output> {
        let text = |columns: Vec<(&str, DataType)>, rows: Vec<Vec<String>>| Output::Rows {
            columns: columns
                .into_iter()
                .map(|(n, t)| (n.to_owned(), t))
                .collect(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(Value::Text).collect())
                .collect(),
        };
        if name == "all" {
            let mut rows: Vec<Vec<String>> = self
                .values
                .iter()
                .map(|(k, v)| vec![k.clone(), v.clone(), String::new()])
                .collect();
            rows.push(vec![
                "server_version".into(),
                server_version(),
                String::new(),
            ]);
            rows.sort();
            return Ok(text(
                vec![
                    ("name", DataType::Text),
                    ("setting", DataType::Text),
                    ("description", DataType::Text),
                ],
                rows,
            ));
        }
        let value = if name == "server_version" {
            server_version()
        } else {
            self.values.get(name).cloned().ok_or_else(|| {
                Error::new(
                    SqlState::UNDEFINED_OBJECT,
                    format!("unrecognized configuration parameter \"{name}\""),
                )
            })?
        };
        Ok(text(vec![(name, DataType::Text)], vec![vec![value]]))
    }

    /// Statements handled here, or `None` if `stmt` is not a settings statement.
    pub(crate) fn execute(&mut self, stmt: &ast::Statement) -> Option<Result<Output>> {
        use ast::{Reset, Set, Statement};
        Some(match stmt {
            Statement::Set(Set::SingleAssignment {
                variable, values, ..
            }) => setting_text(values).and_then(|v| self.set(&object_name(variable), v)),
            Statement::Set(Set::SetTimeZone { value, .. }) => {
                setting_text(std::slice::from_ref(value)).and_then(|v| self.set("timezone", v))
            }
            Statement::Set(Set::SetNames { charset_name, .. }) => {
                self.set("client_encoding", charset_name.value.clone())
            }
            Statement::Set(Set::SetTransaction { modes, .. }) => {
                check_modes(modes).map(|()| Output::command("SET"))
            }
            Statement::ShowVariable { variable } => self.show(&name_of(variable)),
            Statement::Reset(r) => Ok(match &r.reset {
                Reset::ALL => self.reset(None),
                Reset::ConfigurationParameter(name) => self.reset(Some(&object_name(name))),
                _ => self.reset(None),
            }),
            Statement::Discard { .. } => {
                self.values = defaults();
                Ok(Output::command("DISCARD ALL"))
            }
            _ => return None,
        })
    }

    /// Result columns for Describe, without executing.
    pub(crate) fn describe(stmt: &ast::Statement) -> Option<Option<Vec<(String, DataType)>>> {
        use ast::Statement;
        match stmt {
            Statement::ShowVariable { variable } => {
                let name = name_of(variable);
                Some(Some(if name == "all" {
                    ["name", "setting", "description"]
                        .iter()
                        .map(|n| ((*n).to_owned(), DataType::Text))
                        .collect()
                } else {
                    vec![(name, DataType::Text)]
                }))
            }
            Statement::Set(_) | Statement::Reset(_) | Statement::Discard { .. } => Some(None),
            _ => None,
        }
    }
}
