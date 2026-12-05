//! Storage layer: the [`KvEngine`] abstraction, its backends, and the
//! order-preserving key codec.
//!
//! Every effect of a transaction (rows, indexes, events, offsets, …) becomes
//! keys in one tag-prefixed keyspace layout and is committed in **one**
//! [`WriteBatch`] (ADR 0002). Layout:
//! <https://fabiangftech.github.io/catasql/#/en/architecture/storage>
//!
//! Backends:
//! - [`MemoryEngine`]: tests and deterministic simulation (v0.1 step 1).
//! - [`FjallEngine`]: default persistent backend (v0.1 step 2).

pub mod codec;
mod engine;
mod fjall;
mod memory;

pub use engine::{
    Durability, KeyRange, Keyspace, KvEngine, KvIter, KvSnapshot, WriteBatch, WriteOp,
};
pub use fjall::{FjallEngine, FjallOptions, FjallSnapshot};
pub use memory::MemoryEngine;
