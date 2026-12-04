// Stock node-postgres against catasqld: the step-4b driver smoke test.
//
// Usage: npm ci && CATASQL_URL=postgresql://catasql:pencil@127.0.0.1:5432/catasql node smoke.mjs
import assert from "node:assert/strict";
import pg from "pg";

const url = process.env.CATASQL_URL ?? "postgresql://catasql:pencil@127.0.0.1:5432/catasql";
const client = new pg.Client({ connectionString: url });
await client.connect();
try {
  assert.equal((await client.query("SELECT 1 AS one")).rows[0].one, 1);
  assert.match((await client.query("SELECT version()")).rows[0].version, /CataSQL/);

  await client.query(
    "CREATE TABLE node_items (id BIGINT PRIMARY KEY, name TEXT NOT NULL, qty INT, price DOUBLE PRECISION, ok BOOLEAN)",
  );
  // node-postgres sends parameters as text with unspecified types: the
  // server infers them from the target columns.
  const insert = "INSERT INTO node_items VALUES ($1, $2, $3, $4, $5)";
  assert.equal((await client.query(insert, [1, "apple", 10, 1.5, true])).rowCount, 1);
  await client.query(insert, ["2", "pear", null, "Infinity", null]);
  // A named prepared statement, executed twice.
  const named = { name: "by_id", text: "SELECT id, name, qty, price, ok FROM node_items WHERE id = $1" };
  let row = (await client.query({ ...named, values: [1] })).rows[0];
  assert.deepEqual(row, { id: "1", name: "apple", qty: 10, price: 1.5, ok: true });
  row = (await client.query({ ...named, values: [2] })).rows[0];
  assert.deepEqual(row, { id: "2", name: "pear", qty: null, price: Infinity, ok: null });

  await assert.rejects(client.query(insert, [1, "dup", 0, 0, false]), { code: "23505" });

  await client.query("BEGIN");
  await client.query("INSERT INTO node_items (id, name) VALUES ($1, $2)", [3, "kiwi"]);
  await client.query("ROLLBACK");
  assert.equal((await client.query("SELECT id FROM node_items WHERE id = $1", [3])).rowCount, 0);

  console.log("node-postgres ok");
} finally {
  await client.end();
}
