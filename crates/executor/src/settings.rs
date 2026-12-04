//! Session settings: `SET`, `SHOW`, `RESET`, `DISCARD ALL`, and transaction
//! modes (`BEGIN ISOLATION LEVEL …`, `SET TRANSACTION …`).

use std::collections::BTreeMap;

use catasql_catalog::{DataType, Value};
use catasql_core::{Error, Result, SqlState};
use catasql_parser::ast::{
    self, Expr, Ident, ObjectName, TransactionAccessMode, TransactionIsolationLevel,
    TransactionMode,
};
use catasql_transaction::Isolation;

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
        ("default_transaction_read_only", "off"),
        ("extra_float_digits", "1"),
        ("integer_datetimes", "on"),
        ("intervalstyle", "postgres"),
        ("max_identifier_length", "63"),
        ("password_encryption", "scram-sha-256"),
        ("search_path", "\"$user\", public"),
        ("server_encoding", "UTF8"),
        ("standard_conforming_strings", "on"),
        ("timezone", "UTC"),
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

/// A PostgreSQL isolation level, as requested by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::ReadUncommitted => "read uncommitted",
            Level::ReadCommitted => "read committed",
            Level::RepeatableRead => "repeatable read",
            Level::Serializable => "serializable",
        }
    }

    fn parse(text: &str) -> Result<Self> {
        let words = text
            .split(|c: char| c.is_whitespace() || c == '_')
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        [
            Level::ReadUncommitted,
            Level::ReadCommitted,
            Level::RepeatableRead,
            Level::Serializable,
        ]
        .into_iter()
        .find(|l| l.name() == words)
        .ok_or_else(|| {
            Error::new(
                SqlState::new(b"22023"),
                format!("invalid value for parameter \"transaction_isolation\": \"{text}\""),
            )
        })
    }

    fn from_ast(level: &TransactionIsolationLevel) -> Result<Self> {
        Ok(match level {
            TransactionIsolationLevel::ReadUncommitted => Level::ReadUncommitted,
            TransactionIsolationLevel::ReadCommitted => Level::ReadCommitted,
            TransactionIsolationLevel::RepeatableRead => Level::RepeatableRead,
            TransactionIsolationLevel::Serializable => Level::Serializable,
            other => {
                return Err(Error::new(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    format!("isolation level {other} is not supported"),
                ));
            }
        })
    }

    /// What the transaction layer enforces. Snapshot isolation is at least
    /// as strong as READ UNCOMMITTED, READ COMMITTED and REPEATABLE READ.
    pub(crate) fn isolation(self) -> Isolation {
        match self {
            Level::Serializable => Isolation::Serializable,
            _ => Isolation::Snapshot,
        }
    }
}

fn parse_bool(name: &str, text: &str) -> Result<bool> {
    match text.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" | "t" | "y" => Ok(true),
        "off" | "false" | "no" | "0" | "f" | "n" => Ok(false),
        _ => Err(Error::new(
            SqlState::new(b"22023"),
            format!("parameter \"{name}\" requires a Boolean value"),
        )),
    }
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// Isolation level and access mode of one transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TxnModes {
    pub(crate) level: Level,
    pub(crate) read_only: bool,
}

/// Modes of the open transaction block, and whether it has run a query yet
/// (the isolation level can only change before the first one).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ActiveModes {
    pub(crate) modes: TxnModes,
    pub(crate) queried: bool,
}

/// Applies `BEGIN`/`SET TRANSACTION` modes on top of `base`.
pub(crate) fn apply_modes(base: TxnModes, modes: &[TransactionMode]) -> Result<TxnModes> {
    let mut out = base;
    for mode in modes {
        match mode {
            TransactionMode::IsolationLevel(l) => out.level = Level::from_ast(l)?,
            TransactionMode::AccessMode(TransactionAccessMode::ReadOnly) => out.read_only = true,
            TransactionMode::AccessMode(TransactionAccessMode::ReadWrite) => out.read_only = false,
        }
    }
    Ok(out)
}

fn must_precede_queries() -> Error {
    Error::new(
        SqlState::new(b"25001"),
        "SET TRANSACTION ISOLATION LEVEL must be called before any query",
    )
}

