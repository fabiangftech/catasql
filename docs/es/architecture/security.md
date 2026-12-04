# Arquitectura — Seguridad

## Capas

```mermaid
flowchart LR
    C[Cliente] -->|TLS 1.3| N[protocol]
    N -->|SCRAM-SHA-256 / mTLS| AU[Autenticación]
    AU --> SES[Sesión: principal, roles, tenant]
    SES --> AZ[Autorización<br/>privilegios sobre tablas, topics, rulesets, workflows]
    AZ --> RLS[Seguridad a nivel de fila<br/>políticas inyectadas en los planes]
    RLS --> MSK[Enmascaramiento<br/>aplicado en la proyección y en la serialización de eventos]
    MSK --> AUD[Auditoría<br/>registros 'a' en el mismo commit]
```

## Autenticación

| Método | Versión |
|---|---|
| SCRAM-SHA-256 | v0.1 (por defecto) |
| TLS (certificado del servidor) | v0.1 |
| mTLS (certificado del cliente → mapeo a rol) | v0.6 |
| Tokens bearer OAuth / OIDC (SASL OAUTHBEARER) | v1.0 |
| Texto plano, MD5 | Solo en el perfil de desarrollo; se rechazan cuando `profile = production` |

## Modelo de autorización

| Objeto | Privilegios |
|---|---|
| Base de datos / esquema | `CONNECT`, `CREATE`, `USAGE` |
| Tabla / vista | `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE` (a nivel de columna para SELECT/UPDATE) |
| Topic | `PUBLISH`, `SUBSCRIBE`, `MANAGE` |
| Ruleset | `EXECUTE`, `MANAGE` |
| Workflow | `START`, `SIGNAL`, `MANAGE` |
| Conector / webhook | `MANAGE`; los secretos son `USAGE` sobre objetos `SECRET` |

**Los topics no pueden usarse para eludir los permisos de las tablas.** Los topics CDC heredan los privilegios SELECT y las políticas RLS de la tabla de origen, que se evalúan contra el principal del suscriptor.

## Hoy (v0.1 paso 8)

Lo que funciona ahora, con la semántica de PostgreSQL salvo donde se indica. Código: `crates/security` (roles, membresías) y `crates/executor/src/auth.rs` (sentencias y verificaciones).

**Roles.** `CREATE ROLE`/`CREATE USER` (`USER` implica `LOGIN`), `ALTER ROLE`/`ALTER USER`, `ALTER ROLE … RENAME TO`, `DROP ROLE [IF EXISTS]`. Atributos: `LOGIN`, `SUPERUSER`, `CREATEROLE`, `INHERIT`, `PASSWORD` (también `PASSWORD NULL`, y un verificador en el formato de texto `SCRAM-SHA-256$…` de PostgreSQL, que es lo que envía `\password` de psql). Los roles son filas MVCC, así que el DDL de roles es transaccional.

**Login.** El rol debe existir y tener `LOGIN`. Con SCRAM, un rol inexistente, un rol `NOLOGIN` y una contraseña incorrecta reciben el mismo `28P01`, así que la respuesta no revela qué roles existen. En modo trust (solo desarrollo) el rol igual debe existir y tener `LOGIN` (`28000`).

**Membresía.** `GRANT rol TO rol`, `REVOKE rol FROM rol`; los ciclos se rechazan (`0LP01`). Un rol con `INHERIT` (el valor por defecto) tiene los privilegios de todos los roles a los que pertenece, de forma transitiva; un rol `NOINHERIT` debe hacer `SET ROLE` para usarlos.

**Dueños y privilegios.**

| Objeto | Privilegios | Por defecto |
|---|---|---|
| Tabla | `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE`, `REFERENCES`, `TRIGGER`, `ALL` | El dueño (el rol que la creó) los tiene todos; nadie más tiene ninguno |
| Esquema `public` | `USAGE`, `CREATE` | `USAGE` para `PUBLIC`; `CREATE` solo para superusuarios (PostgreSQL 15+) |

- `GRANT … ON [TABLE] t, … | ALL TABLES IN SCHEMA public | SCHEMA public TO rol | PUBLIC`, y `REVOKE … FROM`. Solo el dueño (o un miembro del rol dueño) y los superusuarios pueden otorgar sobre una tabla; sobre el esquema, solo los superusuarios.
- `ALTER TABLE t OWNER TO rol`. Borrar o indexar una tabla requiere ser su dueño.

