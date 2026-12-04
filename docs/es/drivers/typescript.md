# Drivers — TypeScript / Node.js

| | |
|---|---|
| Carpeta | `drivers/typescript` |
| Paquete | `@catasql/client` (ESM + CJS, `.d.ts` incluidos) |
| Delegado | `pg` (node-postgres) + `pg-pool` |
| Runtime | Node 20+ (Bun/Deno en la medida de lo posible) |

## Estructura

```text
drivers/typescript/
├── package.json
├── src/
│   ├── client.ts         # CataClient: envuelve pg.Pool
│   ├── subscription.ts   # AsyncIterable<CataEvent>, flujo de créditos
│   ├── stream/           # codec de frames copy-both
│   ├── errors.ts         # CataError con sqlstate + código catasql
│   └── types.ts
├── test/                 # vitest + testcontainers
└── conformance/          # runner de tests/conformance
```

## Uso

```ts
import { CataClient } from '@catasql/client';

const client = new CataClient({ connectionString: process.env.CATASQL_URL });

await client.query('UPDATE products SET price = $1 WHERE sku = $2', [459990, 'SKU-100']);
await client.publish('price_events', { key: 'SKU-100', payload: { event_type: 'PriceChanged' } });

const discount = await client.evaluate<number>('pricing_rules', {
  price: 15000, cost: 10000, category: 'electronics', customer_tier: 'PREMIUM',
});
```

### Suscripción (iterador asíncrono, backpressure incorporado)

```ts
const ac = new AbortController();

for await (const ev of client.subscribe('pricing_subscription', {
  consumerGroup: 'pricing-service', maxInFlight: 100, signal: ac.signal,
})) {
  await client.transaction(async (tx) => {
    await tx.query('UPDATE inventory.stock SET quantity = quantity - $1 WHERE product_id = $2',
                   [ev.payload.quantity, ev.payload.product_id]);
    await tx.ack(ev);            // se confirma atómicamente junto con el UPDATE
  });
}
```

El loop extrae los eventos. El wrapper otorga créditos solo cuando el consumidor pide el siguiente elemento, de modo que un handler lento nunca hace crecer la memoria sin límite.

## Errores

```ts
try { … } catch (e) {
  if (e instanceof CataError && e.catasqlCode === 'CQ011') { /* volver a unirse */ }
}
```
