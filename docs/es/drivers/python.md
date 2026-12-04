# Drivers — Python

| | |
|---|---|
| Carpeta | `drivers/python` |
| Paquete | `catasql` (PyPI) |
| Delegado | psycopg 3 (`psycopg[binary]`) |
| Python | 3.10+ |
| API | Síncrona y asíncrona (`catasql.connect`, `catasql.AsyncConnection`), compatible con DB-API 2.0 a través de psycopg |

## Estructura

```text
drivers/python/
├── pyproject.toml
├── catasql/
│   ├── __init__.py
│   ├── connection.py     # Connection / AsyncConnection que envuelven psycopg
│   ├── subscription.py   # generadores (async), flujo de créditos
│   ├── stream/           # codec de frames copy-both
│   └── errors.py
├── tests/                # pytest + testcontainers
└── conformance/
```

## Uso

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

Variante síncrona:

```python
with catasql.connect(dsn) as conn:
    for ev in conn.subscribe("pricing_subscription", consumer_group="pricing-service"):
        handle(ev)
        ev.ack()
```

## Errores

`catasql.Error` es subclase de `psycopg.Error`. `exc.sqlstate` contiene el SQLSTATE y `exc.catasql_code` el código de CataSQL (por ejemplo `"CQ001"`). Los rechazos de reglas lanzan `catasql.RuleRejected`, con `.rule` y `.ruleset_version`.
