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

// ------------------------------------------------------------ extended query

#[tokio::test(flavor = "multi_thread")]
async fn prepared_statements_with_parameters() {
    let server = start().await;
    let client = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    client
        .batch_execute(
            "CREATE TABLE items (id BIGINT PRIMARY KEY, name TEXT NOT NULL, qty INT, price DOUBLE PRECISION, ok BOOLEAN)",
        )
        .await
        .unwrap();

    // Parameter types are inferred from the target columns (Describe).
    let insert = client
        .prepare("INSERT INTO items VALUES ($1, $2, $3, $4, $5)")
        .await
        .unwrap();
    let types: Vec<String> = insert
        .params()
        .iter()
        .map(|t| t.name().to_owned())
        .collect();
    assert_eq!(types, ["int8", "text", "int4", "float8", "bool"]);
    assert_eq!(
        client
            .execute(&insert, &[&1i64, &"apple", &10i32, &1.5f64, &true])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        client
            .execute(
                &insert,
                &[&2i64, &"pear", &None::<i32>, &f64::INFINITY, &None::<bool>]
            )
            .await
            .unwrap(),
        1
    );

    // Point lookup with a parameter; binary result columns decode to Rust types.
    let row = client
        .query_one(
            "SELECT id, name, qty, price, ok FROM items WHERE id = $1",
            &[&2i64],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i64>(0), 2);
    assert_eq!(row.get::<_, &str>(1), "pear");
    assert_eq!(row.get::<_, Option<i32>>(2), None);
    assert_eq!(row.get::<_, f64>(3), f64::INFINITY);
    assert_eq!(row.get::<_, Option<bool>>(4), None);

    let rows = client
        .query("SELECT id FROM items WHERE name = $1", &[&"apple"])
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|r| r.get::<_, i64>(0)).collect::<Vec<_>>(),
        [1]
    );

    // Errors keep their SQLSTATE in the extended protocol too.
    let err = client
        .execute(&insert, &[&1i64, &"dup", &0i32, &0f64, &false])
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err), "23505");
    let err = client
        .execute(&insert, &[&9i64, &None::<&str>, &0i32, &0f64, &false])
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&err), "23502");

    // A transaction driven by the client library.
    let mut client = client;
    let tx = client.transaction().await.unwrap();
    tx.execute(
        "INSERT INTO items (id, name) VALUES ($1, $2)",
        &[&3i64, &"fig"],
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert!(
        client
            .query_opt("SELECT id FROM items WHERE id = $1", &[&3i64])
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn driver_startup_queries() {
    let server = start().await;
    let client = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();

    let row = client.query_one("SELECT 1", &[]).await.unwrap();
    assert_eq!(row.get::<_, i32>(0), 1);
    assert_eq!(row.columns()[0].name(), "?column?");

    let row = client
        .query_one(
            "SELECT current_user, current_database(), version(), $1::int8 AS n",
            &[&42i64],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, &str>(0), "alice");
    assert_eq!(row.get::<_, &str>(1), "catasql");
    assert!(
        row.get::<_, &str>(2)
            .starts_with("PostgreSQL 16.0 (CataSQL ")
    );
    assert_eq!(row.get::<_, i64>(3), 42);
    assert_eq!(row.columns()[3].name(), "n");

    // SET / SHOW / RESET.
    client
        .batch_execute("SET application_name = 'wire-test'")
        .await
        .unwrap();
    let row = client
        .query_one("SHOW application_name", &[])
        .await
        .unwrap();
    assert_eq!(row.get::<_, &str>(0), "wire-test");
    client
        .batch_execute("RESET application_name")
        .await
        .unwrap();
    let row = client.query_one("SHOW server_version", &[]).await.unwrap();
    assert!(row.get::<_, &str>(0).starts_with("16.0"));

    // An untyped parameter with no context cannot be inferred.
    assert_eq!(
        sqlstate(&client.prepare("SELECT $1").await.unwrap_err()),
        "42P18"
    );
    client
        .batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ; COMMIT")
        .await
        .unwrap();
}

// ------------------------------------------------------------ catasql-client

#[tokio::test(flavor = "multi_thread")]
async fn rust_client_with_catasql_urls() {
    use catasql_client::{Client, Error, SqlState};
    use std::sync::atomic::{AtomicU32, Ordering};

    let server = start().await;
    let url = format!("catasql://alice:s3cret@127.0.0.1:{}/catasql", server.port);
    let mut client = Client::connect(&url).await.unwrap();
    assert_eq!(client.catasql_version(), Some(catasql_core::VERSION));

    client
        .batch_execute("CREATE TABLE k (id BIGINT PRIMARY KEY, who TEXT)")
        .await
        .unwrap();
    client
        .execute("INSERT INTO k VALUES ($1, $2)", &[&1i64, &"a"])
        .await
        .unwrap();

    // Typed SQLSTATEs.
    let err = Error::from(
        client
            .execute("INSERT INTO k VALUES ($1, $2)", &[&1i64, &"dup"])
            .await
            .unwrap_err(),
    );
    assert_eq!(err.sqlstate(), Some(SqlState::UNIQUE_VIOLATION));
    assert!(!err.is_retryable());

    let bad = Client::connect(&format!(
        "catasql://alice:nope@127.0.0.1:{}/catasql",
        server.port
    ))
    .await
    .unwrap_err();
    assert_eq!(
        bad.sqlstate().map(|s| s.as_str().to_owned()).as_deref(),
        Some("28P01")
    );

    // A write-write conflict (40001) is retried transparently: on the first
    // attempt another session commits id 10 under our feet; the retry sees it
    // and takes id 11 instead.
    let other = Client::connect(&url).await.unwrap();
    let runs = AtomicU32::new(0);
    let taken = client
        .transaction_with_retry(3, async |tx| {
            let attempt = runs.fetch_add(1, Ordering::SeqCst) + 1;
            let free = tx
                .query_opt("SELECT id FROM k WHERE id = $1", &[&10i64])
                .await?
                .is_none();
            let id: i64 = if free { 10 } else { 11 };
            tx.execute("INSERT INTO k VALUES ($1, $2)", &[&id, &"retry"])
                .await?;
            if attempt == 1 {
                other
                    .execute("INSERT INTO k VALUES ($1, $2)", &[&10i64, &"other"])
                    .await?;
            }
            Ok(id)
        })
        .await
        .unwrap();
    assert_eq!((taken, runs.load(Ordering::SeqCst)), (11, 2));

    // With a single attempt the conflict is returned, marked retryable.
    let err = client
        .transaction_with_retry(1, async |tx| {
            tx.execute("INSERT INTO k VALUES ($1, $2)", &[&20i64, &"me"])
                .await?;
            other
                .execute("INSERT INTO k VALUES ($1, $2)", &[&20i64, &"other"])
                .await?;
            Ok(())
        })
        .await
        .unwrap_err();
    assert_eq!(err.sqlstate(), Some(SqlState::SERIALIZATION_FAILURE));
    assert!(err.is_retryable());
}

#[tokio::test(flavor = "multi_thread")]
async fn update_and_delete_over_the_wire() {
    let server = start().await;
    let client = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    client
        .batch_execute(
            "CREATE TABLE stock (sku TEXT PRIMARY KEY, qty INT NOT NULL CHECK (qty >= 0));
             CREATE INDEX stock_qty ON stock (qty);
             INSERT INTO stock VALUES ('a', 5), ('b', 0), ('c', 7)",
        )
        .await
        .unwrap();

    // `qty - $1` gives $1 the type of qty (int4); the tag carries the count.
    let take = client
        .prepare("UPDATE stock SET qty = qty - $1 WHERE sku = $2")
        .await
        .unwrap();
    assert_eq!(take.params()[0].name(), "int4");
    assert_eq!(client.execute(&take, &[&2i32, &"a"]).await.unwrap(), 1);
    assert_eq!(client.execute(&take, &[&2i32, &"zz"]).await.unwrap(), 0);
    let err = client.execute(&take, &[&10i32, &"c"]).await.unwrap_err();
    assert_eq!(sqlstate(&err), "23514");

    let row = client
        .query_one("SELECT sku FROM stock WHERE qty = $1", &[&3i32])
        .await
        .unwrap();
    assert_eq!(row.get::<_, &str>(0), "a");

    assert_eq!(
        client
            .execute("DELETE FROM stock WHERE qty < $1", &[&4i32])
            .await
            .unwrap(),
        2
    );
    let left: Vec<String> = client
        .query("SELECT sku FROM stock", &[])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(left, ["c"]);
}

/// Write skew over the wire: two on-call doctors, each leaves after checking
/// the other is still on call. SERIALIZABLE must let only one of them leave.
#[tokio::test(flavor = "multi_thread")]
async fn serializable_prevents_write_skew_over_the_wire() {
    use tokio_postgres::IsolationLevel;

    let server = start().await;
    let mut a = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    let mut b = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    a.batch_execute(
        "CREATE TABLE doctors (name TEXT PRIMARY KEY, on_call BOOLEAN NOT NULL);
         INSERT INTO doctors VALUES ('alice', true), ('bob', true)",
    )
    .await
    .unwrap();

    let ta = a
        .build_transaction()
        .isolation_level(IsolationLevel::Serializable)
        .start()
        .await
        .unwrap();
    let tb = b
        .build_transaction()
        .isolation_level(IsolationLevel::Serializable)
        .start()
        .await
        .unwrap();
    let count = |rows: Vec<tokio_postgres::Row>| rows.len();
    let others = "SELECT name FROM doctors WHERE on_call = true";
    assert_eq!(count(ta.query(others, &[]).await.unwrap()), 2);
    assert_eq!(count(tb.query(others, &[]).await.unwrap()), 2);
    ta.execute(
        "UPDATE doctors SET on_call = false WHERE name = 'alice'",
        &[],
    )
    .await
    .unwrap();
    tb.execute("UPDATE doctors SET on_call = false WHERE name = 'bob'", &[])
        .await
        .unwrap();
    ta.commit().await.unwrap();
    let err = tb.commit().await.unwrap_err();
    assert_eq!(sqlstate(&err), "40001");

    let left = a.query(others, &[]).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].get::<_, &str>(0), "bob");
}

