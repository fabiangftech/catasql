//! Core building blocks shared by every CataSQL crate.
//!
//! - [`env`]: the injectable environment (clock, RNG). All non-determinism
//!   goes through it so the server can run under deterministic simulation
//!   (ADR 0008).
//! - [`time`]: HLC-shaped commit timestamps.
//! - [`error`]: SQLSTATE-coded errors.

pub mod env;
pub mod error;
pub mod time;

pub use env::Env;
pub use error::{Error, Result, SqlState};
pub use time::{HlcClock, Timestamp};

/// Version of the CataSQL crates (same for the whole workspace).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
