# Drivers — Rust

| | |
|---|---|
| Carpeta | `crates/client` (parte del workspace) |
| Crate | `catasql-client` |
| Delegado | `tokio-postgres` (+ `deadpool-postgres` detrás del feature `pool`) |
| Código compartido | Reutiliza `catasql-core` (códigos de error, tipos de valor) y el codec de frames de `catasql-protocol` |

## Uso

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

## Notas

- El cliente Rust es también la **implementación de referencia** de la extensión de streaming. Los demás wrappers portan su codec de frames y su máquina de estados, y todos se verifican con el mismo corpus de conformidad.
- `crates/cli` (shell `catasql`) está construido sobre este crate.