**Qué necesita cada sentencia.** Los superusuarios se saltan todas las verificaciones.

| Sentencia | Necesita |
|---|---|
| `SELECT`, `EXPLAIN [ANALYZE]` | `SELECT` en cada tabla que lee |
| `INSERT` | `INSERT` |
| `UPDATE` | `UPDATE`, y además `SELECT` si `WHERE` o `SET` leen una columna |
| `DELETE` | `DELETE`, y además `SELECT` si `WHERE` lee una columna |
| `CREATE TABLE` | `CREATE` en el esquema `public` |
| `CREATE INDEX`, `DROP TABLE`, `DROP INDEX`, `GRANT` sobre una tabla | Ser el dueño |
| Cualquier sentencia que nombre una tabla | `USAGE` en el esquema `public` |

Los privilegios se leen del snapshot de cada sentencia, así que un `GRANT` o `REVOKE` aplica a todas las conexiones abiertas desde su siguiente sentencia.

**Identidad.** `SET ROLE r` / `RESET ROLE` (el usuario de sesión debe ser miembro de `r`), `SET SESSION AUTHORIZATION` (solo si el rol que inició sesión es superusuario), `current_user`, `current_role`, `session_user`, `SHOW role`, `SHOW is_superuser`. `DISCARD ALL` restablece la autorización de sesión.

**Diferencias con PostgreSQL:**

- `CREATEROLE` administra todos los roles que no son superusuarios, como en PostgreSQL 15 y anteriores (la 16 además exige `ADMIN OPTION` sobre el rol).
- No hay opciones de otorgamiento (`WITH GRANT OPTION`), ni `WITH ADMIN OPTION`, ni privilegios por columna, ni `CONNECT`/`TEMPORARY` sobre la base de datos: `0A000`.
- `ROLLBACK` no deshace `SET ROLE` ni `SET SESSION AUTHORIZATION` (como todo `SET` en CataSQL por ahora), y `SET LOCAL ROLE` no está soportado.
- Todavía no hay catálogo `pg_roles`/`pg_class`, así que `\du` y `\dp` de psql no funcionan.
- Las sesiones embebidas (`Database::session()`) corren como un superusuario interno llamado `catasql` que no tiene fila de rol, como el modo monousuario de PostgreSQL.

## Las reglas y los workflows se ejecutan como…

| Ejecutor | Principal |
|---|---|
| Reglas de tabla `BEFORE`/`AFTER` | El **dueño** de la regla (derechos del definidor), limitado a los objetos que declara |
| Reglas reactivas a eventos | El dueño de la regla |
| Transiciones de workflows | El dueño del workflow. `SIGNAL` requiere `SIGNAL` sobre el workflow. |
| Jobs | El dueño del job |

## Multi-tenancy

El tenant es un atributo de la sesión (`SET TENANT` requiere un privilegio). Las claves de idempotencia, topics e instancias de workflow llevan el tenant como prefijo. Las cuotas (`storage_quota`, `max_connections`, `max_tps`) se aplican en el gestor de sesiones y en el secuenciador.

## Secretos

Los valores de `CREATE SECRET` se cifran en reposo con una clave proveniente de un proveedor KMS intercambiable (archivo, variable de entorno o KMS en la nube). Nunca se devuelven en `SHOW` y se ocultan en logs, trazas, `EXPLAIN` y registros de auditoría.

## Sandbox de UDF WASM

- Runtime: wasmtime, con medición de fuel y límites de memoria por función.
- Sin sistema de archivos ni red WASI, salvo que se otorguen explícitamente (nunca se otorgan dentro de la evaluación de reglas).
- El módulo se almacena por hash de contenido. Actualizar una función crea una nueva versión.

## Webhooks y SSRF

- Los destinos salientes deben coincidir con una lista de permitidos (`ALTER SYSTEM SET webhook_allowed_hosts`).
- Los rangos de IP privados, de loopback y link-local se bloquean por defecto. El DNS se resuelve una sola vez y queda fijado para cada solicitud.
- Las solicitudes se firman con HMAC (`X-CataSQL-Signature`) y llevan un `Idempotency-Key`.
