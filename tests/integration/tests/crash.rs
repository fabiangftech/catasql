//! kill -9 durability test (RFC 0001 §8: "durability after abrupt termination").
//!
//! Each cycle starts `crashwriter`, lets it commit for a random time, sends
//! SIGKILL, reopens the database and checks two things:
//! - every commit that was ACKed to the "client" is present with its value;
//! - recovered timestamps never go backwards.
//!
//! SIGKILL does not drop the OS page cache. Losing unsynced data (power
//! failure) is covered by the LazyFS scenario on the AWS `stress` stack.
//!
//! Env vars: `CATASQL_CRASH_CYCLES` (default 3), `CATASQL_SEED` (default 1).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use catasql_core::Env;
use catasql_core::env::SeededRng;
use catasql_storage::{FjallEngine, Keyspace};
use catasql_tests::crash_key;
use catasql_transaction::TxnManager;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
#[allow(clippy::disallowed_methods)] // real processes and real time, on purpose
fn acked_commits_survive_sigkill() {
    let cycles = env_u64("CATASQL_CRASH_CYCLES", 3);
    let seed = env_u64("CATASQL_SEED", 1);
    let mut rng = SeededRng::new(seed);
    let dir = tempfile::tempdir().unwrap();
    let mut acked: Vec<(u64, u64)> = Vec::new();
    let mut max_ts = 0u64;

    for cycle in 0..cycles {
        let mut child = Command::new(env!("CARGO_BIN_EXE_crashwriter"))
            .arg(dir.path())
            .arg((cycle * 1_000_000).to_string())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn crashwriter");
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        // Wait for the first ACK so we always kill a process mid-workload.
        let first = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("writer never acknowledged a commit");
        std::thread::sleep(Duration::from_millis(100 + rng.below(400)));
        child.kill().expect("SIGKILL"); // SIGKILL on Unix
        child.wait().unwrap();
        reader.join().unwrap();

        let lines: Vec<String> = std::iter::once(first).chain(rx.try_iter()).collect();
        let before = acked.len();
        for line in lines {
            let mut parts = line.split_whitespace();
            assert_eq!(parts.next(), Some("ACK"), "unexpected line {line:?}");
            let id: u64 = parts.next().unwrap().parse().unwrap();
            let ts: u64 = parts.next().unwrap().parse().unwrap();
            assert!(
                ts > max_ts,
                "commit timestamps must keep increasing across restarts (seed {seed})"
            );
            max_ts = ts;
            acked.push((id, ts));
        }
        assert!(acked.len() > before, "cycle {cycle} produced no commits");

        // Recover and verify every ACKed commit.
        let engine = Arc::new(FjallEngine::open(dir.path()).expect("reopen after SIGKILL"));
        let mgr = TxnManager::open(engine, Env::real()).unwrap();
        assert!(
            mgr.visible_ts().raw() >= max_ts,
            "recovered watermark is behind an ACKed commit (seed {seed})"
        );
        let txn = mgr.begin();
        for (id, _) in &acked {
            let value = txn.get(Keyspace::Rows, &crash_key(*id)).unwrap();
            assert_eq!(
                value,
                Some(id.to_be_bytes().to_vec()),
                "ACKed commit {id} lost after SIGKILL (cycle {cycle}, seed {seed})"
            );
        }
    }
    eprintln!(
        "crash test: {cycles} cycles, {} ACKed commits verified (seed {seed})",
        acked.len()
    );
}
