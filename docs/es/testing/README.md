# Testing — Estrategia

Derivada del [eje de investigación 4](/es/research/testing.md). **Principio:** el valor de CataSQL está en sus *garantías*, por lo que las pruebas deben demostrar esas garantías ante fallas, no solo ejecutar el camino feliz.

## Pirámide de pruebas

```mermaid
flowchart BT
    L0["L0 Estático: fmt · clippy · cargo-deny · cargo-audit"]
    L1["L1 Unitarias + propiedades (proptest) — en crates"]
    L2["L2 Model checking de concurrencia (loom · shuttle · Miri)"]
    L3["L3 Pruebas de lógica SQL — tests/logic"]
    L4["L4 Integración — tests/integration"]
    L5["L5 Anomalías de aislamiento — tests/isolation"]
    L6["L6 Simulación determinista — tests/simulation"]
    L7["L7 Fuzzing + SQLancer — tests/fuzz"]
    L8["L8 Caídas y durabilidad — stress/crash"]
    L9["L9 Jepsen + Elle — stress/jepsen"]
    L10["L10 Conformidad de drivers — tests/conformance + drivers/*"]
    L11["L11 Benchmarks + soak — benchmarks/ · stress/soak"]
    L0 --> L1 --> L2 --> L3 --> L4 --> L5 --> L6 --> L7 --> L8 --> L9 --> L10 --> L11
```

> Las capas **L7–L9 y los macro benchmarks (L11)** corren en **máquinas EC2 efímeras de AWS** que Terraform crea y destruye (`infra/`). Ver [Infraestructura](/es/infra/) y el [ciclo de construcción y pruebas](/es/lifecycle/).

| Capa | Carpeta | Frecuencia | ¿Bloquea el merge? |
|---|---|---|:---:|
| L0 Estático | CI | Cada PR | ✅ |
| L1 Unitarias + propiedades | `crates/*/src` (`#[cfg(test)]`) | Cada PR | ✅ |
| L2 loom/shuttle | `crates/*` (`cfg(loom)`) | Cada PR (corto) | ✅ |
| L3 Lógica SQL | `tests/logic` | Cada PR | ✅ |
| L4 Integración | `tests/integration` | Cada PR | ✅ |
| L5 Aislamiento | `tests/isolation` | Cada PR | ✅ |
| L6 Simulación | `tests/simulation` | 100 semillas por PR, millones cada noche | ✅ (semillas del PR) |
| L7 Fuzz / SQLancer | `tests/fuzz` | Nocturna | Abre un issue |
| L8 Caídas | `stress/crash` | Nocturna | Abre un issue |
| L9 Jepsen | `stress/jepsen` | Semanal + antes de cada release | Puerta de release |
| L10 Conformidad | `tests/conformance`, `drivers/*/conformance` | Cada PR que toque el protocolo o los drivers | ✅ |
| L11 Benchmarks | `benchmarks/`, `stress/soak` | PR (diff micro), nocturna (macro) | Regresión > 10% → revisión |

## Simulación determinista (incorporada al diseño desde v0.1)

```mermaid
flowchart LR
    SEED[semilla] --> ENV[Env: SimClock · SimDisk · SimNet · SeededRng]
    ENV --> SRV[catasqld en proceso]
    WL[generador de carga<br/>SQL · publish · consume · ack · señales] --> SRV
    FAULT[calendario de fallas<br/>caída · escritura parcial · error de fsync · partición] --> ENV
    SRV --> HIST[log de historial]
    HIST --> CHK[verificadores<br/>diff contra modelo · ciclos estilo Elle · invariantes de ACK · transición única de workflow]
    CHK -->|falla| REPRO[imprimir semilla + historial minimizado]
```

Invariantes verificadas en cada ejecución de simulación:

1. Todo commit confirmado sobrevive a cualquier caída.
2. Ningún evento se vuelve visible desde una transacción abortada.
3. Los offsets son densos y ordenados por partición.
4. Los efectos internos de un consumidor ocurren exactamente una vez por (evento, grupo).
5. De las transiciones concurrentes sobre el mismo estado de workflow, solo una hace commit.
6. No hay anomalías de aislamiento más allá de las que permite el nivel configurado.

## Correspondencia con los criterios de aceptación (RFC 0001 §8)

| Criterio del RFC | Capa de pruebas |
|---|---|
| El rollback no deja datos ni eventos | L4, L6 |
| El lector ve solo su snapshot | L5, L6 |
| Actualización concurrente incompatible → conflicto | L5 |
| Durabilidad tras una terminación abrupta | L8, L6 |
| Evento confirmado consumible después de reiniciar | L4, L8 |
| Caída antes del commit del consumidor → reprocesar; después → sin efectos duplicados | L6, L9 |
| ACK obsoleto rechazado | L4, L10 |
| Determinismo de reglas, fijación de versión, límites de ciclos | L1, L4 |
| La simulación no deja efectos | L4 |
| Reinicio de workflow, señal duplicada, carrera entre timeout y señal | L6 |
| Failover, fencing, líder obsoleto | L9 |
| Consistencia de backup/restore | L8 |
| Latencia, memoria y backpressure bajo carga | L11 |
