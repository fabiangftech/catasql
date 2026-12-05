//! MVCC transactions on top of any [`KvEngine`].
//!
//! Design: <https://fabiangftech.github.io/catasql/#/en/architecture/transactions>
//!
//! - **Versions:** every logical key `k` is stored as `k ‖ ~commit_ts`
//!   (newest first). Values carry a 1-byte header: put or tombstone.
//! - **Reads:** a transaction reads at `read_ts` = the latest durable commit
//!   when it began, plus its own buffered writes.
//! - **Commit:** a single [sequencer](sequencer) thread validates
//!   conflicts (first committer wins → `40001`), assigns
//!   HLC-shaped `commit_ts`, and writes a whole *group* of transactions in one
//!   atomic, fsynced batch (group commit).
//! - **Recovery:** `last_commit_ts` is written in every batch and read back on
//!   open, so timestamps keep increasing across restarts.
//!
//! - **Isolation:** snapshot isolation by default. [`Isolation::Serializable`]
//!   also records every key and prefix read and fails the commit with `40001`
//!   if any of them changed after `read_ts` (backward OCC validation).
//!   Read-only transactions are never validated.
//!
//! **Key requirement:** logical keys must be self-delimiting (for example built
//! with [`catasql_storage::codec::KeyWriter`]), so that `k ‖ ts` can never be
//! confused with a longer key that starts with `k`.

mod mvcc;
mod recent;
mod sequencer;
mod ticket;
mod txn;

pub use sequencer::{TxnManager, TxnOptions};
pub use ticket::CommitTicket;
pub use txn::{Isolation, Transaction};
