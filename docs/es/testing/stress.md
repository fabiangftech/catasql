# Testing — Estrés y benchmarks

## Carpetas

```text
stress/
├── crash/       # loops de kill -9, LazyFS (pierde escrituras no sincronizadas), dm-flakey (errores de fsync)
├── jepsen/      # pruebas Jepsen en Clojure + Elle (list-append, rw-register), cargas de topic/ack
└── soak/        # cargas mixtas de 24 h (OLTP + publish/consume + reglas + workflows)
benchmarks/
├── pgbench/     # esquema, cargador y scripts de pgbench (perfil oltp-point)
├── tpcc/        # configuraciones de go-tpc (-d postgres) y BenchBase
├── ycsb/        # cargas A–F de go-ycsb
├── streaming/   # driver de OpenMessaging Benchmark para CataSQL
└── reports/     # JSON + .hlog por commit
```

Los micro-benchmarks (criterion/divan) viven junto al código: `crates/<name>/benches/`.

## Escenarios de caída (`stress/crash`)

| Escenario | Inyección | Invariante verificada |
|---|---|---|
| `kill9-oltp` | SIGKILL cada 5–30 s bajo una carga tipo TPC-C | Todo commit confirmado al cliente está presente después de reiniciar |
| `kill9-events` | SIGKILL durante publish + consume + ack | Sin efectos internos perdidos ni duplicados; offsets densos |
| `lazyfs-unsynced` | LazyFS descarta las páginas no sincronizadas al caer | Las mismas invariantes que los escenarios kill -9. La durabilidad se cumple solo con fsync. |
| `fsync-error` | dm-flakey/dm-error devuelve EIO en fsync | El proceso aborta (nada de "éxito después de un fsync fallido") y se recupera limpiamente |
| `disk-full` | Loop device pequeño | Las escrituras fallan con `53100`; las lecturas siguen funcionando; se recupera tras liberar espacio |

## Jepsen (`stress/jepsen`)

| Carga | Verificador | Fallas |
|---|---|---|
| `append` (transacciones list-append) | Elle | kill, pausa, desfase de reloj; particiones (clúster) |
| `register` (rw-register) | Elle / Knossos | las mismas |
| `queue` (publish → consume → ack) | Verificador total-queue: sin pérdidas, duplicados acotados por at-least-once | kill, partición |
| `bank` (transferencias + invariante) | Invariante de suma | kill, partición |

## Carga y rendimiento

```mermaid
flowchart LR
    GEN[Generador open-loop<br/>tasa constante] --> SUT[(catasqld)]
    SUT --> HDR[Histogramas HDR<br/>p50 · p95 · p99 · p99.9 · max]
    SUT --> MET[métricas system.*<br/>latencia de fsync · tamaño de grupo · lag · compactación]
    HDR & MET --> REP[benchmarks/reports/SHA.json]
    REP --> TREND[Dashboard de tendencias / comentario en el PR]
```

### Perfiles de benchmark

| Perfil | Herramienta | Mide |
|---|---|---|
| `oltp-point` | script personalizado de pgbench | Lecturas/escrituras puntuales, latencia p99 vs. TPS |
| `tpcc-w100` | go-tpc / BenchBase | tpmC, tasa de abortos |
| `ycsb-a/b/f` | go-ycsb | Mezclas estilo KV |
| `events-pubsub` | driver de OMB | Latencia extremo a extremo publish→ACK, throughput por partición |
| `rules-bulk` | Personalizado (`EVALUATE RULESET … FOR`) | Evaluaciones/s, candidatos por fila |
| `workflow-steps` | Personalizado | Transiciones/s, retraso en el disparo de timers |

### Dónde corre

Las ejecuciones de caídas, Jepsen, soak, fuzz y macro benchmarks corren en stacks **EC2 efímeros de AWS** (`infra/stacks/{stress,jepsen,soak,fuzz,bench}`), que Terraform crea y destruye en cada ejecución. Ver [Infraestructura](/es/infra/).

### Reglas de reporte (obligatorias)

- Registrar el hardware: modelo de CPU y núcleos, RAM, modelo de disco y latencia de fsync medida, sistema de archivos, kernel, tipo de instancia.
- Registrar el build: SHA de git, perfil y flags de build, `catasqld.toml` completo.
- Hacer warm-up y luego ejecutar ventanas de duración fija, al menos 3 corridas, y reportar la varianza.
- Reportar el throughput junto con los percentiles de latencia. Nunca reportar solo un promedio.
- Usar carga open-loop para evitar la omisión coordinada.
- **Las metas del RFC 0001 §5 son hipótesis por validar, no afirmaciones.** Mientras no exista un reporte, ningún número aparece en material de marketing ni en archivos README.

### Metas iniciales de ingeniería (nodo único, por validar)

| Indicador | Meta |
|---|---:|
| Transacciones simples | hasta 10.000 TPS/nodo |
| p99 de lectura indexada | < 10 ms |
| p99 de entrega local de eventos | < 20 ms |
| Evaluaciones de reglas simples | > 100.000 / s / nodo |
