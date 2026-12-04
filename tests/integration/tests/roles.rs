//! Roles and privileges over the PostgreSQL protocol (v0.1 step 8), with a
//! stock driver (tokio-postgres): who can log in, what each role can do,
//! and that changes apply to open connections at their next statement.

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
    _stop: oneshot::Sender<()>,
}

/// A server whose only role is the superuser `admin` (password `admin-pw`,
/// or none in trust mode), as `catasqld` bootstraps it.
async fn start(auth: AuthMode) -> Server {
    let (env, _) = Env::sim(1, 1_733_300_000_000_000);
    let db = Database::open(Arc::new(MemoryEngine::new()), env).unwrap();
    let mut txn = db.begin();
    let password = match auth {
        AuthMode::Scram => Some(ScramVerifier::new("admin-pw").unwrap()),
        AuthMode::Trust => None,
    };
    let admin = Role {
        superuser: true,
        can_login: true,
        create_role: true,
        password,
        ..Role::new("admin")
    };
    catasql_security::create_role(&mut txn, &admin).unwrap();
    txn.commit().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = oneshot::channel();
    let config = ServerConfig {
        database: "catasql".into(),
        auth,
    };
    tokio::spawn(catasql_protocol::serve(listener, db, config, async {
        let _ = stopped.await;
    }));
    Server { port, _stop: stop }
}

async fn connect(port: u16, user: &str, password: &str) -> Result<Client, tokio_postgres::Error> {
    let conn_str =
        format!("host=127.0.0.1 port={port} user={user} password='{password}' dbname=catasql");
    let (client, conn) = tokio_postgres::connect(&conn_str, NoTls).await?;
    tokio::spawn(conn);
    Ok(client)
}

fn first(messages: &[SimpleQueryMessage]) -> Vec<Option<String>> {
    messages
        .iter()
        .find_map(|m| match m {
            SimpleQueryMessage::Row(r) => {
                Some((0..r.len()).map(|i| r.get(i).map(str::to_owned)).collect())
            }
            _ => None,
        })
        .expect("a row")
}

