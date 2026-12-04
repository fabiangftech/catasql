//! Helper process for the kill -9 test (`tests/crash.rs`).
//!
//! Usage: `crashwriter <data_dir> <first_id>`
//!
//! Commits one row per transaction, forever. After each commit returns (so
//! it is durable), it prints `ACK <id> <commit_ts>`. The parent kills it with
//! SIGKILL at a random moment and checks that every ACKed row survived.

use std::io::Write;
use std::sync::Arc;

use catasql_core::Env;
use catasql_storage::{FjallEngine, Keyspace};
use catasql_tests::crash_key;
use catasql_transaction::TxnManager;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: crashwriter <data_dir> <first_id>");
    let first: u64 = args
        .next()
        .expect("missing first_id")
        .parse()
        .expect("first_id must be a number");

    let engine = Arc::new(FjallEngine::open(&dir).expect("open storage"));
    let mgr = TxnManager::open(engine, Env::real()).expect("open transaction manager");
    let stdout = std::io::stdout();
    let mut id = first;
    loop {
        let mut txn = mgr.begin();
        txn.put(Keyspace::Rows, crash_key(id), id.to_be_bytes().to_vec());
        let ts = txn.commit().expect("commit");
        let mut out = stdout.lock();
        writeln!(out, "ACK {id} {}", ts.raw()).expect("stdout");
        out.flush().expect("stdout flush");
        id += 1;
    }
}
