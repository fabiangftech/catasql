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
