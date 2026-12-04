//! Shared harness for CataSQL end-to-end tests.
//!
//! Today it covers the embedded storage path. It grows into the dual-mode
//! harness (embedded + PG wire) described in `docs/en/testing/integration.md`.

use catasql_core::Env;

/// Simulation environment with a fixed seed. Print the seed on failure.
pub fn sim_env(seed: u64) -> Env {
    Env::sim(seed, 1_733_300_000_000_000).0
}
