# Drivers — TypeScript / Node.js

| | |
|---|---|
| Folder | `drivers/typescript` |
| Package | `@catasql/client` (ESM + CJS, bundled `.d.ts`) |
| Delegate | `pg` (node-postgres) + `pg-pool` |
| Runtime | Node 20+ (Bun/Deno best-effort) |

## Layout

```text
drivers/typescript/
├── package.json
├── src/
│   ├── client.ts         # CataClient: wraps pg.Pool
│   ├── subscription.ts   # AsyncIterable<CataEvent>, credit flow
│   ├── stream/           # copy-both frame codec
│   ├── errors.ts         # CataError with sqlstate + catasql code
│   └── types.ts
├── test/                 # vitest + testcontainers
└── conformance/          # runner for tests/conformance
```

## Usage

```ts
import { CataClient } from '@catasql/client';

const client = new CataClient({ connectionString: process.env.CATASQL_URL });

await client.query('UPDATE products SET price = $1 WHERE sku = $2', [459990, 'SKU-100']);
await client.publish('price_events', { key: 'SKU-100', payload: { event_type: 'PriceChanged' } });

const discount = await client.evaluate<number>('pricing_rules', {
  price: 15000, cost: 10000, category: 'electronics', customer_tier: 'PREMIUM',
});
```

### Subscribe (async iterator, backpressure built in)

```ts
const ac = new AbortController();

for await (const ev of client.subscribe('pricing_subscription', {
  consumerGroup: 'pricing-service', maxInFlight: 100, signal: ac.signal,
})) {
  await client.transaction(async (tx) => {
    await tx.query('UPDATE inventory.stock SET quantity = quantity - $1 WHERE product_id = $2',
                   [ev.payload.quantity, ev.payload.product_id]);
    await tx.ack(ev);            // committed atomically with the UPDATE
  });
}
```

The loop pulls events. The wrapper grants credit only when the consumer asks for the next item, so a slow handler never makes memory grow without bound.

## Errors

```ts
try { … } catch (e) {
  if (e instanceof CataError && e.catasqlCode === 'CQ011') { /* rejoin */ }
}
```