#[tokio::test(flavor = "multi_thread")]
async fn joins_aggregates_and_explain_over_the_wire() {
    let server = start().await;
    let client = connect(server.port, "alice", "s3cret", "catasql")
        .await
        .unwrap();
    client
        .batch_execute(
            "CREATE TABLE authors (id INT PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE books (id INT PRIMARY KEY, author INT, pages INT);
             INSERT INTO authors VALUES (1, 'ursula'), (2, 'octavia'), (3, 'iain');
             INSERT INTO books VALUES (1, 1, 300), (2, 1, 250), (3, 2, 400), (4, NULL, 90)",
        )
        .await
        .unwrap();

    // Parameters inside a join, in HAVING and in LIMIT.
    let stmt = client
        .prepare(
            "SELECT a.name, count(b.id) AS n, avg(b.pages) AS avg_pages \
             FROM authors a LEFT JOIN books b ON b.author = a.id \
             WHERE a.id <> $1 GROUP BY a.name HAVING count(b.id) >= $2 \
             ORDER BY n DESC, a.name LIMIT $3",
        )
        .await
        .unwrap();
    let types: Vec<&str> = stmt.params().iter().map(|t| t.name()).collect();
    assert_eq!(types, ["int4", "int8", "int8"]);
    let cols: Vec<(&str, &str)> = stmt
        .columns()
        .iter()
        .map(|c| (c.name(), c.type_().name()))
        .collect();
    assert_eq!(
        cols,
        [("name", "text"), ("n", "int8"), ("avg_pages", "float8")]
    );

    let rows = client.query(&stmt, &[&3i32, &0i64, &10i64]).await.unwrap();
    let got: Vec<(String, i64, Option<f64>)> = rows
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    assert_eq!(
        got,
        [
            ("ursula".to_owned(), 2, Some(275.0)),
            ("octavia".to_owned(), 1, Some(400.0)),
        ]
    );
    let rows = client.query(&stmt, &[&0i32, &0i64, &1i64]).await.unwrap();
    assert_eq!(rows.len(), 1);

    // EXPLAIN returns one text column, also through the extended protocol.
    let plan: Vec<String> = client
        .query(
            "EXPLAIN SELECT name FROM authors a JOIN books b ON b.author = a.id WHERE b.pages > $1",
            &[&100i32],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(plan[0], "Hash Join");
    assert!(
        plan.iter().any(|l| l.contains("Filter: (b.pages > 100)")),
        "{plan:?}"
    );
}
