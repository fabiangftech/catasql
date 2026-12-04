//! Shared harness for CataSQL end-to-end tests.
//!
//! Today it covers the embedded storage and transaction path. It grows into
//! the dual-mode harness (embedded + PG wire) described in
//! `docs/en/testing/integration.md`.

use catasql_core::Env;
use catasql_storage::codec::KeyWriter;

/// Simulation environment with a fixed seed. Print the seed on failure.
pub fn sim_env(seed: u64) -> Env {
    Env::sim(seed, 1_733_300_000_000_000).0
}

/// Row key used by the crash test writer and verifier.
pub fn crash_key(id: u64) -> Vec<u8> {
    let mut w = KeyWriter::new();
    w.str("crash").u64(id);
    w.finish()
}
