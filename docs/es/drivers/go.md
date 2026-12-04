# Drivers — Go

| | |
|---|---|
| Carpeta | `drivers/go` |
| Módulo | `github.com/<org>/catasql/drivers/go` |
| Tags de release | `drivers/go/vX.Y.Z` (Go lo exige para módulos en subdirectorios; v2+ requiere el sufijo de ruta `/v2`) |
| Delegado | pgx v5 (`pgxpool`) |
| Go | 1.23+ (iteradores range-over-func) |
| cgo | **No se usa.** Funciona con `CGO_ENABLED=0` y con imágenes scratch y distroless |

## Estructura

```text
drivers/go/
├── go.mod
├── catasql.go        # Connect, Conn, Tx que envuelven pgxpool
├── subscription.go   # Subscription, Next, iterador Events
├── stream/           # codec de frames copy-both
├── errors.go         # Error, AsError, códigos
└── conformance/
```

## Uso

```go
pool, err := catasql.Connect(ctx, os.Getenv("CATASQL_URL"))
if err != nil { return err }
defer pool.Close()

_, err = pool.Exec(ctx, `UPDATE products SET price = $1 WHERE sku = $2`, 459990, "SKU-100")

err = pool.Publish(ctx, "price_events", catasql.Event{
    Key: "SKU-100", Payload: map[string]any{"event_type": "PriceChanged"},
})
```

### Suscripción

```go
sub, err := pool.Subscribe(ctx, "pricing_subscription", catasql.SubscribeOptions{
    ConsumerGroup: "pricing-service", MaxInFlight: 100,
})
if err != nil { return err }
defer sub.Close()

for ev, err := range sub.Events(ctx) {          // iterador de Go 1.23
    if err != nil { return err }
    err = pool.InTx(ctx, func(tx catasql.Tx) error {
        if _, err := tx.Exec(ctx, `UPDATE inventory.stock SET quantity = quantity - $1 WHERE product_id = $2`,
            ev.Payload["quantity"], ev.Payload["product_id"]); err != nil {
            return err
        }
        return tx.Ack(ctx, ev)                   // misma transacción
    })
    if err != nil { return err }
}
```

`sub.Next(ctx)` es la alternativa de extracción explícita. `catasql.Chan(sub)` es un adaptador opcional a channel.

## Errores

```go
var cerr *catasql.Error
if errors.As(err, &cerr) && cerr.CataCode == "CQ011" { /* volver a unirse */ }
// pgconn.PgError sigue siendo accesible: cerr.Unwrap()
```
