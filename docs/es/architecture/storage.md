# Arquitectura — Almacenamiento

## Trait `KvEngine`

```rust
/// crates/storage/src/engine.rs
pub trait KvEngine: Send + Sync + 'static {
    type Snapshot: KvSnapshot;
    fn snapshot(&self) -> Self::Snapshot;
    fn write_batch(&self, batch: WriteBatch, durability: Durability) -> Result<()>;
    fn delete_range(&self, ks: Keyspace, from: &[u8], to: &[u8]) -> Result<()>;
    fn checkpoint(&self, dest: &Path) -> Result<()>; // respaldos / snapshots
}

pub trait KvSnapshot: Send + Sync {
    fn get(&self, ks: Keyspace, key: &[u8]) -> Result<Option<Bytes>>;
    fn scan(&self, ks: Keyspace, range: impl RangeBounds<Vec<u8>>) -> Result<KvIter<'_>>;
    fn scan_rev(&self, ks: Keyspace, range: impl RangeBounds<Vec<u8>>) -> Result<KvIter<'_>>;
}

pub enum Durability { Sync, Buffered }
```

| Backend | Estado | Feature del crate |
|---|---|---|
| **fjall 3.x** | Por defecto (v0.1) | `storage/fjall` |
| `BTreeMap` en memoria | Tests, simulación | `storage/memory` |
| Disco simulado sobre el backend en memoria | DST (pierde los datos no sincronizados ante un crash) | `storage/sim` |
| RocksDB | Alternativa de respaldo, evaluada si fjall no pasa la aceptación | `storage/rocksdb` |

**`lsm-tree` parcheado.** El workspace compila fjall contra una copia de `lsm-tree` 3.1.10 en `vendor/lsmtree` (`[patch.crates-io]` en el `Cargo.toml` raíz), con un solo cambio, marcado "CataSQL patch" en `src/version/super_version.rs`. Cuando fjall rota una memtable, el mantenimiento de versiones descarta super versiones viejas, y una de ellas puede tener la última referencia a una memtable ya escrita a disco. Liberarla recorre un skiplist con todas las escrituras de los últimos 64 MiB, lo que tarda unos 200 ms. El original lo hace con el lock de versiones del árbol tomado, y toda escritura necesita ese lock, así que todos los commits se frenaban en cada rotación. El parche pasa esas versiones a un hilo de fondo, que las libera después de soltar el lock. En las máquinas del benchmark esto bajó la latencia p99.9 de commit a 9.000 updates/s de 332 ms a 5,2 ms. La copia se elimina cuando el cambio llegue al original.

El secuenciador registra cada grupo de commit cuyo `write_batch` tarda 50 ms o más (`catasqld: slow commit: …`), con el estado de fjall en ese momento (`KvEngine::pressure`: journals, write buffer, flushes en cola, memtables selladas y runs de L0 por keyspace).

## Keyspaces y layout de claves

Todas las claves usan una **codificación de tuplas memcomparable**:

- Enteros: big-endian, con el bit de signo invertido.
- Strings y bytes: escapados y terminados con `0x00 0x01`.
- Decimales: normalizados a una codificación que preserva el orden.

`~ts` = `u64::MAX - commit_ts`, de modo que la versión más reciente se ordena primero.

