# Drivers — Go

| | |
|---|---|
| Folder | `drivers/go` |
| Module | `github.com/<org>/catasql/drivers/go` |
| Release tags | `drivers/go/vX.Y.Z` (required by Go for modules in subdirectories; v2+ needs a `/v2` path suffix) |
| Delegate | pgx v5 (`pgxpool`) |
| Go | 1.23+ (range-over-func iterators) |
| cgo | **Not used.** Works with `CGO_ENABLED=0`, scratch and distroless images |

## Layout

```text
drivers/go/
├── go.mod
├── catasql.go        # Connect, Conn, Tx wrapping pgxpool
├── subscription.go   # Subscription, Next, Events iterator
├── stream/           # copy-both frame codec
├── errors.go         # Error, AsError, codes
└── conformance/
```

## Usage

```go
pool, err := catasql.Connect(ctx, os.Getenv("CATASQL_URL"))
if err != nil { return err }
defer pool.Close()

_, err = pool.Exec(ctx, `UPDATE products SET price = $1 WHERE sku = $2`, 459990, "SKU-100")

err = pool.Publish(ctx, "price_events", catasql.Event{
    Key: "SKU-100", Payload: map[string]any{"event_type": "PriceChanged"},
})
```

### Subscribe

```go
sub, err := pool.Subscribe(ctx, "pricing_subscription", catasql.SubscribeOptions{
    ConsumerGroup: "pricing-service", MaxInFlight: 100,
})
if err != nil { return err }
defer sub.Close()

for ev, err := range sub.Events(ctx) {          // Go 1.23 iterator
    if err != nil { return err }
    err = pool.InTx(ctx, func(tx catasql.Tx) error {
        if _, err := tx.Exec(ctx, `UPDATE inventory.stock SET quantity = quantity - $1 WHERE product_id = $2`,
            ev.Payload["quantity"], ev.Payload["product_id"]); err != nil {
            return err
        }
        return tx.Ack(ctx, ev)                   // same transaction
    })
    if err != nil { return err }
}
```

`sub.Next(ctx)` is the explicit-pull alternative. `catasql.Chan(sub)` is an optional channel adapter.

## Errors

```go
var cerr *catasql.Error
if errors.As(err, &cerr) && cerr.CataCode == "CQ011" { /* rejoin */ }
// pgconn.PgError is still reachable: cerr.Unwrap()
```
