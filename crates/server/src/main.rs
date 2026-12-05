//! `catasqld`: the CataSQL server binary. It is the only crate that wires
//! every engine component together.
//!
//! Every flag also reads an environment variable, matching the Docker image
//! contract (`docs/en/deploy/README.md`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use catasql_core::Env;
use catasql_executor::Database;
use catasql_protocol::{AuthMode, ServerConfig};
use catasql_security::{Role, ScramVerifier};
use catasql_storage::{FjallEngine, FjallOptions};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
use clap::{Parser, ValueEnum};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Auth {
    Scram,
    Trust,
}

#[derive(Debug, Parser)]
#[command(name = "catasqld", version = catasql_core::VERSION, about = "CataSQL server")]
struct Args {
    /// Data directory (created if missing).
    #[arg(long, env = "CATASQL_DATA_DIR", default_value = "./catasql-data")]
    data_dir: PathBuf,
    /// Address to listen on.
    #[arg(long, env = "CATASQL_LISTEN", default_value = "127.0.0.1:5432")]
    listen: String,
    /// Bootstrap superuser, created on first start.
    #[arg(long, env = "CATASQL_USER", default_value = "catasql")]
    user: String,
    /// Name of the database clients connect to.
    #[arg(long = "db", env = "CATASQL_DB", default_value = "catasql")]
    database: String,
    /// Bootstrap superuser password (first start only).
    #[arg(long, env = "CATASQL_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// Read the bootstrap password from a file; wins over --password.
    #[arg(long, env = "CATASQL_PASSWORD_FILE")]
    password_file: Option<PathBuf>,
    /// Client authentication. `trust` is for local development only.
    #[arg(long, env = "CATASQL_AUTH", value_enum, default_value = "scram")]
    auth: Auth,
    /// Tuning: threads serving connections (default: one per CPU).
    #[arg(long, env = "CATASQL_IO_THREADS", hide = true)]
    io_threads: Option<usize>,
    /// Tuning: Tokio's `event_interval`, how many tasks a thread runs between
    /// checks for ready sockets (default 61).
    #[arg(long, env = "CATASQL_EVENT_INTERVAL", hide = true)]
    event_interval: Option<u32>,
    /// Storage block cache in MiB, like PostgreSQL's `shared_buffers`.
    #[arg(long, env = "CATASQL_CACHE_MB", default_value_t = 256)]
    cache_mb: u64,
    /// Tuning: storage flush and compaction threads (default: min(CPUs, 4)).
    #[arg(long, env = "CATASQL_STORAGE_THREADS", hide = true)]
    storage_threads: Option<usize>,
    /// Tuning: journal size in MiB that forces memtable flushes (default 512).
    #[arg(long, env = "CATASQL_JOURNAL_MB", hide = true, default_value_t = 512)]
    journal_mb: u64,
    /// Tuning: memtable size in MiB that triggers a flush (default 64; only
    /// applies to a new data directory).
    #[arg(long, env = "CATASQL_MEMTABLE_MB", hide = true, default_value_t = 64)]
    memtable_mb: u64,
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("catasqld: {msg}");
    std::process::exit(1);
}

fn bootstrap_password(args: &Args) -> Option<String> {
    if let Some(path) = &args.password_file {
        let raw = std::fs::read_to_string(path)
            .unwrap_or_else(|e| fail(format!("cannot read {}: {e}", path.display())));
        return Some(raw.trim_end_matches(['\n', '\r']).to_owned());
    }
    args.password.clone()
}

/// Creates the superuser on first start. Later starts ignore the password.
/// In trust mode it may have no password (it can only log in over trust).
fn bootstrap(db: &Database<FjallEngine>, args: &Args) {
    let mut txn = db.begin();
    let has_roles = catasql_security::has_roles(&txn).unwrap_or_else(|e| fail(e));
    let password = bootstrap_password(args);
    if has_roles {
        if password.is_some() {
            eprintln!("catasqld: roles already exist; the bootstrap password is ignored");
        }
        return;
    }
    let password = match (password, args.auth) {
        (Some(p), _) if !p.is_empty() => Some(p),
        (_, Auth::Trust) => None,
        _ => fail(
            "no role exists yet: set CATASQL_PASSWORD (or CATASQL_PASSWORD_FILE) for the first start, \
             or use --auth trust for local development",
        ),
    };
    let password = password.map(|p| ScramVerifier::new(&p).unwrap_or_else(|e| fail(e)));
    let role = Role {
        superuser: true,
        can_login: true,
        create_role: true,
        password,
        ..Role::new(args.user.clone())
    };
    catasql_security::create_role(&mut txn, &role).unwrap_or_else(|e| fail(e));
    txn.commit().unwrap_or_else(|e| fail(e));
    eprintln!("catasqld: created superuser \"{}\"", args.user);
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .unwrap_or_else(|e| fail(format!("cannot install SIGTERM handler: {e}")));
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn main() {
    let args = Args::parse();
    std::fs::create_dir_all(&args.data_dir)
        .unwrap_or_else(|e| fail(format!("cannot create {}: {e}", args.data_dir.display())));
    let options = FjallOptions {
        cache_bytes: args.cache_mb << 20,
        worker_threads: args.storage_threads,
        max_journal_bytes: args.journal_mb << 20,
        memtable_bytes: args.memtable_mb << 20,
    };
    let engine = FjallEngine::open_with(&args.data_dir, options).unwrap_or_else(|e| fail(e));
    let db = Database::open(Arc::new(engine), Env::real()).unwrap_or_else(|e| fail(e));
    bootstrap(&db, &args);

    let config = ServerConfig {
        database: args.database.clone(),
        auth: match args.auth {
            Auth::Scram => AuthMode::Scram,
            Auth::Trust => AuthMode::Trust,
        },
    };
    if matches!(config.auth, AuthMode::Trust) {
        eprintln!("catasqld: WARNING: --auth trust accepts any client without a password");
    }

    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all().thread_name("catasql-io");
    if let Some(n) = args.io_threads {
        builder.worker_threads(n.max(1));
    }
    if let Some(n) = args.event_interval {
        builder.event_interval(n.max(1));
    }
    let runtime = builder.build().unwrap_or_else(|e| fail(e));
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(&args.listen)
            .await
            .unwrap_or_else(|e| fail(format!("cannot listen on {}: {e}", args.listen)));
        eprintln!(
            "catasqld {} listening on {} (data: {}, database: {})",
            catasql_core::VERSION,
            args.listen,
            args.data_dir.display(),
            args.database
        );
        catasql_protocol::serve(listener, Arc::clone(&db), config, shutdown_signal())
            .await
            .unwrap_or_else(|e| fail(e));
        eprintln!("catasqld: shutting down");
    });
    // Give in-flight statements a moment to finish, then stop the commit
    // sequencer (dropping the last Database handle drains and joins it).
    runtime.shutdown_timeout(Duration::from_secs(10));
    drop(db);
    eprintln!("catasqld: stopped");
}
