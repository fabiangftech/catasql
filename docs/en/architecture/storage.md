# Architecture — Storage

## `KvEngine` trait

```rust
/// crates/storage/src/engine.rs
pub trait KvEngine: Send + Sync + 'static {
    type Snapshot: KvSnapshot;
    fn snapshot(&self) -> Self::Snapshot;
    fn write_batch(&self, batch: WriteBatch, durability: Durability) -> Result<()>;
    fn delete_range(&self, ks: Keyspace, from: &[u8], to: &[u8]) -> Result<()>;
    fn checkpoint(&self, dest: &Path) -> Result<()>; // backups / snapshots
}

pub trait KvSnapshot: Send + Sync {
    fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Bytes>>;
    fn scan(&self, ks: Keyspace, range: impl RangeBounds<Vec<u8>>) -> Result<KvIter<'_>>;
    fn scan_rev(&self, ks: Keyspace, range: impl RangeBounds<Vec<u8>>) -> Result<KvIter<'_>>;
}

pub enum Durability { Sync, Buffered }
```

| Backend | Status | Crate feature |
|---|---|---|
| **fjall 3.x** | Default (v0.1) | `storage/fjall` |
| In-memory `BTreeMap` | Tests, simulation | `storage/memory` |
| Simulated disk on top of the memory backend | DST (loses unsynced data on crash) | `storage/sim` |
| RocksDB | Fallback, evaluated if fjall fails acceptance | `storage/rocksdb` |

**Patched `lsm-tree`.** The workspace builds fjall against a copy of `lsm-tree` 3.1.10 in `vendor/lsmtree` (`[patch.crates-io]` in the root `Cargo.toml`), with one change, marked "CataSQL patch" in `src/version/super_version.rs`. When fjall rotates a memtable, version maintenance drops old super versions, and one of them can hold the last reference to a flushed memtable. Freeing it walks a skiplist of every write in the last 64 MiB, which takes about 200 ms. Upstream does it under the tree's version lock, and every write needs that lock, so all commits stalled at each rotation. The patch hands those versions to a background thread, which frees them after the lock is released. On the bench machines this took the p99.9 commit latency at 9,000 updates/s from 332 ms to 5.2 ms. The copy goes away once the change is upstream.

The sequencer logs every commit group whose `write_batch` takes 50 ms or more (`catasqld: slow commit: …`), with fjall's state at that moment (`KvEngine::pressure`: journals, write buffer, queued flushes, sealed memtables and L0 runs per keyspace).

## Keyspaces and key layout

All keys use a **memcomparable tuple encoding**:

- Integers: big-endian, with the sign bit flipped.
- Strings and bytes: escaped and terminated with `0x00 0x01`.
- Decimals: normalized to an order-preserving encoding.

`~ts` = `u64::MAX - commit_ts`, so the newest version sorts first.

| Tag | Keyspace | Key | Value |
|---|---|---|---|
| `t` | `rows` | `t ‖ table_id ‖ pk ‖ ~ts` | row (versioned header + columns) or tombstone |
| `i` | `index` | `i ‖ index_id ‖ cols ‖ pk ‖ ~ts` | row key (non-unique) |
| `u` | `index` | `u ‖ index_id ‖ cols ‖ ~ts` | row key (unique) |
| `e` | `events` | `e ‖ topic_id ‖ partition:u32 ‖ offset:u64` | event envelope (`commit_ts`, key, headers, payload) |
| `o` | `offsets` | `o ‖ group_id ‖ topic_id ‖ partition ‖ ~ts` | committed offset + member epoch |
| `p` | `offsets` | `p ‖ group_id ‖ topic_id ‖ partition ‖ offset` | pending/NACKed message state (attempts, next_delivery_at) |
| `w` | `workflows` | `w ‖ workflow_id ‖ instance_key ‖ ~ts` | instance state, context, version |
| `k` | `timers` | `k ‖ fire_at ‖ timer_id` | timer target (workflow transition, delayed event, job, retry) |
| `d` | `meta` | `d ‖ tenant ‖ scope ‖ idem_key` | fingerprint + stored result + expiry |
| `c` | `changes` | `c ‖ commit_ts ‖ seq` | change record (CDC, history, causality) |
| `a` | `audit` | `a ‖ commit_ts ‖ seq` | audit record |
| `m` | `meta` | `m ‖ name ‖ …` | catalog, `next_offset[t,p]`, `last_commit_ts`, `gc_watermark`, schema versions |

> Index columns are encoded as a marker byte (`0x01` value, `0x02` NULL, so NULLs sort last as in PostgreSQL) plus the value. Since NULLs are distinct, a unique-index entry that contains a NULL takes the non-unique layout (with the row key appended), so it never conflicts with another entry. Every entry stores the row key it points to, so a lookup is prefix scan → row get.

> Events are append-only, so their keys do **not** carry `~ts`. Their visibility comes from `commit_ts` in the value plus the sequencer's `visible_ts` watermark.

### Example

```text
UPDATE products SET price = 459990 WHERE sku = 'SKU-100'   -- commits at ts=1042
+ AFTER rule publishes PriceChanged to price_events (partition 7)

t|products(12)|<uuid…>|~1042           → {sku:'SKU-100', price:459990, …}
u|idx_products_sku(31)|'SKU-100'|~1042 → <uuid…>           (only if indexed cols changed)
e|price_events(5)|7|15483              → {commit_ts:1042, key:'SKU-100', payload:{…}}
m|next_offset|5|7                      → 15484
c|1042|0                               → {table:12, op:UPDATE, old:{…}, new:{…}, rules:[pricing_rules@2]}
```

## Row format

```text
RowHeader { schema_version: u32, flags: u8 (tombstone|has_toast), null_bitmap }
Columns   [ fixed-width section | var-len offsets | var-len data ]
```

- `schema_version` allows online `ALTER TABLE ADD COLUMN`: older rows are upgraded lazily when read.
- Values larger than 8 KB go to a separate keyspace: `x ‖ table_id ‖ pk ‖ ~ts ‖ chunk`.

## Retention and compaction

| Data | Mechanism |
|---|---|
| Old row versions | GC below `gc_watermark` (see [Transactions](/en/architecture/transactions.md)) |
| Topic retention | `delete_range(e‖topic‖p‖0 .. e‖topic‖p‖low_offset)`, which is a range tombstone and cheap on an LSM |
| History (`ENABLE TEMPORAL HISTORY`) | Versions are kept until `HISTORY RETENTION`. GC skips them. |
| TTL tables | The scheduler scans the `ttl_column` index. Each expiry is a transaction (delete + `AFTER EXPIRE` event). |
| Idempotency keys | Expire after `idempotency_ttl` |

## Storage tiers (v0.7+)

```mermaid
flowchart LR
    HOT[Hot: NVMe + block cache] -->|age > hot| WARM[Warm: zstd-compressed SSTs]
    WARM -->|age > warm| COLD[Cold: sealed segments in S3]
    COLD -.->|read-through, never authoritative for recent commits| HOT
```

Cold-tier objects are immutable, sealed segments plus a manifest. A policy never deletes data silently: every move is recorded in `system.storage`.
