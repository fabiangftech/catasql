//! SQL logic tests (L3) and isolation tests (L5): runs every `tests/logic/*.slt`
//! and `tests/isolation/*.slt` file with
//! sqllogictest, once on the in-memory engine and once on fjall.
//!
//! Each file gets a fresh database. `connection <name>` records open extra
//! sessions on the same database, which is how isolation is tested.
//!
//! Errors are matched by SQLSTATE: `statement error (23505)`.
//! Values use PostgreSQL text format; NULL prints `NULL`, '' prints `(empty)`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use catasql_core::{Env, Error};
use catasql_executor::catasql_catalog::{DataType, Value};
use catasql_executor::{Database, Output, Session};
use catasql_storage::{FjallEngine, KvEngine, MemoryEngine};
use sqllogictest::{DBOutput, DefaultColumnType, Runner};

struct Conn<E: KvEngine>(Session<E>);

impl<E: KvEngine> sqllogictest::DB for Conn<E>
where
    Session<E>: Send,
{
    type Error = Error;
    type ColumnType = DefaultColumnType;

    fn run(&mut self, sql: &str) -> Result<DBOutput<DefaultColumnType>, Error> {
        let last = self.0.execute(sql)?.pop();
        Ok(match last {
            Some(Output::Rows { columns, rows }) => DBOutput::Rows {
                types: columns.iter().map(|(_, t)| column_type(*t)).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(format_value).collect())
                    .collect(),
            },
            Some(Output::Command { rows, .. }) => DBOutput::StatementComplete(rows),
            None => DBOutput::StatementComplete(0),
        })
    }

    fn engine_name(&self) -> &str {
        "catasql"
    }

    fn error_sql_state(err: &Error) -> Option<String> {
        Some(err.state.as_str().to_owned())
    }
}

fn column_type(t: DataType) -> DefaultColumnType {
    match t {
        DataType::Int2 | DataType::Int4 | DataType::Int8 => DefaultColumnType::Integer,
        DataType::Float8 => DefaultColumnType::FloatingPoint,
        _ => DefaultColumnType::Text,
    }
}

fn format_value(v: &Value) -> String {
    match v {
        Value::Text(s) if s.is_empty() => "(empty)".to_owned(),
        other => other.to_string(),
    }
}

/// Every `.slt` file in `tests/logic` (SQL behaviour) and `tests/isolation`
/// (Hermitage-style anomaly matrix).
fn slt_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in ["logic", "isolation"].map(|d| root.join(d)) {
        files.extend(
            std::fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
                .map(|entry| entry.unwrap().path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "slt"))
                // Skip hidden files, e.g. macOS AppleDouble `._x.slt` metadata.
                .filter(|p| {
                    !p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                }),
        );
    }
    files.sort();
    assert!(!files.is_empty(), "no .slt files under {}", root.display());
    files
}

fn run_file<E: KvEngine>(db: Arc<Database<E>>, file: &Path, backend: &str)
where
    Session<E>: Send,
{
    let mut runner = Runner::new(move || {
        let db = Arc::clone(&db);
        async move { Ok(Conn(db.session())) }
    });
    if let Err(e) = runner.run_file(file) {
        panic!("[{backend}] {}\n{}", file.display(), e.display(true));
    }
}

#[test]
fn slt_memory() {
    for file in slt_files() {
        let (env, _clock) = Env::sim(1, 1_733_300_000_000_000);
        let db = Database::open(Arc::new(MemoryEngine::new()), env).unwrap();
        run_file(db, &file, "memory");
    }
}

#[test]
fn slt_fjall() {
    for file in slt_files() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(
            Arc::new(FjallEngine::open(dir.path()).unwrap()),
            Env::real(),
        )
        .unwrap();
        run_file(db, &file, "fjall");
    }
}