| Tag | Keyspace | Clave | Valor |
|---|---|---|---|
| `t` | `rows` | `t ‖ table_id ‖ pk ‖ ~ts` | fila (header versionado + columnas) o tombstone |
| `i` | `index` | `i ‖ index_id ‖ cols ‖ pk ‖ ~ts` | clave de la fila (no único) |
| `u` | `index` | `u ‖ index_id ‖ cols ‖ ~ts` | clave de la fila (único) |
| `e` | `events` | `e ‖ topic_id ‖ partition:u32 ‖ offset:u64` | envoltorio del evento (`commit_ts`, clave, headers, payload) |
| `o` | `offsets` | `o ‖ group_id ‖ topic_id ‖ partition ‖ ~ts` | offset confirmado + epoch del miembro |
| `p` | `offsets` | `p ‖ group_id ‖ topic_id ‖ partition ‖ offset` | estado de mensajes pendientes/con NACK (attempts, next_delivery_at) |
| `w` | `workflows` | `w ‖ workflow_id ‖ instance_key ‖ ~ts` | estado de la instancia, contexto, versión |
| `k` | `timers` | `k ‖ fire_at ‖ timer_id` | destino del timer (transición de workflow, evento diferido, job, reintento) |
| `d` | `meta` | `d ‖ tenant ‖ scope ‖ idem_key` | huella + resultado almacenado + expiración |
| `c` | `changes` | `c ‖ commit_ts ‖ seq` | registro de cambio (CDC, historial, causalidad) |
| `a` | `audit` | `a ‖ commit_ts ‖ seq` | registro de auditoría |
| `m` | `meta` | `m ‖ name ‖ …` | catálogo, `next_offset[t,p]`, `last_commit_ts`, `gc_watermark`, versiones de esquema |

> Las columnas de un índice se codifican como un byte marcador (`0x01` valor, `0x02` NULL, así los NULL quedan al final como en PostgreSQL) más el valor. Como los NULL son distintos entre sí, una entrada de índice único que contiene un NULL usa el layout no único (con la clave de la fila al final), de modo que nunca choca con otra entrada. Cada entrada guarda la clave de la fila a la que apunta, así que una búsqueda es un prefix scan seguido de un get de la fila.

> Los eventos son append-only, por lo que sus claves **no** llevan `~ts`. Su visibilidad proviene del `commit_ts` en el valor más el watermark `visible_ts` del secuenciador.

### Ejemplo

```text
UPDATE products SET price = 459990 WHERE sku = 'SKU-100'   -- hace commit en ts=1042
+ una regla AFTER publica PriceChanged en price_events (partición 7)

t|products(12)|<uuid…>|~1042           → {sku:'SKU-100', price:459990, …}
u|idx_products_sku(31)|'SKU-100'|~1042 → <uuid…>           (solo si cambiaron columnas indexadas)
e|price_events(5)|7|15483              → {commit_ts:1042, key:'SKU-100', payload:{…}}
m|next_offset|5|7                      → 15484
c|1042|0                               → {table:12, op:UPDATE, old:{…}, new:{…}, rules:[pricing_rules@2]}
```

## Formato de fila

```text
RowHeader { schema_version: u32, flags: u8 (tombstone|has_toast), null_bitmap }
Columns   [ fixed-width section | var-len offsets | var-len data ]
```

- `schema_version` permite `ALTER TABLE ADD COLUMN` en línea: las filas más antiguas se actualizan de forma perezosa al leerlas.
- Los valores mayores a 8 KB van a un keyspace separado: `x ‖ table_id ‖ pk ‖ ~ts ‖ chunk`.

## Retención y compactación

| Datos | Mecanismo |
|---|---|
| Versiones antiguas de filas | GC bajo `gc_watermark` (ver [Transacciones](/es/architecture/transactions.md)) |
| Retención de topics | `delete_range(e‖topic‖p‖0 .. e‖topic‖p‖low_offset)`, que es un range tombstone y resulta barato en un LSM |
| Historial (`ENABLE TEMPORAL HISTORY`) | Las versiones se conservan hasta `HISTORY RETENTION`. El GC las omite. |
| Tablas con TTL | El scheduler recorre el índice de `ttl_column`. Cada expiración es una transacción (delete + evento `AFTER EXPIRE`). |
| Claves de idempotencia | Expiran después de `idempotency_ttl` |

## Niveles de almacenamiento (v0.7+)

```mermaid
flowchart LR
    HOT[Caliente: NVMe + block cache] -->|antigüedad > hot| WARM[Tibio: SSTs comprimidos con zstd]
    WARM -->|antigüedad > warm| COLD[Frío: segmentos sellados en S3]
    COLD -.->|read-through, nunca autoritativo para commits recientes| HOT
```

Los objetos del nivel frío son segmentos inmutables y sellados, más un manifiesto. Una política nunca elimina datos de forma silenciosa: cada movimiento queda registrado en `system.storage`.
