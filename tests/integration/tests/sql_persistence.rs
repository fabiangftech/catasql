//! Tables and rows written through SQL survive closing and reopening fjall.

use std::sync::Arc;

use catasql_core::Env;
use catasql_executor::catasql_catalog::Value;
use catasql_executor::{Database, Output};
use catasql_storage::FjallEngine;

#[test]
fn schema_and_rows_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = Database::open(
            Arc::new(FjallEngine::open(dir.path()).unwrap()),
            Env::real(),
        )
        .unwrap();
        let mut s = db.session();
        let out = s
            .execute(
                "CREATE TABLE users (id BIGINT PRIMARY KEY, email TEXT NOT NULL);
                 INSERT INTO users VALUES (1, 'a@example.com'), (2, 'b@example.com')",
            )
            .unwrap();
        let tags: Vec<String> = out.iter().map(Output::tag).collect();
        assert_eq!(tags, ["CREATE TABLE", "INSERT 0 2"]);
    }
    let db = Database::open(
        Arc::new(FjallEngine::open(dir.path()).unwrap()),
        Env::real(),
    )
    .unwrap();
    let mut s = db.session();
    let out = s.execute("SELECT email FROM users WHERE id = 2").unwrap();
    assert_eq!(
        out[0],
        Output::Rows {
            columns: vec![(
                "email".into(),
                catasql_executor::catasql_catalog::DataType::Text
            )],
            rows: vec![vec![Value::Text("b@example.com".into())]],
        }
    );
    // The table id counter was recovered too: a new table gets a fresh id.
    s.execute("CREATE TABLE orders (id BIGINT PRIMARY KEY); INSERT INTO orders VALUES (1)")
        .unwrap();
    assert_eq!(
        s.execute("SELECT * FROM users").unwrap()[0].tag(),
        "SELECT 2"
    );
    assert_eq!(
        s.execute("SELECT * FROM orders").unwrap()[0].tag(),
        "SELECT 1"
    );
}
