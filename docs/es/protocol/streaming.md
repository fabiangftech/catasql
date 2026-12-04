# Protocolo — Extensión de streaming de CataSQL (v1)

> Estado: borrador. Sigue el patrón de la replicación lógica de PostgreSQL: un comando SQL cambia la conexión a modo **copy-both**, y luego ambos lados intercambian frames `CopyData`. Implementación: `crates/protocol/src/streaming/`.

## Negociación

El cliente envía `catasql.protocol_version=1` en el `StartupMessage`. El servidor responde con `ParameterStatus(catasql_protocol_version, 1)`. Si el servidor no soporta la extensión, el wrapper recurre al **modo cursor** (ver [Protocolo](/es/protocol/)).

## Apertura de un stream

```sql
STREAM SUBSCRIPTION pricing_subscription
WITH (consumer_group = 'pricing-service', initial_credit = 500, ack_mode = 'individual');
```

El servidor responde con `CopyBothResponse`. Desde ese momento la conexión queda **dedicada** al stream: los wrappers deben abrirla fuera del pool de conexiones transaccionales.

## Formato de los frames

Todo payload de `CopyData` comienza con un tipo de frame de 1 byte. Los enteros son big-endian.

### Servidor → cliente

| Tipo | Nombre | Cuerpo |
|---|---|---|
| `A` | Assignment | `generation:i64, member_epoch:i32, n:i16, partitions:[i32]` |
| `E` | Event | `partition:i32, offset:i64, commit_ts:i64, attempt:i16, key_len:i32, key, headers_len:i32, headers(json), payload_len:i32, payload` |
| `B` | Batch | `n:i32, E-bodies` (agrupación opcional en lotes) |
| `R` | Revoke | `n:i16, partitions:[i32]` (dejar de procesar; los mensajes sin ACK se vuelven a entregar en otro consumidor) |
| `K` | Keepalive | `server_ts:i64, reply_requested:u8` |
| `X` | Error | SQLSTATE + mensaje (luego el stream se cierra) |

### Cliente → servidor

| Tipo | Nombre | Cuerpo |
|---|---|---|
| `C` | Credit | `n:i32`, la cantidad de eventos adicionales que el cliente puede aceptar |
| `a` | Ack | `generation:i64, partition:i32, offset:i64` (individual), o `cumulative:u8 = 1` |
| `n` | Nack | `generation:i64, partition:i32, offset:i64, retry_after_ms:i32` |
| `t` | Term | `generation:i64, partition:i32, offset:i64, reason` (enviar directo a la DLQ) |
| `k` | Keepalive reply | `client_ts:i64` |

## Control de flujo

```mermaid
sequenceDiagram
    autonumber
    participant C as Wrapper del cliente
    participant S as Servidor
    C->>S: STREAM SUBSCRIPTION … (initial_credit=3)
    S-->>C: CopyBothResponse
    S-->>C: A (generation 12, partitions [0,1])
    S-->>C: E p0@120
    S-->>C: E p0@121
    S-->>C: E p1@40
    Note over S: crédito = 0 → el servidor se pausa (sin buffering ilimitado)
    C->>S: a p0@120
    C->>S: C +2
    S-->>C: E p0@122
    S-->>C: E p1@41
    S-->>C: R [1] (rebalanceo)
    C->>S: a p1@40 (generation 12, sigue válida hasta que termine el revoke)
    C->>S: CopyDone
    S-->>C: CommandComplete, ReadyForQuery
```

**Reglas:**

- El servidor nunca envía más eventos que el crédito pendiente, y además respeta `max_pending_bytes`.
- Los eventos sin ACK se vuelven a entregar después de `ack_wait`, o después de un rebalanceo.
- Los ACK que llevan una `generation` obsoleta se rechazan con un frame `X` (`CQ011`).

## ACK transaccional desde el stream

Un ACK del stream es un commit independiente y durable del offset (agrupado con group commit). Para hacer el ACK **de forma atómica junto con escrituras de negocio**, la aplicación usa una segunda conexión regular:

```sql
BEGIN;
UPDATE … ;
ACK EVENT FROM price_events GROUP 'pricing-service' PARTITION 0 OFFSET 120;
COMMIT;
```

y el wrapper marca ese evento como procesado localmente. El servidor ignora un ACK duplicado posterior del stream para el mismo offset.

## Versionado

- `catasql_protocol_version` es un entero. Los nuevos tipos de frame solo se agregan en versiones nuevas. Los tipos de frame desconocidos cierran el stream con `08P01 protocol_violation`.
- Todo wrapper de driver debe pasar el corpus de conformidad compartido en `tests/conformance/streaming/`.
