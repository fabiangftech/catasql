//! End-to-end over the PostgreSQL protocol with a stock driver
//! (tokio-postgres): SCRAM login, simple query, errors and transactions.
//! Extended query (`$1` parameters) is covered in step 4b.

use std::sync::Arc;

use catasql_core::Env;
use catasql_executor::Database;
use catasql_protocol::{AuthMode, ServerConfig};
use catasql_security::{Role, ScramVerifier};
use catasql_storage::MemoryEngine;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

struct Server {
    port: u16,
    stop: Option<oneshot::Sender<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

async fn start() -> Server {
    let (env, _) = Env::sim(1, 1_733_300_000_000_000);
    let db = Database::open(Arc::new(MemoryEngine::new()), env).unwrap();
    let mut txn = db.begin();
    catasql_security::create_role(
        &mut txn,
        &Role {
            name: "alice".into(),
            superuser: true,
            can_login: true,
            password: Some(ScramVerifier::new("s3cret").unwrap()),
        },
    )
    .unwrap();
    txn.commit().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = oneshot::channel();
    let config = ServerConfig {
        database: "catasql".into(),
        auth: AuthMode::Scram,
    };
    tokio::spawn(catasql_protocol::serve(listener, db, config, async {
        let _ = stopped.await;
    }));
    Server {
        port,
        stop: Some(stop),
    }
}

async fn connect(
    port: u16,
    user: &str,
    password: &str,
    db: &str,
) -> Result<Client, tokio_postgres::Error> {
    let conn_str =
        format!("host=127.0.0.1 port={port} user={user} password={password} dbname={db}");
    let (client, conn) = tokio_postgres::connect(&conn_str, NoTls).await?;
    tokio::spawn(conn);
    Ok(client)
}

fn rows(messages: &[SimpleQueryMessage]) -> Vec<Vec<Option<String>>> {
    messages
        .iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(r) => {
                Some((0..r.len()).map(|i| r.get(i).map(str::to_owned)).collect())
            }
            _ => None,
        })
        .collect()
}

fn sqlstate(e: &tokio_postgres::Error) -> String {
    e.code()
        .map(|c| c.code().to_owned())
        .unwrap_or_else(|| format!("no SQLSTATE: {e}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn scram_login_and_simple_queries() {
    let server = start().await;
    let client = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();

    client
        .batch_execute(
            "CREATE TABLE items (id BIGINT PRIMARY KEY, name TEXT NOT NULL, price DOUBLE PRECISION, ok BOOLEAN);
             INSERT INTO items VALUES (1, 'apple', 1.5, true), (2, 'pear', 'Infinity', NULL)",
        )
        .await
        .unwrap();
    let got = rows(&client.simple_query("SELECT * FROM items").await.unwrap());
    assert_eq!(
        got,
        vec![
            vec![
                Some("1".into()),
                Some("apple".into()),
                Some("1.5".into()),
                Some("t".into())
            ],
            vec![
                Some("2".into()),
                Some("pear".into()),
                Some("Infinity".into()),
                None
            ],
        ]
    );

    let err = client
        .simple_query("INSERT INTO items VALUES (1, 'dup', 0, false)")
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err), "23505");

    // Statements before an error in the same query string still complete.
    let err = client
        .simple_query("INSERT INTO items VALUES (3, 'fig', NULL, NULL); SELECT * FROM missing")
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err), "42P01");
    assert_eq!(
        rows(
            &client
                .simple_query("SELECT id FROM items WHERE id = 3")
                .await
                .unwrap()
        )
        .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn authentication_failures() {
    let server = start().await;
    let err = connect(server.port, "alice", "wrong", "catasql")
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err), "28P01");
    let err = connect(server.port, "nobody", "s3cret", "catasql")
        .await
        .unwrap_err();
    assert_eq!(
        sqlstate(&err),
        "28P01",
        "unknown users look like wrong passwords"
    );
    let err = connect(server.port, "alice", "s3cret", "other")
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err), "3D000");
}

#[tokio::test(flavor = "multi_thread")]
async fn transactions_and_conflicts_between_connections() {
    let server = start().await;
    let a = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    let b = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    a.batch_execute("CREATE TABLE t (id INT PRIMARY KEY, v TEXT)")
        .await
        .unwrap();

    // Failed transaction: 25P02 until ROLLBACK.
    a.batch_execute("BEGIN; INSERT INTO t VALUES (1, 'x')")
        .await
        .unwrap();
    assert_eq!(
        sqlstate(
            &a.batch_execute("INSERT INTO t VALUES (1, 'y')")
                .await
                .unwrap_err()
        ),
        "23505"
    );
    assert_eq!(
        sqlstate(&a.batch_execute("SELECT * FROM t").await.unwrap_err()),
        "25P02"
    );
    a.batch_execute("ROLLBACK").await.unwrap();

    // Write-write conflict: the second COMMIT fails with 40001, and the
    // connection is usable right away (the transaction is over).
    a.batch_execute("BEGIN; INSERT INTO t VALUES (5, 'a')")
        .await
        .unwrap();
    b.batch_execute("BEGIN; INSERT INTO t VALUES (5, 'b')")
        .await
        .unwrap();
    a.batch_execute("COMMIT").await.unwrap();
    assert_eq!(
        sqlstate(&b.batch_execute("COMMIT").await.unwrap_err()),
        "40001"
    );
    b.batch_execute("INSERT INTO t VALUES (6, 'after')")
        .await
        .unwrap();
    let got = rows(&b.simple_query("SELECT id, v FROM t").await.unwrap());
    assert_eq!(
        got,
        vec![
            vec![Some("5".into()), Some("a".into())],
            vec![Some("6".into()), Some("after".into())]
        ]
    );
}
