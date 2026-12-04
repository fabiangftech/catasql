# Drivers — Rust

| | |
|---|---|
| Folder | `crates/client` (part of the workspace) |
| Crate | `catasql-client` |
| Delegate | `tokio-postgres` (+ `deadpool-postgres` behind feature `pool`) |
| Shared code | Reuses `catasql-core` (error codes, value types) and the frame codec in `catasql-protocol` |

## Usage

```rust
use catasql_client::{Client, SubscribeOptions};
use futures::StreamExt;

let client = Client::connect("catasql://app@localhost/retail").await?;

client.execute("UPDATE products SET price = $1 WHERE sku = $2", &[&459990_i64, &"SKU-100"]).await?;
client.publish("price_events", Some("SKU-100"), &serde_json::json!({"event_type": "PriceChanged"})).await?;

let mut sub = client
    .subscribe("pricing_subscription", SubscribeOptions::group("pricing-service").max_in_flight(100))
    .await?;

while let Some(ev) = sub.next().await {
    let ev = ev?;
    let tx = client.transaction().await?;
    tx.execute("UPDATE inventory.stock SET quantity = quantity - $1 WHERE product_id = $2",
               &[&ev.payload["quantity"].as_i64(), &ev.payload["product_id"].as_str()]).await?;
    tx.ack(&ev).await?;
    tx.commit().await?;
}
```

## What exists today (v0.1)

The first slice of the client is in `crates/client`:

```rust
use catasql_client::{Client, SqlState};

let mut client = Client::connect("catasql://app:secret@localhost:5432/retail").await?;
assert!(client.catasql_version().is_some());

// Every tokio-postgres method is available through Deref.
client.execute("INSERT INTO products VALUES ($1, $2)", &[&1_i64, &"SKU-100"]).await?;

// Retries the whole transaction on 40001 and the other retryable codes.
client.transaction_with_retry(5, async |tx| {
    tx.execute("INSERT INTO orders VALUES ($1)", &[&42_i64]).await?;
    Ok(())
}).await?;
```

- **Connection strings.** `catasql://user:password@host:port/database?param=value` is the primary form.
  - `postgresql://`, `postgres://` and libpq `key=value` strings are accepted for compatibility.
  - Defaults: host `localhost`, port `5432`, user `catasql`, `application_name=catasql-client`.
- **Typed errors.** `Error::sqlstate()` returns a `catasql_core::SqlState`, and `Error::is_retryable()` is true for `40001`, `40P01` and the retryable `CQ` codes.
- **TLS** is not available yet: `sslmode=require` is refused rather than silently ignored.
- **Not yet available:** `publish`, `subscribe`, `ack`, `evaluate`, `signal` and the pool. They arrive with the features they wrap.

## Notes

- The Rust client is also the **reference implementation** of the streaming extension. The other wrappers port its frame codec and its state machine, and all of them are checked by the same conformance corpus.
- `crates/cli` (`catasql` shell) is built on this crate.
