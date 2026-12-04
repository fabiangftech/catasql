# CataDB — Especificación funcional y dialecto CataSQL

> **Store. Decide. React. Scale.**
>
> Base de datos relacional, reactiva y orientada a eventos, con motor de reglas de negocio integrado, desarrollada en Rust.

**Estado:** propuesta de diseño (RFC preliminar)  
**Versión del documento:** 0.1  
**Alcance:** 94 grupos de funcionalidades, ejemplos SQL, arquitectura, garantías, rendimiento y roadmap.

## Índice

- [1. Visión y principios](#1-visión-y-principios)
- [2. Arquitectura](#2-arquitectura)
- [3. Catálogo de funcionalidades SQL](#3-catálogo-de-funcionalidades-sql)
  - [I. Motor relacional](#i-motor-relacional)
  - [II. Transacciones y concurrencia](#ii-transacciones-y-concurrencia)
  - [III. Motor de eventos](#iii-motor-de-eventos)
  - [IV. Motor de reglas](#iv-motor-de-reglas)
  - [V. Temporalidad e historial](#v-temporalidad-e-historial)
  - [VI. Simulación y branching](#vi-simulación-y-branching)
  - [VII. Procesamiento distribuido y grandes volúmenes](#vii-procesamiento-distribuido-y-grandes-volúmenes)
  - [VIII. Almacenamiento](#viii-almacenamiento)
  - [IX. Documentos y búsqueda](#ix-documentos-y-búsqueda)
  - [X. Planificación](#x-planificación)
  - [XI. Workflows](#xi-workflows)
  - [XII. Integraciones](#xii-integraciones)
  - [XIII. Funciones](#xiii-funciones)
  - [XIV. Seguridad](#xiv-seguridad)
  - [XV. Resiliencia](#xv-resiliencia)
  - [XVI. Observabilidad y mantenimiento](#xvi-observabilidad-y-mantenimiento)
  - [XVII. Backups y recuperación](#xvii-backups-y-recuperación)
- [4. Garantías y decisiones de diseño](#4-garantías-y-decisiones-de-diseño)
- [5. Rendimiento y escalabilidad](#5-rendimiento-y-escalabilidad)
- [6. Stack y estructura del repositorio](#6-stack-y-estructura-del-repositorio)
- [7. Roadmap](#7-roadmap)
- [8. Criterios de aceptación](#8-criterios-de-aceptación)

## 1. Visión y principios

CataDB no pretende reproducir inmediatamente todas las capacidades de PostgreSQL. Su objetivo es reducir la complejidad de las aplicaciones orientadas a eventos al ofrecer una sola plataforma transaccional para datos relacionales, decisiones y eventos.

### Pilares

| Pilar | Descripción |
|---|---|
| Relational | SQL, índices, restricciones y transacciones ACID. |
| Transactional | Atomicidad entre modificaciones de filas, eventos y confirmaciones de consumo. |
| Reactive | Topics, suscripciones persistentes, filtros SQL y CDC. |
| Rule-native | Reglas tipadas, compiladas, versionadas y explicables. |
| Temporal | Historial, consultas en el tiempo y causalidad. |
| Safe simulation | Ejecución de escenarios y comparación de reglas sin efectos reales. |
| Distributed | Escalamiento de datos, reglas y eventos por shard. |
| Observable | Métricas, trazas, auditoría y diagnóstico mediante SQL. |

**Diferenciación principal:** una transacción puede consumir un evento, ejecutar reglas, modificar registros, publicar nuevos eventos y confirmar el progreso del consumidor como una única operación durable. La composición de estas capacidades es la propuesta de valor; no se afirma que cada capacidad individual sea inédita.

### Convenciones del documento

- El SQL convencional es un objetivo de compatibilidad parcial con PostgreSQL, no una promesa de compatibilidad total.
- CataSQL es un dialecto propuesto. Las extensiones mostradas **no están implementadas ni son comandos que puedan ejecutarse en PostgreSQL**.
- Los bloques son ejemplos independientes y requieren los objetos, roles, datos y permisos de su contexto. Los valores como `:query_embedding` son parámetros del cliente.
- Los ejemplos destructivos (`DROP`, `TRUNCATE`, restauraciones, reset de offsets) ilustran la API: no deben ejecutarse automáticamente en producción.
- Las reglas utilizan valores monetarios DECIMAL; un recargo del 15 % sobre el costo no equivale a un margen bruto del 15 %.
- Los parámetros de cada comando, su gramática formal, códigos de error y compatibilidad deberán congelarse mediante RFC antes de su implementación.

## 2. Arquitectura

```mermaid
flowchart TB
    C[Aplicaciones Java / Rust / Go / TypeScript] --> P[Protocolo PostgreSQL / API streaming]
    P --> Q[Parser SQL / Binder / Planner / Executor]
    Q --> D[Data Engine]
    Q --> R[Rule Engine]
    Q --> E[Event Engine]
    R --> T[Unified Transaction Manager]
    D --> T
    E --> T
    T --> S[Storage Engine / MVCC / Persistencia]
    E --> X[Dispatcher asíncrono]
    X --> A[Consumidores y webhooks]
    S --> H[Replicación por shard / Raft - fase distribuida]
```

### Capas

| Capa | Responsabilidades |
|---|---|
| Network / Protocol | Conexiones, autenticación, PostgreSQL Wire Protocol, streaming, cancelación y límites. |
| SQL | AST, validación semántica, optimización, planificación y ejecución. |
| Catalog | Metadatos transaccionales de tablas, índices, reglas, topics, esquemas y permisos. |
| Rules | Compilación, índices de candidatos, evaluación determinista y trazabilidad. |
| Events | Log durable, particiones, offsets, suscripciones, reintentos y CDC. |
| Transactions | MVCC, aislamiento, detección de conflictos, commit/rollback y recuperación. |
| Storage | Filas, índices, claves de eventos, offsets y metadatos; WAL o persistencia transaccional equivalente. |
| Distribution | Router, metadatos de distribución, elección de líderes, réplica y rebalanceo. |
| Async runtime | Entregas externas, scheduler, workflows, conectores y tareas de mantenimiento. |

### Flujo básico de una transacción

1. Resolver la tabla, los permisos y la política de lectura.
2. Adquirir un snapshot y fijar las versiones de reglas.
3. Preparar las modificaciones y evaluar transformaciones.
4. Validar restricciones y reglas de negocio; detectar conflictos.
5. Preparar índices, eventos y offsets en el mismo conjunto de escritura.
6. Confirmar el conjunto de escritura de forma durable o revertirlo por completo.
7. Exponer los datos confirmados y despertar a los consumidores.
8. Entregar notificaciones externas de forma asíncrona.

## 3. Catálogo de funcionalidades SQL

## I. Motor relacional

### 1. Bases de datos y esquemas

```sql
CREATE DATABASE retail;
CREATE SCHEMA pricing;
CREATE SCHEMA inventory;
ALTER SCHEMA pricing RENAME TO commercial;
DROP SCHEMA inventory;
DROP DATABASE retail;
```

### 2. Creación de tablas y tipos de datos

```sql
CREATE TABLE products (
    id UUID PRIMARY KEY,
    sku VARCHAR(100) UNIQUE NOT NULL,
    description VARCHAR(255) NOT NULL,
    category VARCHAR(100),
    price DECIMAL(18,2) NOT NULL,
    cost DECIMAL(18,2) NOT NULL,
    active BOOLEAN DEFAULT TRUE,
    metadata JSONB,
    created_at TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP,
    CHECK (price >= 0),
    CHECK (cost >= 0)
);

CREATE TABLE inventory.stock (
    product_id UUID PRIMARY KEY REFERENCES products(id),
    quantity BIGINT NOT NULL CHECK (quantity >= 0)
);
```

| Familia | Tipos previstos |
|---|---|
| Numéricos | SMALLINT, INT, BIGINT, DECIMAL, FLOAT, DOUBLE PRECISION |
| Texto | CHAR, VARCHAR, TEXT |
| Lógicos | BOOLEAN |
| Fechas | DATE, TIME, TIMESTAMP, TIMESTAMPTZ, INTERVAL |
| Identificadores | UUID |
| Binarios | BYTEA |
| Documentos y colecciones | JSON, JSONB, ARRAY |
| Especializados | VECTOR(n) |

Soporte progresivo de PRIMARY KEY, UNIQUE, FOREIGN KEY, NOT NULL, CHECK, DEFAULT, columnas generadas y secuencias.

### 3. Modificación de estructuras

```sql
ALTER TABLE products ADD COLUMN currency VARCHAR(3) DEFAULT 'CLP';
ALTER TABLE products ALTER COLUMN price TYPE DECIMAL(20,4);
ALTER TABLE products RENAME COLUMN description TO name;
ALTER TABLE products DROP COLUMN currency;
TRUNCATE TABLE products;
DROP TABLE products;
```

### 4. CRUD, UPSERT, MERGE y RETURNING

```sql
INSERT INTO products (id, sku, description, price, cost)
VALUES (gen_random_uuid(), 'SKU-100', 'Notebook', 499990, 350000);

SELECT * FROM products WHERE price > 100000;
UPDATE products SET price = 459990 WHERE sku = 'SKU-100';
DELETE FROM products WHERE sku = 'SKU-100';

INSERT INTO products (id, sku, description, price, cost)
VALUES (gen_random_uuid(), 'SKU-100', 'Notebook', 459990, 350000)
ON CONFLICT (sku) DO UPDATE SET price = EXCLUDED.price;

UPDATE products SET price = price * 0.90
WHERE category = 'electronics'
RETURNING id, sku, price;

MERGE INTO products p USING incoming_products s
ON p.sku = s.sku
WHEN MATCHED THEN UPDATE SET price = s.price
WHEN NOT MATCHED THEN INSERT (id, sku, description, price, cost)
VALUES (s.id, s.sku, s.description, s.price, s.cost);
```

### 5. Consultas avanzadas

```sql
SELECT p.sku, p.price, i.quantity
FROM products p JOIN inventory.stock i ON p.id = i.product_id
WHERE i.quantity > 0
ORDER BY p.price DESC LIMIT 100 OFFSET 0;

SELECT category, COUNT(*) AS products, AVG(price) AS average_price,
       SUM(price - cost) AS total_gross_profit
FROM products GROUP BY category HAVING COUNT(*) > 10;

SELECT sku, category, price,
       RANK() OVER (PARTITION BY category ORDER BY price DESC) AS ranking
FROM products;

WITH profitable_products AS (
    SELECT * FROM products WHERE price > cost
)
SELECT * FROM profitable_products;

SELECT sku FROM products WHERE active
UNION
SELECT sku FROM archived_products;
```

Se incluyen filtros, ordenamiento, JOINS internos y externos, DISTINCT, subconsultas, EXISTS, expresiones CASE, funciones de agregación, ventanas, CTE y operaciones de conjuntos; los CTE recursivos se incorporarán progresivamente.

### 6. Índices

```sql
CREATE INDEX idx_products_category ON products(category);
CREATE UNIQUE INDEX idx_products_sku ON products(sku);
CREATE INDEX idx_products_active ON products(category, price) WHERE active;
CREATE INDEX idx_products_metadata ON products USING GIN(metadata);
DROP INDEX idx_products_category;
```

B+Tree y Hash inicialmente; GIN, BRIN, Bloom y HNSW en etapas posteriores.

### 7. Vistas y materialización incremental

```sql
CREATE VIEW active_products AS SELECT * FROM products WHERE active;

CREATE MATERIALIZED VIEW category_summary AS
SELECT category, COUNT(*), AVG(price) FROM products GROUP BY category;

REFRESH MATERIALIZED VIEW category_summary;

-- Extensión CataSQL
CREATE MATERIALIZED VIEW realtime_prices
WITH (refresh = 'incremental') AS
SELECT category, AVG(price) FROM products GROUP BY category;
```

Las vistas incrementales mantienen resultados mediante deltas, con garantías de frescura explícitas y soporte progresivo de agregaciones y joins.

## II. Transacciones y concurrencia

### 8. Transacciones ACID y savepoints

```sql
BEGIN;
UPDATE products SET price = 459990 WHERE sku = 'SKU-100';
COMMIT;

BEGIN;
SAVEPOINT before_update;
UPDATE products SET price = 100000;
ROLLBACK TO SAVEPOINT before_update;
COMMIT;
```

### 9. Niveles de aislamiento

```sql
BEGIN ISOLATION LEVEL READ COMMITTED;
COMMIT;

BEGIN ISOLATION LEVEL REPEATABLE READ;
COMMIT;

BEGIN ISOLATION LEVEL SERIALIZABLE;
COMMIT;

BEGIN READ ONLY;
COMMIT;
```

### 10. Lecturas sin bloqueo de filas y consistencia configurable

```sql
SELECT * FROM products
WITH (concurrency = 'mvcc', consistency = 'committed');

SELECT * FROM products WITH (consistency = 'eventual');

SELECT * FROM products
WITH (
    consistency = 'bounded_staleness',
    max_staleness = '100ms',
    fallback = 'leader'
);

ALTER TABLE products SET READ POLICY (
    consistency = 'bounded_staleness',
    max_staleness = '100ms'
);

ALTER TABLE payments.transactions
SET READ POLICY (consistency = 'strong');
```

Lecturas MVCC sobre versiones confirmadas, snapshots estables, réplicas y lecturas históricas. Una lectura eventual nunca equivale a una lectura sucia. Si no se puede cumplir una garantía, se aplica el fallback explícito o se devuelve un error; una política inferior no puede debilitar una transacción estricta sin autorización.

### 11. Bloqueos explícitos

```sql
SELECT * FROM products WHERE sku = 'SKU-100' FOR UPDATE NOWAIT;

SELECT * FROM pending_orders
ORDER BY id LIMIT 100 FOR UPDATE SKIP LOCKED;
```

### 12. Modo solo lectura por database, schema, tabla y partición

```sql
ALTER DATABASE retail SET READ ONLY;
ALTER DATABASE retail SET READ WRITE;

ALTER SCHEMA pricing SET READ ONLY;
ALTER SCHEMA pricing SET READ WRITE;

ALTER TABLE products SET READ ONLY;
ALTER TABLE products SET READ WRITE;

ALTER TABLE sales ALTER PARTITION sales_2025 SET READ ONLY;
```

Propiedad efectiva del catálogo: impide INSERT, UPDATE, DELETE, TRUNCATE y cambios destructivos en los objetos protegidos independientemente de concesiones ordinarias. El cambio debe sincronizarse con transacciones escritoras activas. Solo administradores autorizados pueden revertir la política. Se deben definir explícitamente las excepciones de replicación, mantenimiento y administración.

### 13. Control optimista de concurrencia

```sql
UPDATE products SET price = 459990
WHERE sku = 'SKU-100' IF VERSION = 5;

-- Reintentar la transacción completa, recalculando datos y reglas.
BEGIN WITH (on_conflict = 'retry', max_retries = 3);
UPDATE products SET price = cost * 1.25 WHERE sku = 'SKU-100';
COMMIT;
```

No se reintenta ciegamente una escritura condicionada a una versión obsoleta. La comparación de versión devuelve un conflicto; el reintento automático solo es válido cuando se puede reevaluar toda la transacción sin efectos externos duplicados.

### 14. Idempotencia nativa

```sql
BEGIN WITH IDEMPOTENCY KEY 'order-12345';
INSERT INTO orders (id, total) VALUES ('12345', 459990);
COMMIT;
```

La clave se registra de forma atómica, por tenant y ámbito de operación. Una repetición equivalente recupera el resultado confirmado; una operación diferente con la misma clave produce un conflicto. Deben definirse TTL y retención de las claves.

## III. Motor de eventos

### 15. Topics y particiones

```sql
CREATE TOPIC price_events
WITH (partitions = 32, replicas = 3, retention = '30 days', compression = 'zstd');

ALTER TOPIC price_events SET RETENTION = '90 days';
ALTER TOPIC price_events SET COMPRESSION = 'lz4';
SHOW TOPICS;
DESCRIBE TOPIC price_events;
DROP TOPIC price_events;
```

### 16. Publicación individual y por lotes

```sql
PUBLISH TO price_events
KEY 'SKU-100'
VALUES (
    event_type = 'PriceChanged',
    sku = 'SKU-100',
    old_price = 499990,
    new_price = 459990
);

PUBLISH TO price_events KEY BY sku
SELECT sku, price, CURRENT_TIMESTAMP FROM products WHERE active;
```

### 17. Suscripciones persistentes

```sql
CREATE SUBSCRIPTION pricing_subscription
ON TOPIC price_events
WITH (
    consumer_group = 'pricing-service',
    start_from = 'earliest',
    auto_ack = FALSE
);

SUBSCRIBE TO pricing_subscription;
PAUSE SUBSCRIPTION pricing_subscription;
RESUME SUBSCRIPTION pricing_subscription;
DROP SUBSCRIPTION pricing_subscription;
```

### 18. Filtros SQL sobre eventos

```sql
SUBSCRIBE TO price_events
WHERE event_type = 'PriceChanged' AND new_price < old_price
WITH (consumer_group = 'promotions-service');
```

Los filtros son versionados y la suscripción avanza de manera segura sobre los eventos omitidos.

### 19. Consumo y confirmación

```sql
CONSUME FROM price_events GROUP 'pricing-service' LIMIT 100;

ACK EVENT FROM price_events GROUP 'pricing-service'
PARTITION 3 OFFSET 15482;

NACK EVENT FROM price_events GROUP 'pricing-service'
PARTITION 3 OFFSET 15482 WITH (retry_after = '5 seconds');
```

El progreso es persistente por grupo y partición. El ACK debe pertenecer a la asignación vigente del consumidor; no puede saltar accidentalmente mensajes pendientes. Orden por partición, no orden global.

### 20. Retry y Dead Letter Queue

```sql
ALTER SUBSCRIPTION pricing_subscription
SET RETRY POLICY (
    max_attempts = 5,
    initial_delay = '1 second',
    backoff = 'exponential',
    max_delay = '5 minutes',
    dead_letter_topic = 'failed_price_events'
);

SELECT * FROM TOPIC failed_price_events;

REPLAY FROM TOPIC failed_price_events
WHERE event_type = 'PriceChanged' INTO TOPIC price_events;
```

Los eventos de DLQ conservan ID original, correlación, intentos y motivo del fallo. El replay debe identificar la nueva entrega y conservar su causalidad para permitir deduplicación.

### 21. Consultas SQL sobre topics

```sql
SELECT event_type, COUNT(*) AS total FROM TOPIC price_events
WHERE event_timestamp >= CURRENT_TIMESTAMP - INTERVAL '1 day'
GROUP BY event_type;

SELECT * FROM TOPIC price_events
WHERE partition = 3 AND offset BETWEEN 1000 AND 2000;
```

### 22. Replay histórico y reset de offsets

```sql
ALTER SUBSCRIPTION pricing_subscription RESET OFFSET TO EARLIEST;

ALTER SUBSCRIPTION pricing_subscription RESET OFFSET TO TIMESTAMP
'2026-12-01 00:00:00+00';
```

Requiere permiso de administración y consumidores pausados. No se promete acceso a eventos fuera de la retención.

### 23. Change Data Capture (CDC)

```sql
CREATE STREAM product_changes
ON TABLE products FOR INSERT, UPDATE, DELETE
INTO TOPIC product_change_log
KEY BY sku
WITH (include_old = TRUE, include_new = TRUE);
```

Genera cambios únicamente de transacciones confirmadas, con ID de transacción y esquema de evento explícito. Se debe distinguir CDC de los eventos de dominio publicados por reglas.

### 24. Suscripción SQL con snapshot inicial

```sql
SUBSCRIBE TO (
    SELECT p.sku, p.price, i.quantity
    FROM products p JOIN inventory.stock i ON p.id = i.product_id
    WHERE i.quantity < 10
)
WITH (snapshot = TRUE, durable = TRUE, subscription_name = 'low_stock');
```

Snapshot consistente seguido por deltas sin ventana de pérdida. El checkpoint identifica la posición y la versión del plan; la recuperación utiliza la retención disponible. Si caduca, se exige resnapshot o se informa del error.

### 25. Schema Registry

```sql
CREATE EVENT SCHEMA price_changed VERSION 1 (
    sku VARCHAR(100) NOT NULL,
    old_price DECIMAL(18,2),
    new_price DECIMAL(18,2) NOT NULL,
    event_type TEXT NOT NULL DEFAULT 'PriceChanged'
);

ALTER TOPIC price_events SET EVENT SCHEMA price_changed
WITH (compatibility = 'backward');
```

Esquemas tipados y versionados, políticas de compatibilidad, reglas de evolución y validación antes del commit.

### 26. Transacciones unificadas de datos, reglas, eventos y offsets

```sql
BEGIN;
UPDATE products SET price = 459990 WHERE sku = 'SKU-100';
PUBLISH TO price_events KEY 'SKU-100'
VALUES (event_type = 'PriceChanged', sku = 'SKU-100', new_price = 459990);
COMMIT;
```

```sql
BEGIN EVENT TRANSACTION;
CONSUME FROM order_events GROUP 'inventory-service' INTO event;

UPDATE inventory.stock
SET quantity = quantity - event.quantity
WHERE product_id = event.product_id;

ASSERT ROW_COUNT() = 1 ELSE REJECT 'Product not found';

PUBLISH TO inventory_events KEY event.product_id
VALUES (event_type = 'StockReserved', product_id = event.product_id);

ACK event;
COMMIT;
```

Si falla una restricción (por ejemplo stock negativo) o una regla, todo se revierte, inclusive el ACK. Exactamente una vez significa efectos internos confirmados una vez, por evento y grupo, bajo transacciones y deduplicación correctas. La entrega por red puede repetirse.

## IV. Motor de reglas

### 27. Rule Sets tipados

```sql
CREATE RULESET pricing_rules VERSION 1
INPUT (
    price DECIMAL(18,2),
    cost DECIMAL(18,2),
    category VARCHAR(100),
    customer_tier VARCHAR(50)
)
RETURNS DECIMAL(5,4)
STRATEGY FIRST_MATCH;
```

### 28. Reglas de decisión y prioridades

```sql
CREATE RULE premium_discount IN RULESET pricing_rules
PRIORITY 100 WHEN customer_tier = 'PREMIUM' THEN RETURN 0.15;

CREATE RULE electronics_discount IN RULESET pricing_rules
PRIORITY 50 WHEN category = 'electronics' THEN RETURN 0.10;

CREATE RULE default_discount IN RULESET pricing_rules
PRIORITY 0 WHEN TRUE THEN RETURN 0.00;
```

### 29. Evaluación individual y como expresión SQL

```sql
EVALUATE RULESET pricing_rules
WITH (price = 15000, cost = 10000, category = 'electronics',
      customer_tier = 'PREMIUM');

SELECT sku, price,
       EVALUATE(pricing_rules, price, cost, category, 'PREMIUM') AS discount
FROM products;
```

Estrategias: FIRST_MATCH (prioridad y desempate determinista), ALL_MATCH, COLLECT, MAX_SCORE, CHAIN, PRIORITY y DECISION_TABLE. El tipo de salida debe corresponder a la estrategia.

### 30. Validación de datos

```sql
CREATE RULE minimum_margin
ON TABLE products BEFORE INSERT, UPDATE
WHEN NEW.price <= 0 OR NEW.price * 0.85 < NEW.cost
THEN REJECT 'Minimum gross margin is 15%';
```

La regla garantiza un margen bruto mínimo del 15 % sobre precio positivo. Para productos gratuitos se definiría una política de excepción explícita.

### 31. Transformación

```sql
CREATE RULE normalize_product
ON TABLE products BEFORE INSERT, UPDATE WHEN TRUE
THEN SET NEW.description = TRIM(NEW.description),
         NEW.sku = UPPER(NEW.sku);
```

### 32. Publicación automática de eventos

```sql
CREATE RULE publish_price_change
ON TABLE products AFTER UPDATE
WHEN NEW.price IS DISTINCT FROM OLD.price
THEN PUBLISH TO price_events
WITH (event_type = 'PriceChanged', sku = NEW.sku,
      old_price = OLD.price, new_price = NEW.price);
```

El AFTER se evalúa dentro de la transacción; la entrega del evento es posterior al commit.

### 33. Reglas reactivas a eventos

```sql
CREATE RULE reserve_inventory
ON TOPIC order_events
WHEN event.event_type = 'OrderCreated'
THEN
BEGIN ATOMIC
    UPDATE inventory.stock
    SET quantity = quantity - event.quantity
    WHERE product_id = event.product_id;
    ASSERT ROW_COUNT() = 1 ELSE REJECT 'Product not found';
    PUBLISH TO inventory_events KEY event.product_id
    VALUES (event_type = 'StockReserved', product_id = event.product_id);
END;
```

Cada activación reacciona en una transacción nueva con ACK automático al confirmar. Suscripción y política de errores persistentes; sin llamadas externas dentro de la transacción.

### 34. Reglas temporales

```sql
CREATE RULE christmas_discount IN RULESET pricing_rules
PRIORITY 200
VALID FROM '2026-12-20T00:00:00-03:00'
UNTIL '2026-12-26T00:00:00-03:00'
WHEN category = 'electronics'
THEN RETURN 0.20;
```

La vigencia se resuelve usando el tiempo de evaluación fijado por la transacción.

### 35. Reglas agregadas sobre múltiples filas

```sql
CREATE RULE low_inventory_alert
ON TABLE inventory.stock AFTER UPDATE
WHEN (
    SELECT SUM(quantity) FROM inventory.stock
    WHERE product_id = NEW.product_id
) < 100
THEN PUBLISH TO inventory_alerts
WITH (product_id = NEW.product_id);
```

Invariantes interfilas requieren validación serializable o coordinación equivalente; las alertas de transición deberían distinguir el cruce de umbral de una condición repetida.

### 36. Evaluación masiva de reglas

```sql
EVALUATE RULESET pricing_rules
FOR (SELECT * FROM products WHERE category = 'electronics')
WITH (
    batch_size = 10000,
    parallelism = 16,
    concurrency = 'optimistic',
    on_conflict = 'retry',
    max_retries = 3
);
```

Los lotes limitan el uso de memoria. Si se aplican resultados a las tablas, se define explícitamente el alcance de la atomicidad (por lote o por operación completa).

### 37. Decision Tables e importación

```sql
CREATE DECISION TABLE promotion_matrix
IN RULESET pricing_rules
FROM CSV 'promotions.csv'
WITH (header = TRUE, strategy = 'FIRST_MATCH');
```

Importación de CSV, JSON y tablas SQL con validación, diagnóstico y versionado.

### 38. Versionamiento y activación

```sql
CREATE RULESET pricing_rules VERSION 2 FROM VERSION 1;
ALTER RULESET pricing_rules ACTIVATE VERSION 2;
ALTER RULESET pricing_rules ACTIVATE VERSION 1;
ALTER RULE minimum_margin DISABLE;
ALTER RULE minimum_margin ENABLE;
SHOW RULESETS;
SHOW RULES IN pricing_rules;
```

Versiones publicadas inmutables. La activación es transaccional y se fija una versión por transacción. El rollback de configuración no borra el historial de decisiones.

### 39. Explicabilidad de reglas

```sql
EXPLAIN RULESET pricing_rules
WITH (price = 15000, cost = 10000, category = 'electronics',
      customer_tier = 'PREMIUM');
```

Resultado ilustrativo:

| Rule set | Regla | Prioridad | Resultado |
|---|---|---:|---|
| pricing_rules v1 | premium_discount | 100 | TRUE |
| pricing_rules v1 | electronics_discount | 50 | SKIPPED |
| pricing_rules v1 | default_discount | 0 | SKIPPED |

Decisión: descuento de 15 %. La traza puede incluir entradas autorizadas, predicados, duración, versión e ID de causalidad.

### Diseño interno del motor de reglas

```mermaid
flowchart LR
    A[Rule parser] --> B[AST tipado]
    B --> C[Validación semántica]
    C --> D[Compilación de predicados]
    D --> E[Registry versionado]
    E --> F[Matcher por tabla / evento / columna]
    F --> G[Evaluator]
    G --> H[Acciones transaccionales]
```

- Compilación al crear o activar, no interpretación del texto por registro.
- Índices de reglas candidatas, por tabla, operación, columnas y predicados indexables.
- Funciones puras, límites de memoria/CPU, orden determinista y manejo explícito de NULL.
- Transformaciones, validaciones y acciones posteriores en fases controladas.
- Detección de ciclos y presupuesto de activaciones.
- Evaluación incremental, vectorización y paralelismo por shard cuando sea seguro.
- Algoritmos como RETE solo cuando las correlaciones entre hechos justifiquen la complejidad y el uso de memoria.

## V. Temporalidad e historial

### 40. Time Travel Queries

```sql
SELECT * FROM products
AS OF TIMESTAMP '2026-12-01 10:00:00+00';

SELECT * FROM products AS OF TRANSACTION 150482;
```

### 41. Historial por registro

```sql
SELECT HISTORY FROM products
WHERE sku = 'SKU-100'
BETWEEN TIMESTAMP '2026-11-01'
AND TIMESTAMP '2026-12-01';
```

Incluye valor anterior, nuevo valor, usuario, transacción y versiones de reglas aplicadas, sujeto a permisos e historial disponible.

### 42. Retención histórica

```sql
ALTER TABLE products ENABLE TEMPORAL HISTORY;
ALTER TABLE products SET HISTORY RETENTION = '365 days';
```

La retención de versiones históricas es independiente de la retención de eventos y de la persistencia necesaria para recuperación.

### 43. Causalidad y explicabilidad histórica

```sql
EXPLAIN HISTORY FROM products WHERE sku = 'SKU-100';

EXPLAIN TRANSACTION 150482;

SELECT * FROM system.causality
WHERE correlation_id = 'order-123';
```

Ejemplo de cadena causal: SupplierCostChanged → pricing_rules v2 → Transaction #150482 → actualización de products → PriceChanged. Debe respetar la autorización sobre datos y reglas.

### 44. Restauración de filas

```sql
RESTORE ROWS FROM products
AS OF TIMESTAMP '2026-12-01 00:00:00+00'
WHERE sku = 'SKU-100';
```

La restauración es una nueva transacción, no una reescritura del historial confirmado, y cumple las restricciones vigentes.

## VI. Simulación y branching

### 45. Simulación de transacciones

```sql
BEGIN SIMULATION;
UPDATE products SET price = price * 0.90
WHERE category = 'electronics';
EXPLAIN SIMULATION;
END SIMULATION;
```

Devuelve cambios previstos, reglas ejecutadas, restricciones incumplidas, eventos simulados y métricas de impacto. No modifica registros reales ni publica eventos externos. Los resultados se obtienen sobre un snapshot y no garantizan que una futura ejecución real tenga exactamente los mismos efectos.

### 46. Comparación de versiones de reglas

```sql
COMPARE RULESET pricing_rules VERSION 1 AGAINST VERSION 2
FOR (SELECT * FROM products)
WITH (metrics = 'match_rate,decision_diff');
```

Permite detectar cambios de decisiones, conflictos y diferencias en resultados antes de activar una versión, usando la misma entrada y el mismo snapshot.

### 47. Database branching

```sql
CREATE BRANCH pricing_test FROM DATABASE retail
AS OF CURRENT_TIMESTAMP;

USE BRANCH pricing_test;

UPDATE products SET price = price * 0.80
WHERE category = 'electronics';

COMPARE BRANCH pricing_test AGAINST BRANCH main;

MERGE BRANCH pricing_test INTO main
WITH (on_conflict = 'reject');

DROP BRANCH pricing_test;
```

Aislamiento entre ramas, copy-on-write cuando el almacenamiento lo permita, referencias a snapshots, detección de conflictos y merge validado. Las ramas de prueba no deben enviar webhooks ni utilizar conectores productivos por defecto.

## VII. Procesamiento distribuido y grandes volúmenes

### 48. Sharding por clave

```sql
CREATE TABLE customer_transactions (
    customer_id UUID,
    transaction_id UUID,
    amount DECIMAL(18,2),
    created_at TIMESTAMPTZ,
    PRIMARY KEY (customer_id, transaction_id)
)
DISTRIBUTE BY HASH(customer_id)
WITH (shards = 128, replicas = 3);
```

El router distribuye operaciones por clave. Las restricciones únicas globales requieren coordinación o inclusión de la clave de distribución.

### 49. Particionamiento y ciclo de vida

```sql
CREATE TABLE sales (
    id UUID,
    amount DECIMAL(18,2),
    created_at DATE
) PARTITION BY RANGE(created_at);

CREATE TABLE sales_2026_12
PARTITION OF sales
FOR VALUES FROM ('2026-12-01') TO ('2027-01-01');

ALTER TABLE sales SET AUTO PARTITION (
    interval = '1 month',
    precreate = 3,
    retention = '5 years'
);
```

HASH, RANGE, LIST y subparticiones compuestas; pruning en planificación y ejecución. La retención destructiva es opt-in y debe contemplar backups, auditoría y bloqueo de eliminación.

### 50. Colocalización de datos y eventos

```sql
CREATE TOPIC customer_events
PARTITION BY customer_id
COLOCATE WITH customer_transactions;
```

La misma clave se enruta al mismo grupo de shards. Datos, reglas y eventos de ese ámbito pueden confirmarse localmente. Los cambios de ubicación requieren una migración coordinada y conservan offsets.

### 51. Tablas de referencia replicadas

```sql
CREATE TABLE countries (
    code VARCHAR(3) PRIMARY KEY,
    name TEXT
)
DISTRIBUTE BY REPLICATION;
```

Catálogos pequeños disponibles en múltiples nodos con versión de réplica y política de consistencia.

### 52. Administración y rebalanceo

```sql
SHOW SHARDS;
SHOW REPLICAS;
SHOW CLUSTER NODES;

ALTER CLUSTER ADD NODE 'node-04:5432';

REBALANCE SHARDS
WITH (max_concurrency = 4, throttle = '100 MB/s');
```

Migración de shards, límites de transferencia, health checks, elección de líderes y failover. Las migraciones no deben crear dos líderes capaces de confirmar escrituras simultáneamente.

### 53. Placement y residencia

```sql
ALTER TABLE customer_transactions
SET PLACEMENT POLICY (
    primary_region = 'south-america',
    replicas = 3,
    residency = 'Chile'
);
```

Se valida la disponibilidad de nodos y regiones antes de activar una política. Debe incluir réplicas, backups, logs y otros datos sujetos a residencia.

### 54. Consultas paralelas

```sql
SELECT category, SUM(price) FROM products
GROUP BY category
WITH (parallelism = 16, execution = 'distributed');
```

Paralelismo por shard, operadores vectorizados cuando resulte conveniente, agregación parcial, joins distribuidos y presupuestos de memoria. Las consultas distribuidas deben utilizar snapshots compatibles.

### 55. Carga y exportación masivas

```sql
COPY products FROM '/imports/products.csv'
WITH (FORMAT CSV, HEADER TRUE);

IMPORT INTO products
FROM 's3://retail-data/products/*.parquet'
WITH (
    parallelism = 32,
    batch_size = 100000,
    on_error = 'quarantine',
    error_topic = 'import_errors'
);

EXPORT (SELECT * FROM products)
TO 's3://retail-data/exports/'
WITH (format = 'parquet', compression = 'zstd');
```

Importación por lotes, CSV, JSON y Parquet; validaciones, reanudación por checkpoint e idempotencia. El acceso a archivos y almacenamiento externo requiere autorización. Debe quedar explícito si una carga completa es atómica o confirma lotes por separado.

## VIII. Almacenamiento

### 56. Almacenamiento por temperatura

```sql
ALTER TABLE customer_transactions
SET STORAGE POLICY (
    hot = '7 days',
    warm = '90 days',
    cold = '5 years'
);
```

| Nivel | Tecnología objetivo | Uso |
|---|---|---|
| Hot | NVMe, caché RAM | Operaciones activas |
| Warm | SSD comprimido | Datos consultados con menor frecuencia |
| Cold | Object storage compatible con S3 | Histórico y archivo |

La política no debe eliminar datos silenciosamente ni depender de que el objeto remoto tenga las mismas garantías que un volumen transaccional local.

### 57. Compresión

```sql
ALTER TABLE products SET COMPRESSION = 'zstd';
ALTER TOPIC price_events SET COMPRESSION = 'lz4';
```

Compresión configurable por objeto con métricas de CPU, latencia y tamaño.

### 58. TTL y eventos de expiración

```sql
CREATE TABLE sessions (
    id UUID PRIMARY KEY,
    token TEXT,
    created_at TIMESTAMPTZ
)
WITH (ttl = '24 hours', ttl_column = 'created_at');

ALTER TABLE sessions SET TTL = '48 hours';

CREATE RULE session_expired
ON TABLE sessions AFTER EXPIRE
THEN PUBLISH TO session_events
WITH (session_id = OLD.id);
```

Expiración durable, asíncrona y auditable. El borrado y el evento deben registrarse en la misma transacción; evitar publicar secretos de una sesión.

### 59. Tablas append-only

```sql
CREATE TABLE audit_log (
    id UUID PRIMARY KEY,
    action TEXT,
    payload JSONB,
    created_at TIMESTAMPTZ
)
WITH (append_only = TRUE);
```

Permite INSERT y SELECT; rechaza cambios o eliminaciones ordinarias. Las políticas administrativas de retención deben definirse independientemente; append-only no significa inmutabilidad criptográfica frente a administradores.

### 60. Motores de almacenamiento especializados

```sql
CREATE TABLE analytics_sales (
    product_id UUID,
    quantity BIGINT,
    amount DECIMAL(18,2)
) USING COLUMNAR;

CREATE TABLE event_payloads (
    id UUID PRIMARY KEY,
    payload BYTEA
) USING LSM_TREE;
```

B+Tree o almacenamiento KV transaccional en la primera etapa; LSM para escrituras, append-log para eventos y columnar para análisis como evoluciones. No se promete atomicidad entre motores hasta disponer de una coordinación transaccional verificada.

## IX. Documentos y búsqueda

### 61. JSON y JSONB

```sql
SELECT metadata->>'brand' FROM products
WHERE metadata->>'color' = 'blue';

UPDATE products SET metadata = jsonb_set(metadata, '{color}', '"black"')
WHERE sku = 'SKU-100';
```

Operadores de documentos, consultas de rutas, modificación de campos y posteriormente índices GIN.

### 62. JSON Schema

```sql
CREATE JSON SCHEMA product_metadata VERSION 1
AS '{
  "type": "object",
  "properties": {
    "brand": {"type": "string"},
    "color": {"type": "string"}
  },
  "required": ["brand"]
}';

ALTER TABLE products ALTER COLUMN metadata
SET JSON SCHEMA product_metadata;
```

Validación al escribir, registro de versiones y política de evolución.

### 63. Búsqueda de texto completo

```sql
CREATE INDEX idx_product_search ON products
USING GIN (to_tsvector('spanish', description));

SELECT * FROM products
WHERE to_tsvector('spanish', description)
   @@ plainto_tsquery('spanish', 'notebook gamer');
```

Tokenización, idiomas, ranking y búsqueda por términos.

### 64. Búsqueda vectorial

```sql
CREATE TABLE product_embeddings (
    product_id UUID PRIMARY KEY,
    embedding VECTOR(384)
);

CREATE INDEX idx_embeddings ON product_embeddings
USING HNSW(embedding) WITH (metric = 'cosine');

SELECT product_id FROM product_embeddings
ORDER BY cosine_distance(embedding, :query_embedding)
LIMIT 10;
```

Búsquedas exactas iniciales y ANN posteriormente, con medición de recall, latencia y coste de construcción del índice.

## X. Planificación

### 65. Jobs programados

```sql
CREATE JOB daily_price_update
SCHEDULE '0 2 * * *'
TIMEZONE 'America/Santiago'
AS
    UPDATE products SET price = price * 0.95 WHERE active;
```

Los jobs deben declarar política de ejecuciones perdidas, zona horaria, DST, solapamientos, reintentos y control de duplicados. La operación del ejemplo es ilustrativa: aplicaría una reducción reiterada y necesita límites en producción.

### 66. Eventos programados y entregas diferidas

```sql
SCHEDULE EVENT INTO TOPIC promotion_events
AT TIMESTAMP '2026-12-24 08:00:00-03'
VALUES (event_type = 'ChristmasPromotionStarted');

PUBLISH TO promotion_events
VALUES (event_type = 'PromotionExpired')
DELIVER AFTER INTERVAL '24 hours';
```

Las tareas y temporizadores deben sobrevivir a reinicios. La disponibilidad para entrega se controla sin violar las garantías de orden que configure el topic.

### 67. Administración de jobs

```sql
SHOW JOBS;
SHOW JOB HISTORY daily_price_update;
PAUSE JOB daily_price_update;
RESUME JOB daily_price_update;
RUN JOB daily_price_update;
DROP JOB daily_price_update;
```

## XI. Workflows

### 68. Definición de máquinas de estado y transiciones

El motor ejecuta máquinas de estado durables. Cada instancia fija una versión de workflow, cuenta con contexto tipado y procesa señales de forma transaccional. Una instancia puede durar horas o días: **no mantiene una transacción abierta durante toda su vida**.

```mermaid
stateDiagram-v2
    [*] --> CREATED
    CREATED --> RESERVED: OrderCreated
    RESERVED --> PAID: PaymentConfirmed
    RESERVED --> CANCELLED: PaymentFailed
    RESERVED --> CANCELLED: timeout
    PAID --> SHIPPED: ShipmentConfirmed
    SHIPPED --> [*]
    CANCELLED --> [*]
```

```sql
CREATE WORKFLOW order_processing
VERSION 1
INITIAL STATE 'CREATED'
STATES ('CREATED', 'RESERVED', 'PAID', 'SHIPPED', 'CANCELLED')
FINAL STATES ('SHIPPED', 'CANCELLED')
CONTEXT (
    order_id TEXT,
    product_id UUID,
    quantity BIGINT,
    total DECIMAL(18,2)
)
WITH (persistent = TRUE, timeout = '24 hours');
```

#### Transición con SQL, validación y publicación atómica

```sql
CREATE TRANSITION reserve_stock
IN WORKFLOW order_processing
FROM 'CREATED' TO 'RESERVED'
ON EVENT 'OrderCreated'
WHEN context.quantity > 0
THEN
BEGIN ATOMIC
    UPDATE inventory.stock
    SET quantity = quantity - context.quantity
    WHERE product_id = context.product_id
      AND quantity >= context.quantity;

    ASSERT ROW_COUNT() = 1 ELSE REJECT 'Insufficient stock';

    PUBLISH TO payment_events KEY context.order_id
    VALUES (event_type = 'PaymentRequested',
            order_id = context.order_id,
            amount = context.total);
END;
```

#### Confirmación de pago

```sql
CREATE TRANSITION confirm_payment
IN WORKFLOW order_processing
FROM 'RESERVED' TO 'PAID'
ON EVENT 'PaymentConfirmed'
WHEN event.amount = context.total
THEN
BEGIN ATOMIC
    UPDATE orders SET status = 'PAID'
    WHERE id = context.order_id;

    ASSERT ROW_COUNT() = 1 ELSE REJECT 'Order not found';

    PUBLISH TO shipping_events KEY context.order_id
    VALUES (event_type = 'ShippingRequested', order_id = context.order_id);
END;
```

#### Confirmación de envío

```sql
CREATE TRANSITION confirm_shipment
IN WORKFLOW order_processing
FROM 'PAID' TO 'SHIPPED'
ON EVENT 'ShipmentConfirmed'
THEN
    UPDATE orders SET status = 'SHIPPED'
    WHERE id = context.order_id;
```

#### Integración con motor de reglas

```sql
CREATE RULESET order_validation VERSION 1
INPUT (quantity BIGINT, total DECIMAL(18,2))
RETURNS BOOLEAN STRATEGY FIRST_MATCH;

CREATE RULE valid_order IN RULESET order_validation
PRIORITY 100 WHEN quantity > 0 AND total >= 0 THEN RETURN TRUE;

CREATE RULE invalid_order IN RULESET order_validation
PRIORITY 0 WHEN TRUE THEN RETURN FALSE;
```

La transición reserve_stock anterior podría sustituir su condición por:

```sql
WHEN EVALUATE(order_validation, context.quantity, context.total) = TRUE
```

No se deben registrar dos transiciones indistinguibles para el mismo estado y evento sin prioridades o reglas de resolución. Las condiciones de seguridad se vuelven a validar al confirmar.

### 69. Instancias, señales, suscripciones y operación

#### Iniciar una instancia

```sql
START WORKFLOW order_processing
KEY 'order-123'
WITH (
    order_id = '123',
    product_id = 'a0000000-0000-0000-0000-000000000100',
    quantity = 2,
    total = 459990
);
```

La clave de instancia es única dentro del workflow y tenant; iniciar otra vez con la misma clave y contexto debe ser idempotente.

#### Señales explícitas

```sql
SIGNAL WORKFLOW order_processing KEY 'order-123'
EVENT 'OrderCreated' WITH (event_id = 'order-created-123');

SIGNAL WORKFLOW order_processing KEY 'order-123'
EVENT 'PaymentConfirmed'
WITH (event_id = 'payment-confirmed-456',
      payment_id = 'PAY-456', amount = 459990);

SIGNAL WORKFLOW order_processing KEY 'order-123'
EVENT 'ShipmentConfirmed'
WITH (event_id = 'shipment-confirmed-789');
```

#### Suscripciones automáticas

```sql
CREATE WORKFLOW SUBSCRIPTION payment_listener
ON TOPIC payment_events
WHERE event_type IN ('PaymentConfirmed', 'PaymentFailed')
ROUTE TO WORKFLOW order_processing
KEY BY CONCAT('order-', event.order_id);

CREATE WORKFLOW SUBSCRIPTION shipping_listener
ON TOPIC shipping_events
WHERE event_type = 'ShipmentConfirmed'
ROUTE TO WORKFLOW order_processing
KEY BY CONCAT('order-', event.order_id);
```

El filtro evita que solicitudes generadas por el workflow se interpreten como confirmaciones externas. Un evento desconocido, duplicado, prematuro o tardío se maneja con políticas explícitas.

#### Administración, historial y diagnóstico

```sql
SHOW WORKFLOWS;
DESCRIBE WORKFLOW order_processing;
SHOW WORKFLOW INSTANCES OF order_processing;
SHOW WORKFLOW HISTORY OF order_processing KEY 'order-123';

PAUSE WORKFLOW INSTANCE order_processing KEY 'order-123';
RESUME WORKFLOW INSTANCE order_processing KEY 'order-123';

RETRY WORKFLOW INSTANCE order_processing KEY 'order-123';

EXPLAIN WORKFLOW order_processing;
```

#### Versiones de workflows

```sql
CREATE WORKFLOW order_processing VERSION 2 FROM VERSION 1;
ALTER WORKFLOW order_processing ACTIVATE VERSION 2;

MIGRATE WORKFLOW INSTANCE order_processing KEY 'order-123'
TO VERSION 2 WITH (validate_state = TRUE);
```

Nuevas instancias utilizan la versión activa; las existentes conservan su versión, salvo migración explícita validada del estado y contexto.

### 70. Compensaciones, temporizadores, errores y Saga

#### Compensación por fallo de pago

```sql
CREATE TRANSITION cancel_order
IN WORKFLOW order_processing
FROM 'RESERVED' TO 'CANCELLED'
ON EVENT 'PaymentFailed'
THEN
BEGIN ATOMIC
    UPDATE inventory.stock
    SET quantity = quantity + context.quantity
    WHERE product_id = context.product_id;

    ASSERT ROW_COUNT() = 1 ELSE REJECT 'Product not found';

    UPDATE orders SET status = 'CANCELLED'
    WHERE id = context.order_id;

    PUBLISH TO order_events KEY context.order_id
    VALUES (event_type = 'OrderCancelled', order_id = context.order_id);
END;
```

#### Timeout durable de pago

```sql
CREATE TRANSITION payment_timeout
IN WORKFLOW order_processing
FROM 'RESERVED' TO 'CANCELLED'
AFTER INTERVAL '30 minutes'
THEN EXECUTE TRANSITION ACTION cancel_order;
```

Se crea un temporizador al entrar en RESERVED y se cancela al salir. Si el pago y el timeout llegan simultáneamente, solo una transición puede confirmar el estado esperado. La otra se rechaza o enruta a conciliación.

#### Compensaciones reutilizables

```sql
CREATE COMPENSATION release_inventory
IN WORKFLOW order_processing
ON EVENT 'PaymentFailed'
AS
BEGIN ATOMIC
    UPDATE inventory.stock
    SET quantity = quantity + context.quantity
    WHERE product_id = context.product_id;
    PUBLISH TO inventory_events KEY context.order_id
    VALUES (event_type = 'StockReleased', order_id = context.order_id);
END;
```

Alternativa de diseño para encapsular la acción de cancel_order; no registrarla además de la misma liberación como una segunda acción independiente. Una compensación se realiza como nueva transacción y es idempotente respecto de la transición original.

#### Política de reintentos

```sql
ALTER WORKFLOW order_processing
SET RETRY POLICY (
    max_attempts = 5,
    initial_delay = '1 second',
    backoff = 'exponential',
    max_delay = '5 minutes',
    dead_letter_topic = 'workflow_failures'
);

ALTER WORKFLOW order_processing
SET ERROR POLICY (
    on_validation_error = 'reject',
    on_transient_error = 'retry',
    on_exhausted = 'pause_instance'
);
```

#### Garantías del motor de workflows

Cada paso confirma conjuntamente:

1. El evento de entrada o señal y su deduplicación.
2. El estado anterior y el nuevo estado.
3. Los cambios SQL y las reglas ejecutadas.
4. Los eventos de salida.
5. Los temporizadores creados o cancelados.
6. La posición del consumidor y la traza del paso.

La ejecución SQL interna puede ofrecer efectos exactamente una vez. Las llamadas a sistemas de pago, despacho o servicios externos se ejecutan mediante eventos y conectores asíncronos, no dentro de la transacción. Sus respuestas tardías, duplicadas o inciertas requieren reconciliación e idempotencia del receptor.

Las Sagas garantizan progreso y compensación lógica, no una reversión mágica de un pago u otro efecto externo ya confirmado. No se promete una transacción ACID global entre sistemas heterogéneos.

## XII. Integraciones

### 71. Webhooks nativos

```sql
CREATE WEBHOOK price_notification
ON TOPIC price_events
TO 'https://pricing.example.com/events'
WITH (
    method = 'POST',
    timeout = '3 seconds',
    max_retries = 5,
    backoff = 'exponential',
    dead_letter_topic = 'webhook_failures'
);
```

### 72. Administración y seguridad de webhooks

```sql
SHOW WEBHOOKS;
PAUSE WEBHOOK price_notification;
RESUME WEBHOOK price_notification;
SHOW WEBHOOK HISTORY price_notification;
```

Los webhooks se ejecutan tras el commit con entrega al menos una vez, timeouts, idempotency keys, credenciales protegidas, destinos autorizados y controles contra SSRF. Un receptor externo debe deduplicar si necesita aplicar sus efectos una sola vez.

### 73. Connectors y CDC externo

```sql
CREATE CONNECTOR kafka_sink
TYPE KAFKA
WITH (
    bootstrap_servers = 'kafka:9092',
    source_topic = 'price_events',
    target_topic = 'retail.prices',
    credentials = SECRET kafka_credentials
);

CREATE CONNECTOR postgres_source
TYPE POSTGRESQL_CDC
WITH (
    connection = SECRET postgres_connection,
    source_table = 'public.products',
    target_topic = 'external_product_events'
);

SHOW CONNECTORS;
PAUSE CONNECTOR kafka_sink;
RESUME CONNECTOR kafka_sink;
```

Mantener checkpoints, resolver cambios de esquema, controlar backpressure y exponer el nivel de entrega de cada conector. Nunca afirmar atomicidad global entre CataDB y Kafka/PostgreSQL sin un protocolo explícito que la garantice.

## XIII. Funciones

### 74. Funciones SQL

```sql
CREATE FUNCTION calculate_margin(price DECIMAL, cost DECIMAL)
RETURNS DECIMAL IMMUTABLE
AS $$
    SELECT (price - cost) / NULLIF(price, 0);
$$ LANGUAGE SQL;

SELECT sku, calculate_margin(price, cost) FROM products;
```

Funciones escalares, agregadas y procedimientos se incorporarían progresivamente. Solo funciones declaradas y verificadas como apropiadas pueden utilizarse en reglas deterministas o índices.

### 75. Funciones WebAssembly

```sql
CREATE FUNCTION calculate_discount(price DECIMAL, customer_tier TEXT)
RETURNS DECIMAL
LANGUAGE WASM
MODULE 'pricing.wasm'
EXPORT 'calculate_discount'
WITH (
    memory_limit = '16 MB',
    fuel_limit = 100000,
    network_access = FALSE
);
```

WASM con sandbox, límites de recursos, ABI explícita, versión de módulo, autorización y sin acceso por defecto a red o filesystem. La determinación de resultados depende también de las funciones importadas.

## XIV. Seguridad

### 76. Usuarios, roles y permisos relacionales

```sql
CREATE ROLE pricing_reader;
CREATE ROLE pricing_writer;

GRANT SELECT ON products TO pricing_reader;
GRANT SELECT, INSERT, UPDATE ON products TO pricing_writer;
REVOKE UPDATE ON products FROM pricing_writer;
```

Autenticación segura, TLS, permisos mínimos, secretos fuera de SQL visible y privilegios diferenciados para administración, lectura y escritura.

### 77. Permisos sobre topics, reglas y workflows

```sql
GRANT PUBLISH ON TOPIC price_events TO pricing_writer;
GRANT SUBSCRIBE ON TOPIC price_events TO pricing_reader;
GRANT EXECUTE ON RULESET pricing_rules TO pricing_writer;
GRANT MANAGE RULESET pricing_rules TO pricing_admin;

GRANT START ON WORKFLOW order_processing TO order_service;
GRANT SIGNAL ON WORKFLOW order_processing TO payment_service;
```

Los datos de eventos, CDC, trazas y snapshots deben aplicar un modelo de acceso coherente con la seguridad de datos; no usar topics como vía para eludir permisos de tablas.

### 78. Row Level Security

```sql
ALTER TABLE products ENABLE ROW LEVEL SECURITY;

CREATE POLICY tenant_isolation ON products
USING (tenant_id = CURRENT_TENANT())
WITH CHECK (tenant_id = CURRENT_TENANT());
```

El ejemplo requiere una columna tenant_id en el esquema. Las políticas deben cubrir lecturas, escrituras, suscripciones y acciones de reglas según el principal efectivo.

### 79. Multi-tenancy

```sql
CREATE TENANT retail_chile
WITH (
    storage_quota = '500 GB',
    max_connections = 500,
    max_tps = 10000
);

SET TENANT retail_chile;
SHOW TENANTS;
```

Aislamiento de catálogo, recursos, claves de idempotencia, topics y configuración. El cambio de tenant requiere autorización explícita.

### 80. Enmascaramiento de datos

```sql
CREATE MASK customer_email ON customers.email
WHEN ROLE IS NOT 'customer_admin'
USING MASK_EMAIL(email);
```

Políticas de enmascaramiento en consultas, resultados y flujos de eventos. Conservar acceso completo únicamente a roles autorizados.

### 81. Auditoría de operaciones

```sql
CREATE AUDIT POLICY financial_audit
ON SCHEMA payments FOR INSERT, UPDATE, DELETE
WITH (include_old = TRUE, include_new = TRUE, retention = '7 years');

SHOW AUDIT HISTORY FOR TABLE payments.transactions;
```

Auditoría de cambios, permisos y configuración; acceso controlado, retención y redacción de secretos.

## XV. Resiliencia

### 82. Rate limiting

```sql
ALTER ROLE reporting_user
SET RATE LIMIT (queries_per_second = 100, burst = 200);
```

Control de carga por usuario, tenant y endpoint, con respuesta explícita cuando se supera una cuota.

### 83. Resource groups y bulkheads

```sql
CREATE RESOURCE GROUP realtime
WITH (cpu_weight = 80, memory_limit = '4 GB', max_concurrency = 500);

CREATE RESOURCE GROUP analytics
WITH (cpu_weight = 20, memory_limit = '8 GB', max_concurrency = 20);

ALTER ROLE pricing_writer SET RESOURCE GROUP realtime;
```

Aislamiento de CPU, memoria, I/O y concurrencia entre OLTP, análisis, procesamiento de eventos y mantenimiento. Cuotas globales y locales.

### 84. Prioridad y timeout de consultas

```sql
SELECT * FROM products WHERE sku = 'SKU-100'
WITH (priority = 'high', timeout = '100ms');
```

Cancelación cooperativa, límites de cola y fairness; evitar que cargas de alta prioridad causen starvation permanente.

### 85. Circuit breakers para dependencias externas

```sql
ALTER CONNECTOR kafka_sink
SET CIRCUIT BREAKER (
    failure_threshold = 50,
    minimum_requests = 20,
    open_duration = '30 seconds'
);
```

El circuito protege integraciones y workers externos. No se debe sustituir un commit durable por una respuesta de éxito cuando el almacenamiento no esté disponible.

### 86. Backpressure y suscripciones resilientes

```sql
ALTER SUBSCRIPTION pricing_subscription
SET FLOW CONTROL (
    max_in_flight = 1000,
    max_pending_bytes = '64 MB',
    backpressure = 'pause'
);
```

Colas acotadas, pausas y reanudación, métricas de lag, límites de retención, protección frente a consumidores lentos. Informar explícitamente si los offsets requeridos ya expiraron.

## XVI. Observabilidad y mantenimiento

### 87. Explain y Explain Analyze

```sql
EXPLAIN SELECT * FROM products WHERE sku = 'SKU-100';

EXPLAIN ANALYZE SELECT * FROM products WHERE price > 100000;
```

Planes, índices elegidos, filas estimadas y reales, I/O, latencia, memoria y costes. EXPLAIN ANALYZE ejecuta la operación cuando corresponda; las modificaciones requieren precauciones o simulación.

### 88. Explain distribuido, reglas y streaming

```sql
EXPLAIN DISTRIBUTED
SELECT category, SUM(price) FROM products GROUP BY category;

EXPLAIN RULESET pricing_rules;
EXPLAIN STREAM product_changes;
EXPLAIN SUBSCRIPTION pricing_subscription;
EXPLAIN WORKFLOW order_processing;
```

Describe fan-out, shards, reglas candidatas, dependencias, filtros, particiones y ruta de ejecución.

### 89. Catálogo y métricas mediante SQL

```sql
SELECT * FROM system.query_metrics;
SELECT * FROM system.rule_metrics;
SELECT * FROM system.consumer_lag;
SELECT * FROM system.transaction_metrics;

SELECT topic, consumer_group, MAX(lag) AS max_lag
FROM system.consumer_lag GROUP BY topic, consumer_group;
```

| Tabla | Función |
|---|---|
| system.nodes | Nodos activos, roles y salud |
| system.shards | Ubicación y estado de shards |
| system.replication | Quórum, líderes y lag |
| system.connections | Sesiones y conexiones |
| system.locks | Bloqueos y conflictos |
| system.transactions | Transacciones activas |
| system.query_metrics | Latencia, throughput y errores SQL |
| system.transaction_metrics | Commit, abortos y reintentos |
| system.rules | Reglas y versiones |
| system.rule_metrics | Candidatas, aciertos y tiempos de evaluación |
| system.topics | Particiones, tamaño y retención |
| system.consumer_lag | Progreso de suscripciones |
| system.storage | Capacidad y uso |
| system.jobs | Ejecuciones y timers |
| system.workflows | Instancias, estados y fallos |
| system.audit | Operaciones auditadas |
| system.causality | Relaciones entre eventos y transacciones |

Exportar OpenTelemetry, métricas p50/p95/p99 y logs estructurados. Evitar etiquetas de alta cardinalidad o exposición de datos sensibles por defecto.

### 90. Mantenimiento y compactación

```sql
ANALYZE products;
VACUUM products;
COMPACT TABLE customer_transactions;
COMPACT TOPIC price_events;
CHECKPOINT;
```

Compactación compatible con snapshots activos, historial y retención. COMPACT TOPIC solo en políticas que lo permitan, respetando grupos y semántica de replay. CHECKPOINT y WAL dependen del backend seleccionado.

### 91. Migraciones online

```sql
ALTER TABLE products ADD COLUMN currency VARCHAR(3) DEFAULT 'CLP'
WITH (migration = 'online');

CREATE INDEX CONCURRENTLY idx_currency ON products(currency);

SHOW SCHEMA MIGRATIONS;
```

Cambios online con versión de esquema, backfill, validación de índices, compatibilidad con consultas y reglas activas, límites de I/O y fases de activación. No prometer ausencia absoluta de bloqueos.

## XVII. Backups y recuperación

### 92. Snapshots

```sql
CREATE SNAPSHOT retail_snapshot OF DATABASE retail;
SHOW SNAPSHOTS;
DROP SNAPSHOT retail_snapshot;
```

Snapshots consistentes y protegidos contra borrado accidental. Deben registrar timestamps, catálogo y posición de commit.

### 93. Backups completos e incrementales

```sql
BACKUP DATABASE retail TO 's3://backups/retail/'
WITH (
    type = 'full',
    compression = 'zstd',
    encryption = SECRET backup_key
);

BACKUP DATABASE retail TO 's3://backups/retail/'
WITH (type = 'incremental');
```

Verificación de integridad, cifrado, manifest, retención, permisos y pruebas de restauración.

### 94. Restauración y Point-in-Time Recovery

```sql
RESTORE DATABASE retail_test FROM 's3://backups/retail/'
AS OF TIMESTAMP '2026-12-01 12:00:00+00';
```

La restauración debe recuperar una versión consistente de tablas, catálogo, índices, reglas, topics, offsets, idempotencia, auditoría, jobs y workflows. Las entregas externas se suspenden por defecto en la base restaurada para no repetir efectos involuntariamente.

## 4. Garantías y decisiones de diseño

### 4.1. Atomicidad unificada

- Datos, índices, metadatos de catálogo, registro de eventos, ACK y estado de workflows comparten un límite transaccional.
- No se entrega un evento de una transacción que no ha confirmado.
- Se confirma con persistencia durable antes de informar éxito al cliente, según la política publicada.
- En caso de caída antes del commit, una transición o regla reactiva puede repetirse. Después del commit, un ACK duplicado no reaplica efectos internos.
- La entrega externa es al menos una vez por defecto; se necesita deduplicación y cooperación del destino para efectos exactamente una vez.

### 4.2. Concurrencia y lecturas

| Caso | Política propuesta |
|---|---|
| Catálogo y dashboards | Eventual o bounded staleness |
| Simulación de pricing | Snapshot de solo lectura |
| Promociones | Snapshot consistente y validación de dependencias |
| Inventario | Escrituras condicionales y control optimista; serializable para invariantes cruzadas |
| Pagos | Nivel de aislamiento estricto y consistencia fuerte |
| Auditoría | Histórico según retención |

MVCC conserva versiones para permitir lecturas ordinarias sin bloquear escrituras de filas. Esto no elimina latches internos, coordinación de escrituras, bloqueos explícitos o conflictos de DDL. El motor debe limitar snapshots antiguos para controlar almacenamiento y mantenimiento.

### 4.3. Reglas y workflows

| Propiedad | Requisito |
|---|---|
| Determinismo | Entradas, versión de regla, snapshot y tiempo de evaluación definidos |
| Orden | Prioridad y desempate estable |
| Efectos | Acciones internas autorizadas y transaccionales |
| Aislamiento | Dependencias e invariantes comprobadas al confirmar |
| Ciclos | Detección estática cuando sea posible y límites dinámicos |
| Recuperación | Checkpoints y temporizadores durables |
| Reintentos | Solo cuando la operación completa pueda repetirse con seguridad |
| Versionamiento | Definiciones activas inmutables e instancias fijadas a versión |
| Compensación | Acciones explícitas, idempotentes, auditadas |
| Explicabilidad | Trazas con correlación y causalidad sin exponer secretos |

### 4.4. Eventos y consistencia distribuida

- Offsets por topic, partición y grupo; orden garantizado dentro de una partición.
- Asignación, lease y fencing para impedir ACK de consumidores obsoletos.
- Retención independiente por topic, con errores explícitos de offset expirado.
- Rebalanceo preserva estado, eventos y posiciones.
- Colocalización para evitar transacciones cross-shard frecuentes.
- Raft puede replicar operaciones por shard; no reemplaza por sí solo un protocolo de transacción entre varios shards.
- En la primera versión distribuida pueden restringirse transacciones multishard hasta contar con coordinación, aislamiento y recuperación verificados.
- Las réplicas no proporcionan automáticamente lecturas fuertes: se necesitan mecanismos de lectura y validación de frescura.

### 4.5. Errores y diagnósticos

Propuesta de familias de errores para SQL tradicional y extensiones:

- Violación de restricción o regla, con identificador y versión.
- Conflicto de concurrencia o serialización; reintento permitido cuando corresponda.
- Tabla o partición en modo solo lectura.
- Offset expirado, inválido o perteneciente a otra asignación.
- Transición de workflow inválida, evento duplicado o instancia pausada.
- Cuota excedida, timeout o falta de recursos.
- Política de consistencia o residencia imposible de cumplir.
- Esquema o versión incompatible.

Los códigos SQLSTATE compatibles y códigos propios se especificarán antes de congelar la API.

## 5. Rendimiento y escalabilidad

### Arquitectura de ejecución

```mermaid
flowchart TB
    LB[Load balancer] --> RT[SQL / Event Router]
    RT --> S1[Shard group A: datos, reglas y eventos]
    RT --> S2[Shard group B: datos, reglas y eventos]
    RT --> S3[Shard group C: datos, reglas y eventos]
    S1 --> R1[Réplicas A]
    S2 --> R2[Réplicas B]
    S3 --> R3[Réplicas C]
```

Se utilizaría un diseño shared-nothing, con capacidad de procesamiento por nodo, replicación por grupo y enrutamiento por clave de negocio. Las reglas se distribuyen a los nodos donde residen los datos; no habrá un servicio global central que evalúe cada fila.

### Optimización de grandes volúmenes

- Estructuras e índices de búsqueda eficientes; evitar full scans innecesarios.
- Partition pruning, índices locales y consultas pushdown.
- Evaluación masiva, operaciones set-based y procesamiento vectorizado donde compense.
- Compilación de reglas y filtrado de candidatos por tabla, operación, columnas y predicados.
- Group commit, lotes, pooling, cachés y límites de memoria.
- Ejecución separada para tareas OLTP, analytics, eventos y mantenimiento.
- Observabilidad de write amplification, compaction, WAL, lag y hot shards.
- Almacenamiento histórico separado por políticas de retención y temperatura.
- Backpressure para productores y consumidores, sin colas ilimitadas.
- Skew detection, rebalanceo y estrategias para claves calientes.

### Modelo ilustrativo de dimensionamiento

Para 5 millones de transacciones concentradas en 8 horas, asumiendo un evento de 1.024 bytes y 20 evaluaciones candidatas de reglas por transacción:

| Métrica | Demanda teórica |
|---|---:|
| TPS promedio | 173,61 |
| TPS peak (factor 5) | 868,06 |
| Evaluaciones de reglas/s en peak | 17.361 |
| Payload de eventos / día | 5,12 GB |
| Payload bruto replicado x3 / día | 15,36 GB |

No incluye índices, datos relacionales, metadatos, auditoría, versiones históricas, copias temporales, compresión ni overhead del protocolo. Fórmula de capacidad: TPS = transacciones / segundos; throughput de eventos = TPS × eventos por transacción × tamaño medio. La distribución de picos y el coste de cada regla necesitan mediciones independientes.

### Metas iniciales de ingeniería (no benchmarks medidos)

| Indicador | Meta orientativa |
|---|---:|
| Transacciones simples | hasta 10.000 TPS/nodo como objetivo a validar |
| Lectura indexada p99 | <10 ms en perfil de carga definido |
| Entrega local de eventos p99 | <20 ms en perfil definido |
| Evaluaciones simples de reglas | >100.000/s por nodo como objetivo |
| Escalamiento de capacidad | múltiples TB mediante sharding |

Cada benchmark debe declarar hardware, disco, RAM, número de clientes, carga, tamaño de registros, índice, número de reglas candidatas, durabilidad, replicación, cache warm/cold y tasas de error. Los objetivos no son garantías de rendimiento.

## 6. Stack y estructura del repositorio

### Stack propuesto

| Componente | Propuesta |
|---|---|
| Lenguaje | Rust |
| Runtime I/O | Tokio |
| Trabajo CPU paralelo | Rayon o pools dedicados |
| Parser SQL | sqlparser-rs, extendido mediante gramática CataSQL |
| Storage MVP | backend KV transaccional intercambiable; evaluar redb u otro backend apropiado |
| Storage futuro | B+Tree / LSM, persistencia, WAL y log de eventos según diseño |
| Ejecución analítica | Apache Arrow y evaluación de Apache DataFusion |
| Consenso | Raft, fase distribuida |
| Compresión | Zstandard / LZ4 |
| UDF | WebAssembly con sandbox |
| Red | PostgreSQL Wire Protocol y API streaming propia |
| Clientes | JDBC, SDK Rust, Go, TypeScript y Python |
| Observabilidad | OpenTelemetry |

Las dependencias son candidatas, no decisiones irrevocables. El motor de almacenamiento inicial debería proporcionar commits fiables en un mismo espacio transaccional. Si el backend serializa escrituras, se mide el límite antes de añadir concurrencia o distribución. No duplicar un WAL si el backend ya proporciona una persistencia transaccional equivalente que cubra todas las garantías requeridas.

### Cargo Workspace

```text
catadb/
├── Cargo.toml
├── crates/
│   ├── cata-core/
│   ├── cata-server/
│   ├── cata-protocol/
│   ├── cata-catalog/
│   ├── cata-sql-parser/
│   ├── cata-query-planner/
│   ├── cata-query-executor/
│   ├── cata-storage/
│   ├── cata-transaction/
│   ├── cata-events/
│   ├── cata-subscriptions/
│   ├── cata-rules/
│   │   └── src/
│   │       ├── compiler/
│   │       ├── matcher/
│   │       ├── evaluator/
│   │       ├── registry/
│   │       └── simulator/
│   ├── cata-temporal/
│   ├── cata-workflows/
│   ├── cata-scheduler/
│   ├── cata-connectors/
│   ├── cata-security/
│   ├── cata-distributed/
│   ├── cata-observability/
│   └── cata-cli/
├── sdk/
├── docs/
│   └── rfcs/
├── examples/
├── benchmarks/
└── tests/
```

Interfaces y traits para separar el gestor transaccional del backend, los evaluadores de reglas del parser y los conectores externos del núcleo. El núcleo permanece pequeño; las capacidades adicionales son módulos activables.

## 7. Roadmap

| Versión objetivo | Alcance | Salida esperada |
|---|---|---|
| v0.1 | Core relacional | Nodo único, DDL, CRUD, PK, índices, SQL limitado, ACID y recuperación |
| v0.2 | Event Engine | Topics, publish transaccional, grupos, ACK, retención, replay |
| v0.3 | Rule Engine | Rule sets tipados, compilación, validación, eventos y versiones |
| v0.4 | Temporal y simulación | Historial, causalidad, simulación, comparación de versiones |
| v0.5 | Distribución | Sharding, colocalización, réplica, Raft, consistencia configurable |
| v0.6 | Workflows e integraciones | State machines, timers, sagas, scheduler, webhooks y conectores |
| v0.7+ | Capacidades avanzadas | Incremental views, branching, vector/JSON, almacenamiento por capas, WASM |
| v1.0 | Producción | Seguridad, autorización, backups, recuperación, observabilidad, migraciones y SDKs |

La seguridad básica y la recuperación se desarrollan desde v0.1, no se postergan hasta producción. Las capacidades avanzadas se incorporan solo después de superar criterios de corrección y escalabilidad. No se fijan fechas ni se afirma que estas versiones ya existan.

### Prioridades de diferenciación

1. Atomicidad entre datos, reglas, eventos y ACK.
2. Rule engine nativo, tipado, compilado y versionado.
3. Suscripciones persistentes y consumidores escalables.
4. Simulación, explicabilidad y causalidad.
5. Lecturas MVCC y consistencia configurable.
6. Workflows durables sobre la misma plataforma.

## 8. Criterios de aceptación

### Pruebas del motor relacional y transaccional

- Una transacción puede crear datos y eventos; rollback no deja efectos visibles.
- Un lector ve solo versiones correspondientes al snapshot elegido.
- Una actualización concurrente incompatible produce conflicto o reintento seguro.
- Las restricciones se validan durante importaciones, reglas, restauraciones y operaciones normales.
- READ ONLY por objeto se aplica también a reglas y escrituras indirectas.
- Se verifica durabilidad con terminación abrupta del proceso y recuperación.

### Pruebas de eventos

- Un evento confirmado puede consumirse tras reiniciar el servidor.
- Una caída antes del commit del consumidor permite reproceso.
- Una caída después del commit no duplica efectos internos.
- ACK fuera de una asignación válida se rechaza.
- Filtros, retención, DLQ, replay y snapshots iniciales no pierden cambios de manera silenciosa.
- Consumers lentos no provocan crecimiento de memoria sin límite.

### Pruebas de reglas y simulación

- Reglas con entradas equivalentes y misma versión producen decisiones deterministas.
- Versionamiento no altera transacciones en curso.
- Ciclos y consumo excesivo de recursos se detienen.
- Una validación fallida revierte datos y eventos.
- Simulación no deja efectos ni entrega notificaciones.
- Ejecución masiva conserva resultados y límites definidos.

### Pruebas de workflows

- Reinicio en cualquier estado conserva contexto, señales, timers e historial.
- Duplicar una señal no repite los efectos internos.
- Un timeout y una señal concurrente no confirman dos transiciones incompatibles.
- Las compensaciones se ejecutan como pasos independientes e idempotentes.
- Señales tardías o resultados externos inciertos se encaminan a conciliación.
- Una versión migrada valida el esquema de contexto y el estado.

### Pruebas distribuidas y no funcionales

- Failover, rebalanceo y pérdida de nodos dentro del modelo de fallos especificado.
- Fencing del líder obsoleto y controles de consistencia en réplicas.
- Validación de políticas de residencia y aislamiento de tenants.
- Pruebas de recuperación de backups con datos, eventos, reglas y workflows consistentes.
- Benchmarks repetibles de lecturas, escrituras, reglas, ingesta y consumo bajo carga.
- Pruebas de latencia p95/p99, errores, presión de disco, memoria y backpressure.
- Pruebas de seguridad de permisos, conectores, WASM y datos en eventos.

---

**Conclusión:** CataDB es una propuesta de Reactive Business Database que une almacenamiento relacional, eventos, decisiones y workflows bajo un núcleo transaccional. El objetivo no es sumar todas las tecnologías existentes en un solo ejecutable, sino ofrecer una semántica coherente, operable y comprobable para arquitecturas orientadas a eventos a gran escala.
