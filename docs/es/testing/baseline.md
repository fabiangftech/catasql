# Línea base de benchmarks (v0.1 paso 9)

La primera medición de catasqld, junto a un PostgreSQL 16 estándar en la misma máquina y el mismo disco. **Es una línea base de ingeniería, no una afirmación:** CataSQL aún no tiene release, y estos números existen para encontrar qué arreglar primero.

Datos crudos: `benchmarks/reports/2026-12-04-2553f4a.json`. Para reproducir: `make -C infra all STACK=bench TTL_MINUTES=150` ([Infraestructura](/es/infra/)).

## Configuración

| | |
|---|---|
| Servidor | `i4i.2xlarge`: Xeon Platinum 8375C, 8 vCPU, 61 GiB; NVMe local (instance store), ext4 `noatime`; kernel 7.0 (Ubuntu 24.04) |
| Latencia de fsync | 33 µs (`fdatasync`, `pg_test_fsync` sobre el mismo disco) |
| Generador de carga | `c7i.2xlarge` (8 vCPU) en la misma subnet |
| catasqld | commit `2553f4a`, build release, rustc 1.100.1, valores por defecto: REPEATABLE READ, fsync por grupo de commits |
| PostgreSQL | 16.15 (Ubuntu), `shared_buffers = 8GB`, `synchronous_commit = on`, `wal_sync_method = fdatasync`; el resto por defecto (READ COMMITTED) |
| Herramienta | pgbench 16.15, `-M prepared`, `--max-tries=1000` (reintenta `40001`) |

**Método.** Datos de pgbench a escala 10 (1 M de cuentas), cargados una vez por sistema. Para cada carga y cantidad de clientes: 10 s de calentamiento y luego tres ventanas de 30 s. Las tablas dan la mediana de TPS de las tres ventanas (mínimo y máximo en el JSON). Los percentiles de latencia salen del 5% de las transacciones, muestreadas en las tres ventanas. Las corridas en lazo abierto usan 16 clientes a tasa fija (la mitad de la tasa de catasqld en lazo cerrado con 16 clientes), la misma para ambos sistemas, y cuentan la latencia desde el inicio programado de cada transacción.

**Cargas** (`benchmarks/pgbench/`):

- `select`: una lectura por clave primaria.
- `update`: el simple-update de pgbench. Actualiza y lee una cuenta e inserta en el historial, en una transacción; sin filas calientes.
- `tpcb`: el tpcb-like de pgbench. Además actualiza uno de 100 cajeros y una de 10 sucursales, que son las filas calientes.

El esquema difiere del de `pgbench -i` porque CataSQL necesita una clave primaria en cada tabla y todavía no tiene `timestamp` ni `char(n)`. `pgbench_history` lleva una clave `bigint` aleatoria y no tiene `mtime`. go-tpc (TPC-C) todavía no corre: necesita `numeric`, `timestamp`, `char(n)`, `SELECT … FOR UPDATE`, `IN` con valores de fila y tablas sin clave primaria.

**Correctitud.** Después de todas las corridas, los saldos de cada sistema coinciden exactamente con su historial: cuentas = suma de todos los deltas; cajeros = sucursales = suma de los deltas de `tpcb`. Eso cubre 3,3 M (catasqld) y 8,6 M (PostgreSQL) de transacciones confirmadas, reintentos incluidos. Ninguna transacción falló definitivamente.

## Resultados

Lazo cerrado (los clientes van tan rápido como pueden). Latencia en ms.

| Carga | Clientes | catasqld TPS | PostgreSQL TPS | catasqld p50 / p99 / p99.9 | PostgreSQL p50 / p99 / p99.9 |
|---|---|---|---|---|---|
| select | 1 | 2.737 | 3.613 | 0,37 / 0,73 / 0,81 | 0,25 / 0,58 / 0,67 |
| select | 16 | 53.529 | 105.730 | 0,29 / 0,49 / 0,62 | 0,15 / 0,35 / 0,47 |
| select | 64 | 73.738 | 190.585 | 0,78 / 2,4 / 3,8 | 0,32 / 0,65 / 1,0 |
| update | 1 | 450 | 736 | 2,2 / 3,0 / 3,2 | 1,6 / 2,4 / 2,6 |
| update | 16 | 9.732 | 17.252 | 1,6 / 2,2 / 2,7 | 0,85 / 2,0 / 2,5 |
| update | 64 | 14.082 | 32.095 | 4,5 / 7,1 / 9,5 | 1,9 / 3,9 / 5,4 |

