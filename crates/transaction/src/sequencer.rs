//! The commit sequencer: one thread that owns the commit order.
//!
//! It drains every pending request into a *group*. For each request in order
//! it validates conflicts (written keys and declared reads, see
//! [`find_conflict`]) and assigns a `commit_ts`. Then it writes the whole
//! group with one fsynced batch, publishes the new visibility watermark, and
//! replies.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use catasql_core::{Env, Error, HlcClock, Result, SqlState, Timestamp};
use catasql_storage::{Durability, Keyspace, KvEngine, KvSnapshot, WriteBatch};

use crate::mvcc;
use crate::recent::RecentWrites;
use crate::ticket::Reply;
use crate::txn::{ReadCheck, Transaction, WriteSet};

/// Upper bound on transactions per group commit.
const MAX_GROUP: usize = 256;
/// Bounded queue: callers block (backpressure) instead of growing memory.
const QUEUE_DEPTH: usize = 1024;

/// Tuning knobs for [`TxnManager::open_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxnOptions {
    /// Keys kept in the sequencer's recent-writes index. Conflict checks for
    /// transactions older than the index fall back to storage reads.
    pub recent_writes: usize,
}

impl Default for TxnOptions {
    fn default() -> Self {
        Self {
            recent_writes: 100_000,
        }
    }
}

/// A group commit slower than this is reported on stderr.
const SLOW_COMMIT_MS: u64 = 50;

pub(crate) struct CommitRequest {
    pub(crate) read_ts: Timestamp,
    pub(crate) writes: WriteSet,
    pub(crate) reads: Vec<ReadCheck>,
    pub(crate) reply: Reply,
}

enum Msg {
    Commit(CommitRequest),
    Shutdown,
}

pub(crate) struct Shared<E> {
    pub(crate) engine: Arc<E>,
    visible: AtomicU64,
    /// Commit timestamp of the newest transaction that wrote the `Meta`
    /// keyspace (catalog, roles, privileges). Stored before `visible` moves
    /// past it, so a reader that sees `visible >= t` also sees this.
    catalog: AtomicU64,
    poisoned: AtomicBool,
    sender: Mutex<Option<SyncSender<Msg>>>,
}

impl<E> Shared<E> {
    pub(crate) fn visible_ts(&self) -> Timestamp {
        Timestamp::from_raw(self.visible.load(Ordering::Acquire))
    }

    pub(crate) fn catalog_ts(&self) -> Timestamp {
        Timestamp::from_raw(self.catalog.load(Ordering::Acquire))
    }

    pub(crate) fn submit(&self, req: CommitRequest) -> Result<()> {
        if self.poisoned.load(Ordering::Acquire) {
            return Err(poisoned_error());
        }
        let sender = self
            .sender
            .lock()
            .expect("sender lock poisoned")
            .clone()
            .ok_or_else(|| Error::new(SqlState::IO_ERROR, "transaction manager is shut down"))?;
        sender
            .send(Msg::Commit(req))
            .map_err(|_| Error::new(SqlState::IO_ERROR, "commit sequencer stopped"))
    }
}

fn poisoned_error() -> Error {
    Error::new(
        SqlState::IO_ERROR,
        "storage write failed earlier; restart the server to recover from the journal",
    )
}

/// Entry point of the transaction layer. Owns the sequencer thread.
pub struct TxnManager<E: KvEngine> {
    shared: Arc<Shared<E>>,
    handle: Option<JoinHandle<()>>,
}

impl<E: KvEngine> std::fmt::Debug for TxnManager<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TxnManager")
            .field("visible_ts", &self.shared.visible_ts())
            .finish_non_exhaustive()
    }
}

impl<E: KvEngine> TxnManager<E> {
    /// Recovers `last_commit_ts` from storage and starts the sequencer.
    pub fn open(engine: Arc<E>, env: Env) -> Result<Self> {
        Self::open_with(engine, env, TxnOptions::default())
    }

    /// [`open`](Self::open) with explicit [`TxnOptions`].
    pub fn open_with(engine: Arc<E>, env: Env, options: TxnOptions) -> Result<Self> {
        let last = match engine
            .snapshot()
            .get(Keyspace::Meta, &mvcc::last_commit_key())?
        {
            Some(raw) => {
                let bytes: [u8; 8] = raw
                    .as_slice()
                    .try_into()
                    .map_err(|_| Error::corrupted("invalid last_commit_ts"))?;
                Timestamp::from_raw(u64::from_be_bytes(bytes))
            }
            None => Timestamp::ZERO,
        };
        let (tx, rx) = mpsc::sync_channel(QUEUE_DEPTH);
        let shared = Arc::new(Shared {
            engine,
            visible: AtomicU64::new(last.raw()),
            // Unknown after a restart: assume the catalog just changed.
            catalog: AtomicU64::new(last.raw()),
            poisoned: AtomicBool::new(false),
            sender: Mutex::new(Some(tx)),
        });
        let worker = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("catasql-sequencer".into())
            .spawn(move || {
                let recent = RecentWrites::new(last, options.recent_writes);
                run(worker, rx, HlcClock::resume_after(last), env, recent)
            })
            .map_err(|e| Error::internal(format!("cannot start sequencer: {e}")))?;
        Ok(Self {
            shared,
            handle: Some(handle),
        })
    }

    pub fn begin(&self) -> Transaction<E> {
        Transaction::begin(Arc::clone(&self.shared))
    }

    /// Latest durable, visible commit timestamp.
    pub fn visible_ts(&self) -> Timestamp {
        self.shared.visible_ts()
    }
}