/// Changes the open transaction's modes (`SET TRANSACTION`, or `SET
/// transaction_isolation`/`transaction_read_only`). Outside a transaction
/// block PostgreSQL only warns, so this does nothing.
fn set_active(
    active: Option<&mut ActiveModes>,
    new: impl FnOnce(TxnModes) -> Result<TxnModes>,
) -> Result<()> {
    let Some(active) = active else {
        return Ok(());
    };
    let modes = new(active.modes)?;
    if active.queried && modes.level != active.modes.level {
        return Err(must_precede_queries());
    }
    if active.queried && active.modes.read_only && !modes.read_only {
        return Err(Error::new(
            SqlState::new(b"25006"),
            "transaction read-write mode must be set before any query",
        ));
    }
    active.modes = modes;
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
        let value = match name {
            "default_transaction_isolation" => Level::parse(&value)?.name().to_owned(),
            "default_transaction_read_only" => on_off(parse_bool(name, &value)?).to_owned(),
            _ => value,
        };
        self.values.insert(name.to_owned(), value);
        Ok(Output::command("SET"))
    }

    /// Modes for a transaction started now, before `BEGIN … <modes>`.
    pub(crate) fn default_modes(&self) -> TxnModes {
        let get = |name| self.values.get(name).map(String::as_str).unwrap_or("");
        TxnModes {
            level: Level::parse(get("default_transaction_isolation"))
                .unwrap_or(Level::RepeatableRead),
            read_only: parse_bool("", get("default_transaction_read_only")).unwrap_or(false),
        }
    }

    /// `transaction_isolation` and `transaction_read_only`: the open
    /// transaction's modes, or the defaults outside a transaction block.
    fn transaction_values(&self, active: Option<&ActiveModes>) -> [(String, String); 2] {
        let modes = active.map_or_else(|| self.default_modes(), |a| a.modes);
        [
            ("transaction_isolation".into(), modes.level.name().into()),
            (
                "transaction_read_only".into(),
                on_off(modes.read_only).into(),
            ),
        ]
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

    pub(crate) fn show(&self, name: &str, active: Option<&ActiveModes>) -> Result<Output> {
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
            for (k, v) in self.transaction_values(active) {
                rows.push(vec![k, v, String::new()]);
            }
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
        let dynamic = self
            .transaction_values(active)
            .into_iter()
            .find(|(k, _)| k == name);
        let value = if name == "server_version" {
            server_version()
        } else if let Some((_, v)) = dynamic {
            v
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

    /// Statements handled here, or `None` if `stmt` is not a settings
    /// statement. `active` is the open transaction block, if any.
    pub(crate) fn execute(
        &mut self,
        stmt: &ast::Statement,
        active: Option<&mut ActiveModes>,
    ) -> Option<Result<Output>> {
        use ast::{Reset, Set, Statement};
        let set = Output::command("SET");
        Some(match stmt {
            Statement::Set(Set::SingleAssignment {
                variable, values, ..
            }) => setting_text(values).and_then(|v| match object_name(variable).as_str() {
                "transaction_isolation" => {
                    let level = Level::parse(&v)?;
                    set_active(active, |m| Ok(TxnModes { level, ..m })).map(|()| set)
                }
                "transaction_read_only" => {
                    let read_only = parse_bool("transaction_read_only", &v)?;
                    set_active(active, |m| Ok(TxnModes { read_only, ..m })).map(|()| set)
                }
                name => self.set(name, v),
            }),
            Statement::Set(Set::SetTimeZone { value, .. }) => {
                setting_text(std::slice::from_ref(value)).and_then(|v| self.set("timezone", v))
            }
            Statement::Set(Set::SetNames { charset_name, .. }) => {
                self.set("client_encoding", charset_name.value.clone())
            }
            Statement::Set(Set::SetTransaction {
                modes,
                snapshot: None,
                session: true,
            }) => apply_modes(self.default_modes(), modes).map(|m| {
                self.values.insert(
                    "default_transaction_isolation".into(),
                    m.level.name().into(),
                );
                self.values.insert(
                    "default_transaction_read_only".into(),
                    on_off(m.read_only).into(),
                );
                set
            }),
            Statement::Set(Set::SetTransaction {
                modes,
                snapshot: None,
                session: false,
            }) => set_active(active, |m| apply_modes(m, modes)).map(|()| set),
            Statement::Set(Set::SetTransaction { .. }) => Err(Error::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                "SET TRANSACTION SNAPSHOT is not supported",
            )),
            Statement::ShowVariable { variable } => {
                self.show(&name_of(variable), active.as_deref())
            }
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
