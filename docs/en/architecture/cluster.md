# Architecture — Cluster (v0.5+)

> v0.1–v0.4 are single node. This page fixes the decisions that **must already shape v0.1** so that distribution can be added later without rewriting it.

## v0.1 decisions made for the future

| Decision | Why |
|---|---|
| `commit_ts` is HLC-shaped (`physical_ms << 16 \| logical`) | Becomes a real HLC across nodes without changing the key encoding |
| One write batch per transaction | Becomes the replicated Raft command |
| Topic offsets are assigned at commit | Become positions in the partition's replicated log |
| `Env` abstraction (clock, network) | Lets the cluster run under deterministic simulation |
| `Replicator` trait | Lets openraft and raft-rs be swapped |

## Topology

```mermaid
flowchart TB
    LB[Load balancer] --> RT1[Router node]
    LB --> RT2[Router node]
    RT1 & RT2 --> META[(Metadata Raft group<br/>catalog · placement · shard map)]
    RT1 & RT2 --> SA[Shard group A<br/>leader + 2 followers]
    RT1 & RT2 --> SB[Shard group B]
    RT1 & RT2 --> SC[Shard group C]
    subgraph REPA[Shard group A replicas]
      A1[(A leader)] --- A2[(A follower)] --- A3[(A follower)]
    end
    SA -.- REPA
```

- **Shard** = a hash or range bucket of a distribution key. Each shard is a Raft group (Multi-Raft).
- **Co-location**: tables and topics declared with `COLOCATE WITH` share the same shard function. A key's rows, its topic partition and its workflow instances all live in the same group.
- **Replicated tables** (`DISTRIBUTE BY REPLICATION`) are copied to every node, with a replica version and a read policy.

## Write path (single-shard)

```mermaid
sequenceDiagram
    participant C as Client
    participant R as Router
    participant L as Shard leader
    participant F as Followers
    C->>R: UPDATE customer_transactions WHERE customer_id = X
    R->>R: shard = hash(X) → group B
    R->>L: forward
    L->>L: execute + OCC validate (local sequencer)
    L->>F: append batch (Raft)
    F-->>L: ack (quorum)
    L->>L: apply batch to fjall, visible_ts++
    L-->>R: committed(commit_ts)
    R-->>C: OK
```

## Cross-shard transactions (v0.6+)

The plan follows CockroachDB's model: write intents, a transaction record on a coordinating shard, and **parallel commits**. Until that is verified with Jepsen, transactions that touch more than one shard fail with `CQ040 multi_shard_not_supported`.

**Optional (research):** Calvin-style deterministic execution for rules and workflow steps, whose read and write sets are known after compilation.

## Reads

| Consistency | Served by | Mechanism |
|---|---|---|
| `strong` | Leader | Leader lease + read index |
| `bounded_staleness` | Any replica with `applied_ts ≥ now − max_staleness` | Otherwise `fallback = 'leader'` or error `CQ041` |
| `eventual` | Any replica | Never a dirty read: only committed and applied batches are visible |

## Rebalancing and failover

- Shards move by adding a learner, catching it up, transferring leadership and then removing the old replica. Moves are throttled (`throttle = '100 MB/s'`).
- Raft terms plus leader leases prevent two leaders from committing at the same time. The consumer fencing token becomes `(raft_term, generation, member_epoch)`.
- A node stops itself if its clock drifts past `max_clock_offset` (default 500 ms).