impl<E: KvEngine> Drop for TxnManager<E> {
    fn drop(&mut self) {
        if let Some(sender) = self
            .shared
            .sender
            .lock()
            .expect("sender lock poisoned")
            .take()
        {
            let _ = sender.send(Msg::Shutdown);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run<E: KvEngine>(
    shared: Arc<Shared<E>>,
    rx: Receiver<Msg>,
    mut hlc: HlcClock,
    env: Env,
    mut recent: RecentWrites,
) {
    let mut shutting_down = false;
    while !shutting_down {
        let mut group = Vec::new();
        match rx.recv() {
            Ok(Msg::Commit(req)) => group.push(req),
            Ok(Msg::Shutdown) | Err(_) => break,
        }
        while group.len() < MAX_GROUP {
            match rx.try_recv() {
                Ok(Msg::Commit(req)) => group.push(req),
                Ok(Msg::Shutdown) => {
                    shutting_down = true; // finish this group, then stop
                    break;
                }
                Err(_) => break,
            }
        }
        commit_group(&shared, &mut hlc, &env, &mut recent, group);
    }
}

fn commit_group<E: KvEngine>(
    shared: &Shared<E>,
    hlc: &mut HlcClock,
    env: &Env,
    recent: &mut RecentWrites,
    group: Vec<CommitRequest>,
) {
    if shared.poisoned.load(Ordering::Acquire) {
        for req in group {
            req.reply.send(Err(poisoned_error()));
        }
        return;
    }

    let snap = shared.engine.snapshot();
    let mut batch = WriteBatch::new();
    let mut outcomes: Vec<(Reply, Result<Timestamp>)> = Vec::with_capacity(group.len());
    let mut last_ts = None;
    let mut catalog_ts = None;

    for req in group {
        let outcome = match find_conflict(&snap, recent, &req) {
            Err(e) => Err(e),
            Ok(Some(conflict)) => Err(Error::new(
                SqlState::SERIALIZATION_FAILURE,
                match conflict {
                    Conflict::Write => "could not serialize access due to concurrent update",
                    Conflict::Read => {
                        "could not serialize access due to read/write dependencies among transactions"
                    }
                },
            )),
            Ok(None) => {
                let ts = hlc.next(env.clock.now_millis());
                if req.writes.keys().any(|(ks, _)| *ks == Keyspace::Meta) {
                    catalog_ts = Some(ts);
                }
                for ((ks, key), value) in &req.writes {
                    batch.put(
                        *ks,
                        mvcc::version_key(key, ts),
                        mvcc::encode_value(value.as_deref()),
                    );
                }
                // Recorded right away, so later requests of this group see it.
                recent.record(ts, req.writes.into_keys().collect());
                last_ts = Some(ts);
                Ok(ts)
            }
        };
        outcomes.push((req.reply, outcome));
    }

    if let Some(ts) = last_ts {
        batch.put(
            Keyspace::Meta,
            mvcc::last_commit_key(),
            ts.raw().to_be_bytes().to_vec(),
        );
        let started = env.clock.now_millis();
        let written = shared.engine.write_batch(batch, Durability::Sync);
        let took = env.clock.now_millis().saturating_sub(started);
        if took >= SLOW_COMMIT_MS {
            // Until structured logging lands (CATASQL_LOG), stderr.
            eprintln!(
                "catasqld: slow commit: {took} ms for a group of {} ({})",
                outcomes.len(),
                shared.engine.pressure()
            );
        }
        if let Err(e) = written {
            // fsyncgate policy: never retry a failed fsync. Refuse all further
            // commits; recovery replays the journal on restart.
            shared.poisoned.store(true, Ordering::Release);
            for (reply, outcome) in outcomes {
                // Conflicts keep their own error; would-be commits get the I/O error.
                let err = outcome.err().unwrap_or_else(|| e.clone());
                reply.send(Err(err));
            }
            return;
        }
        if let Some(c) = catalog_ts {
            shared.catalog.fetch_max(c.raw(), Ordering::Release);
        }
        shared.visible.store(ts.raw(), Ordering::Release);
    }
    for (reply, outcome) in outcomes {
        reply.send(outcome);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conflict {
    /// Someone committed a key this transaction writes (first committer wins).
    Write,
    /// Someone committed under a key or prefix this transaction read.
    Read,
}

/// Whether a key `req` writes, or a read it depends on, was committed after
/// `req.read_ts`, either on disk or by an earlier transaction of this group.
///
/// `recent` holds every commit after its horizon, including this group's, so
/// it answers alone when `read_ts` is not older than the horizon. Otherwise
/// the storage snapshot (taken before this group) covers the rest.
fn find_conflict(
    snap: &impl KvSnapshot,
    recent: &RecentWrites,
    req: &CommitRequest,
) -> Result<Option<Conflict>> {
    let ts = req.read_ts;
    let only_recent = recent.covers(ts);
    let key_changed = |ks: Keyspace, key: &[u8]| -> Result<bool> {
        Ok(recent.key_changed(ks, key, ts)
            || (!only_recent && mvcc::latest_commit_ts(snap, ks, key)?.is_some_and(|c| c > ts)))
    };
    for (ks, key) in req.writes.keys() {
        if key_changed(*ks, key)? {
            return Ok(Some(Conflict::Write));
        }
    }
    for check in &req.reads {
        let changed = match check {
            ReadCheck::Key(ks, key) => key_changed(*ks, key)?,
            ReadCheck::Prefix(ks, prefix) => {
                recent.prefix_changed(*ks, prefix, ts)
                    || (!only_recent && mvcc::any_commit_after(snap, *ks, prefix, ts)?)
            }
        };
        if changed {
            return Ok(Some(Conflict::Read));
        }
    }
    Ok(None)
}