/// SQLSTATE and message of a failed call.
fn error<T: std::fmt::Debug>(r: Result<T, tokio_postgres::Error>) -> (String, String) {
    let e = r.expect_err("should fail");
    match e.as_db_error() {
        Some(db) => (db.code().code().to_owned(), db.message().to_owned()),
        None => (format!("no SQLSTATE: {e}"), String::new()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn roles_and_grants_over_the_wire() {
    let server = start(AuthMode::Scram).await;
    let admin = connect(server.port, "admin", "admin-pw").await.unwrap();
    admin
        .batch_execute(
            "CREATE USER alice PASSWORD 'pw1';
             CREATE ROLE readers;
             CREATE TABLE books (id INT PRIMARY KEY, title TEXT);
             INSERT INTO books VALUES (1, 'Dune');
             GRANT SELECT ON books TO readers;
             GRANT readers TO alice",
        )
        .await
        .unwrap();

    // alice reads through her membership in readers, and nothing more.
    let alice = connect(server.port, "alice", "pw1").await.unwrap();
    let row = first(&alice.simple_query("SHOW is_superuser").await.unwrap());
    assert_eq!(row, [Some("off".into())]);
    let row = first(&admin.simple_query("SHOW is_superuser").await.unwrap());
    assert_eq!(row, [Some("on".into())]);
    let row = first(
        &alice
            .simple_query("SELECT title, current_user, session_user FROM books")
            .await
            .unwrap(),
    );
    assert_eq!(
        row,
        [
            Some("Dune".into()),
            Some("alice".into()),
            Some("alice".into())
        ]
    );
    assert_eq!(
        error(
            alice
                .simple_query("INSERT INTO books VALUES (2, 'Emma')")
                .await
        ),
        ("42501".into(), "permission denied for table books".into())
    );
    assert_eq!(
        error(
            alice
                .simple_query("CREATE TABLE mine (id INT PRIMARY KEY)")
                .await
        ),
        ("42501".into(), "permission denied for schema public".into())
    );
    assert_eq!(
        error(alice.simple_query("DROP TABLE books").await),
        ("42501".into(), "must be owner of table books".into())
    );
    // Only a superuser that logged in may switch session authorization.
    assert_eq!(
        error(alice.simple_query("SET SESSION AUTHORIZATION admin").await),
        (
            "42501".into(),
            "permission denied to set session authorization".into()
        )
    );
    // Parameters work as usual for an unprivileged role.
    let stmt = alice
        .prepare("SELECT title FROM books WHERE id = $1")
        .await
        .unwrap();
    let rows = alice.query(&stmt, &[&1i32]).await.unwrap();
    assert_eq!(rows[0].get::<_, String>(0), "Dune");

    // Revoking applies to alice's open connection at its next statement.
    admin
        .batch_execute("REVOKE readers FROM alice")
        .await
        .unwrap();
    assert_eq!(error(alice.query(&stmt, &[&1i32]).await).0, "42501");

    // A superuser who logged in may become alice, and back.
    admin
        .batch_execute("SET SESSION AUTHORIZATION alice")
        .await
        .unwrap();
    assert_eq!(
        error(admin.simple_query("SELECT * FROM books").await).0,
        "42501"
    );
    admin
        .batch_execute("RESET SESSION AUTHORIZATION")
        .await
        .unwrap();
    let row = first(
        &admin
            .simple_query("SELECT count(*), current_user FROM books")
            .await
            .unwrap(),
    );
    assert_eq!(row, [Some("1".into()), Some("admin".into())]);

    // Every role may change its own password.
    alice
        .batch_execute("ALTER ROLE alice PASSWORD 'pw2'")
        .await
        .unwrap();
    assert_eq!(error(connect(server.port, "alice", "pw1").await).0, "28P01");
    connect(server.port, "alice", "pw2").await.unwrap();

    // A verifier in PostgreSQL's text form (what psql's \password sends) is
    // stored as is, so the password never reaches the server.
    let verifier = ScramVerifier::new("pw3").unwrap().to_text();
    admin
        .batch_execute(&format!("ALTER ROLE alice PASSWORD '{verifier}'"))
        .await
        .unwrap();
    connect(server.port, "alice", "pw3").await.unwrap();

    // NOLOGIN: the same answer as a wrong password, so roles are not revealed.
    admin
        .batch_execute("ALTER ROLE alice NOLOGIN")
        .await
        .unwrap();
    assert_eq!(error(connect(server.port, "alice", "pw3").await).0, "28P01");
    assert_eq!(error(connect(server.port, "nobody", "x").await).0, "28P01");

    // alice's old connection is still open; dropping her leaves it with no
    // privileges beyond PUBLIC's.
    admin
        .batch_execute("GRANT SELECT ON books TO PUBLIC; DROP ROLE alice")
        .await
        .unwrap();
    let row = first(
        &alice
            .simple_query("SELECT count(*) FROM books")
            .await
            .unwrap(),
    );
    assert_eq!(row, [Some("1".into())]);
    assert_eq!(
        error(alice.simple_query("DELETE FROM books").await).0,
        "42501"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trust_mode_still_requires_a_login_role() {
    let server = start(AuthMode::Trust).await;
    let admin = connect(server.port, "admin", "").await.unwrap();
    admin
        .batch_execute("CREATE ROLE app_group; CREATE USER app")
        .await
        .unwrap();
    assert_eq!(
        error(connect(server.port, "ghost", "").await),
        ("28000".into(), "role \"ghost\" does not exist".into())
    );
    assert_eq!(
        error(connect(server.port, "app_group", "").await),
        (
            "28000".into(),
            "role \"app_group\" is not permitted to log in".into()
        )
    );
    let app = connect(server.port, "app", "").await.unwrap();
    assert_eq!(error(app.simple_query("CREATE ROLE x").await).0, "42501");
}
