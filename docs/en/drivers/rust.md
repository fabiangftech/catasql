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

let client = Client::connect("postgresql://app@localhost/retail").await?;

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

## Notes

- The Rust client is also the **reference implementation** of the streaming extension. The other wrappers port its frame codec and its state machine, and all of them are checked by the same conformance corpus.
- `crates/cli` (`catasql` shell) is built on this crate.