`tpcb`, la carga con filas calientes. Reintentadas = porcentaje de transacciones que recibieron `40001` al menos una vez.

| Clientes | catasqld (REPEATABLE READ) | PostgreSQL REPEATABLE READ | PostgreSQL READ COMMITTED |
|---|---|---|---|
| 1 | 314 TPS, p99 4,1 ms | 456 TPS, p99 3,3 ms | 467 TPS, p99 3,4 ms |
| 16 | 2.923 TPS, p99 26 ms, 54% reintentadas | 5.627 TPS, p99 16 ms, 49% reintentadas | 9.498 TPS, p99 4,0 ms |
| 64 | 1.472 TPS, p99 264 ms, 78% reintentadas | 3.847 TPS, p99 108 ms, 74% reintentadas | 12.478 TPS, p99 28 ms |

Lazo abierto, 16 clientes a tasa fija:

| Carga | Tasa | catasqld p50 / p99 / p99.9 / máx | PostgreSQL p50 / p99 / p99.9 / máx |
|---|---|---|---|
| select | 26.764/s | 0,43 / 1,6 / 2,5 / 5,3 | 0,24 / 0,53 / 1,1 / 4,4 |
| update | 4.866/s | 1,5 / 7,5 / **541** / 629 | 0,81 / 2,7 / 4,6 / 7,6 |

## Hallazgos

1. **Pausas de escritura de 300–600 ms.** Son raras, pero aparecen en todas las cargas de escritura: el máximo de `update` es 308 ms (16 clientes) y 350 ms (64). A tasa fija, el p99.9 es 541 ms frente a 4,6 ms de PostgreSQL. Algo bloquea todos los commits durante cientos de milisegundos cada tanto. Sospechosos: un flush de memtable o una compactación de fjall, o una rotación del journal, en el camino del commit. **Es lo primero que hay que arreglar.**
2. **El rendimiento escala peor con los clientes.** Frente a PostgreSQL, catasqld pasa del 76% (1 cliente) al 39% (64 clientes) en lecturas, y del 61% al 44% en escrituras. Hay que perfilar bajo carga. Candidatos: el costo de transacción y planificación por sentencia, los locks del ejecutor y del protocolo, y el hilo único del secuenciador.
3. **Sobrecosto por sentencia.** Unos 0,1 ms más que PostgreSQL por lectura puntual con un cliente (p50 0,37 contra 0,25 ms). Se acumula en transacciones de varias sentencias: `update` tiene 5 viajes de ida y vuelta.
4. **Filas calientes: con el mismo nivel de aislamiento, la concurrencia optimista queda unas 2× atrás, no 8×.** PostgreSQL en READ COMMITTED encola a los escritores con locks de fila y sigue escalando. En REPEATABLE READ también aborta con `40001`, y pierde tanto rendimiento como catasqld (ambos reintentan ~75% con 64 clientes). La pérdida extra de catasqld viene de fallar en el COMMIT, después de todo el trabajo, mientras que PostgreSQL falla en el `UPDATE` en conflicto. Esperar, o fallar antes, ante un conflicto escritura-escritura que el secuenciador ya conoce cerraría parte de la brecha. READ COMMITTED, que catasqld no tiene, es la palanca más grande para este tipo de carga.
5. **El group commit funciona.** Con un cliente, una transacción de escritura está limitada por sus 5 viajes por la red, no por el fsync (33 µs). Con 64 clientes, 14 mil transacciones de escritura por segundo comparten muchos menos fsyncs.

Los objetivos del RFC 0001 §5 siguen siendo hipótesis; este reporte fija el punto de partida para comparar las próximas corridas, siempre con los mismos tipos de instancia.
