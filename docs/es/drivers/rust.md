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

## Qué existe hoy (v0.1)

El primer corte del cliente está en `crates/client`:

```rust
use catasql_client::{Client, SqlState};

let mut client = Client::connect("catasql://app:secret@localhost:5432/retail").await?;
assert!(client.catasql_version().is_some());

// Todos los métodos de tokio-postgres están disponibles vía Deref.
client.execute("INSERT INTO products VALUES ($1, $2)", &[&1_i64, &"SKU-100"]).await?;

// Reintenta la transacción completa ante 40001 y los demás códigos reintentables.
client.transaction_with_retry(5, async |tx| {
    tx.execute("INSERT INTO orders VALUES ($1)", &[&42_i64]).await?;
    Ok(())
}).await?;
```

- **Connection strings.** `catasql://usuario:contraseña@host:puerto/base?param=valor` es la forma principal.
  - `postgresql://`, `postgres://` y los strings libpq `clave=valor` se aceptan por compatibilidad.
  - Valores por defecto: host `localhost`, puerto `5432`, usuario `catasql`, `application_name=catasql-client`.
- **Errores tipados.** `Error::sqlstate()` devuelve un `catasql_core::SqlState`, y `Error::is_retryable()` es verdadero para `40001`, `40P01` y los códigos `CQ` reintentables.
- **TLS** todavía no está disponible: `sslmode=require` se rechaza en vez de ignorarse en silencio.
- **Todavía no disponible:** `publish`, `subscribe`, `ack`, `evaluate`, `signal` y el pool. Llegan junto con las funcionalidades que envuelven.

## Notas

- El cliente Rust es también la **implementación de referencia** de la extensión de streaming. Los demás wrappers portan su codec de frames y su máquina de estados, y todos se verifican con el mismo corpus de conformidad.
- `crates/cli` (shell `catasql`) está construido sobre este crate.
