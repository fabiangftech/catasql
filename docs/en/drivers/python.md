# Drivers — Python

| | |
|---|---|
| Folder | `drivers/python` |
| Package | `catasql` (PyPI) |
| Delegate | psycopg 3 (`psycopg[binary]`) |
| Python | 3.10+ |
| API | Sync and async (`catasql.connect`, `catasql.AsyncConnection`), DB-API 2.0 compatible via psycopg |

## Layout

```text
drivers/python/
├── pyproject.toml
├── catasql/
│   ├── __init__.py
│   ├── connection.py     # Connection / AsyncConnection wrapping psycopg
│   ├── subscription.py   # (async) generators, credit flow
│   ├── stream/           # copy-both frame codec
│   └── errors.py
├── tests/                # pytest + testcontainers
└── conformance/
```

## Usage

```python
import catasql

async with await catasql.AsyncConnection.connect("postgresql://app@localhost/retail") as conn:
    await conn.execute("UPDATE products SET price = %s WHERE sku = %s", (459990, "SKU-100"))
    await conn.publish("price_events", key="SKU-100", payload={"event_type": "PriceChanged"})

    async for ev in conn.subscribe("pricing_subscription", consumer_group="pricing-service",
                                   max_in_flight=100):
        async with conn.transaction() as tx:
            await tx.execute("UPDATE inventory.stock SET quantity = quantity - %s WHERE product_id = %s",
                             (ev.payload["quantity"], ev.payload["product_id"]))
            await tx.ack(ev)
```

Sync variant:

```python
with catasql.connect(dsn) as conn:
    for ev in conn.subscribe("pricing_subscription", consumer_group="pricing-service"):
        handle(ev)
        ev.ack()
```

## Errors

`catasql.Error` subclasses `psycopg.Error`. `exc.sqlstate` holds the SQLSTATE and `exc.catasql_code` the CataSQL code (for example `"CQ001"`). Rule rejections raise `catasql.RuleRejected`, with `.rule` and `.ruleset_version`.
