# Especificación — Errores y SQLSTATE

Todo error tiene:

- un **SQLSTATE** (5 caracteres);
- un **nombre** estable;
- un mensaje;
- campos opcionales `detail` y `hint`;
- campos específicos de CataSQL enviados en el `ErrorResponse` (campo `V`: `catasql_code`, más `rule`, `ruleset_version`, `topic`, `partition`, `offset` cuando corresponda).

Los códigos estándar de PostgreSQL se reutilizan siempre que el significado coincida, de modo que los drivers, los ORM y las librerías de reintento funcionan sin cambios. Las condiciones específicas de CataSQL usan la clase **`CQ`**.

## Códigos de PostgreSQL reutilizados

| SQLSTATE | Nombre | Cuándo |
|---|---|---|
| `23502` / `23503` / `23505` / `23514` | not_null / foreign_key / unique / check violation | Restricciones |
| `25006` | read_only_sql_transaction | Escritura dentro de `READ ONLY`, o sobre un objeto `SET READ ONLY` |
| `40001` | serialization_failure | Conflicto OCC. **El cliente puede reintentar.** |
| `40P01` | deadlock_detected | Ciclos de locks explícitos |
| `28000` / `28P01` | invalid_authorization_specification / invalid_password | Login: rol desconocido o `NOLOGIN` (modo trust), SCRAM fallido |
| `0LP01` | invalid_grant_operation | Ciclo de membresías; privilegio que no aplica al objeto |
| `2BP01` | dependent_objects_still_exist | `DROP ROLE` de un rol que es dueño de objetos o tiene privilegios |
| `42501` | insufficient_privilege | Autorización |
| `42939` | reserved_name | `CREATE ROLE public`, `none` o `pg_*` |
| `55006` | object_in_use | `DROP ROLE` del usuario actual o de sesión |
| `42601` | syntax_error | Parser |
| `42P01` / `42703` | undefined_table / undefined_column | Binder |
| `53000` / `53200` | insufficient_resources / out_of_memory | Grupos de recursos |
| `55P03` | lock_not_available | `NOWAIT` |
| `57014` | query_canceled | Timeout o cancelación |
| `0A000` | feature_not_supported | Funcionalidad de PostgreSQL no implementada |

## Clase `CQ` de CataSQL

| SQLSTATE | Nombre | ¿Reintentar? |
|---|---|---|
| `CQ001` | rule_rejected (REJECT en una regla; el detalle incluye regla + versión) | No |
| `CQ002` | assertion_failed (`ASSERT … ELSE REJECT`) | No |
| `CQ003` | version_mismatch (`IF VERSION`) | Releer primero |
| `CQ010` | offset_expired | No (resetear el offset) |
| `CQ011` | stale_assignment (consumidor aislado por fencing) | Volver a unirse al grupo |
| `CQ012` | snapshot_expired (la suscripción debe tomar un nuevo snapshot) | Tomar un nuevo snapshot |
| `CQ013` | event_schema_violation | No |
| `CQ014` | topic_backpressure (productor limitado) | Sí, con backoff |
| `CQ020` | idempotency_key_reused (solicitud distinta) | No |
| `CQ021` | idempotent_replay (aviso informativo: el resultado se reprodujo) | — |
| `CQ030` | non_deterministic_rule | No |
| `CQ031` | rule_cycle | No |
| `CQ032` | rule_budget_exceeded | No |
| `CQ033` | rule_ambiguous_priority | No |
| `CQ034` | wasm_limit_exceeded | No |
| `CQ040` | multi_shard_not_supported | No |
| `CQ041` | consistency_unavailable (no se cumple el límite de desactualización) | Sí |
| `CQ042` | placement_violation (residencia) | No |
| `CQ050` | invalid_workflow_transition | No (reconciliar) |
| `CQ051` | workflow_instance_paused | Después de reanudar |
| `CQ052` | duplicate_workflow_signal (aviso) | — |
| `CQ060` | quota_exceeded / rate_limited | Sí, con backoff |
| `CQ070` | incompatible_schema_version | No |

## Mapeo en los drivers

| Driver | Cómo leer el código de CataSQL |
|---|---|
| JDBC | `SQLException.getSQLState()`; `CataSQLException.getCataCode()` vía `unwrap` |
| TypeScript | `err.code` (SQLSTATE), `err.catasql?.code` |
| Python | `exc.sqlstate`, `exc.diag` / `exc.catasql_code` |
| Go | `*pgconn.PgError.Code`; `catasql.AsError(err).CataCode` |
| Rust | `Error::code()` → `SqlState`, `Error::catasql_code()` |
