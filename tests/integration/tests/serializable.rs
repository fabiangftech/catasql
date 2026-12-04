//! SERIALIZABLE under real concurrency: the "doctors on call" write skew.
//!
//! Every thread walks the same shifts in the same order and asks a random
//! doctor to leave, which is allowed only if another doctor of that shift is
//! still on call. Nobody comes back, so a violation cannot be repaired later:
//! every shift must end with at least one doctor on call. Under snapshot
//! isolation (REPEATABLE READ) some shifts end empty.
//!
//! `CATASQL_SEED` picks the doctors (default 7).

use std::sync::Arc;
use std::thread;

use catasql_core::{Env, Result, SqlState};
use catasql_executor::catasql_catalog::Value;
use catasql_executor::{Database, Output, Session};
use catasql_storage::{FjallEngine, KvEngine, MemoryEngine};

const SHIFTS: u64 = 60;
const DOCTORS: u64 = 2;
const THREADS: u64 = 8;

fn rows(out: Output) -> Vec<Vec<Value>> {
    match out {
        Output::Rows { rows, .. } => rows,
        other => panic!("expected rows, got {other:?}"),
    }
}

/// One attempt: `doctor` leaves if someone else in the shift is on call.
/// Returns `Err` on a conflict, after rolling back.
fn attempt<E: KvEngine>(s: &mut Session<E>, level: &str, shift: u64, doctor: u64) -> Result<()> {
    let run = |s: &mut Session<E>| -> Result<()> {
        s.execute(&format!("BEGIN ISOLATION LEVEL {level}"))?;
        let on_call = rows(
            s.execute(&format!(
                "SELECT doctor FROM doctors WHERE shift = {shift} AND on_call"
            ))?
            .remove(0),
        );
        let others = on_call
            .iter()
            .filter(|r| r[0] != Value::Int(doctor as i64))
            .count();
        thread::yield_now(); // widen the race window
        if others > 0 {
            s.execute(&format!(
                "UPDATE doctors SET on_call = false WHERE shift = {shift} AND doctor = {doctor}"
            ))?;
        }
        s.execute("COMMIT")?;
        Ok(())
    };
    let result = run(s);
    if result.is_err() {
        let _ = s.execute("ROLLBACK");
    }
    result
}

/// Runs the rotation and returns the shifts left with nobody on call.
fn on_call_rotation<E: KvEngine + 'static>(engine: E, level: &'static str, seed: u64) -> Vec<u64> {
    let (env, _clock) = Env::sim(seed, 1_733_300_000_000_000);
    let db = Database::open(Arc::new(engine), env).unwrap();
    let mut setup = db.session();
    setup
        .execute(
            "CREATE TABLE doctors (shift INT, doctor INT, on_call BOOLEAN NOT NULL, \
             PRIMARY KEY (shift, doctor)); CREATE INDEX doctors_shift ON doctors (shift)",
        )
        .unwrap();
    for shift in 0..SHIFTS {
        for doctor in 0..DOCTORS {
            setup
                .execute(&format!(
                    "INSERT INTO doctors VALUES ({shift}, {doctor}, true)"
                ))
                .unwrap();
        }
    }

    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let db = Arc::clone(&db);
            thread::spawn(move || {
                let mut s = db.session();
                let mut rng = seed.wrapping_mul(6364136223846793005).wrapping_add(t + 1);
                let mut next = move || {
                    rng = rng
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    rng >> 33
                };
                let mut retries = 0u64;
                for shift in 0..SHIFTS {
                    let doctor = next() % DOCTORS;
                    loop {
                        match attempt(&mut s, level, shift, doctor) {
                            Ok(()) => break,
                            Err(e) if e.state == SqlState::SERIALIZATION_FAILURE => retries += 1,
                            Err(e) => panic!("unexpected error: {e}"),
                        }
                    }
                }
                retries
            })
        })
        .collect();
    let retries: u64 = handles.into_iter().map(|h| h.join().unwrap()).sum();

    let mut check = db.session();
    let empty: Vec<u64> = (0..SHIFTS)
        .filter(|shift| {
            rows(
                check
                    .execute(&format!(
                        "SELECT doctor FROM doctors WHERE shift = {shift} AND on_call"
                    ))
                    .unwrap()
                    .remove(0),
            )
            .is_empty()
        })
        .collect();
    eprintln!(
        "{level}, seed {seed}: {} attempts, {retries} retries, {} empty shifts",
        THREADS * SHIFTS,
        empty.len()
    );
    empty
}

fn seed() -> u64 {
    std::env::var("CATASQL_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(7)
}

#[test]
fn serializable_keeps_every_shift_covered_memory() {
    assert_eq!(
        on_call_rotation(MemoryEngine::new(), "SERIALIZABLE", seed()),
        []
    );
}

#[test]
fn serializable_keeps_every_shift_covered_fjall() {
    let dir = tempfile::tempdir().unwrap();
    let engine = FjallEngine::open(dir.path()).unwrap();
    assert_eq!(on_call_rotation(engine, "SERIALIZABLE", seed()), []);
}

/// Shows the test can fail: snapshot isolation allows the write skew. Races
/// are not guaranteed, so it is ignored by default; run it with `--ignored`.
#[test]
#[ignore = "timing-dependent demonstration of write skew"]
fn repeatable_read_allows_write_skew() {
    let empty = on_call_rotation(MemoryEngine::new(), "REPEATABLE READ", seed());
    assert!(!empty.is_empty(), "no write skew observed this time");
}
