# Infraestructura — Máquinas de prueba temporales en AWS

Las pruebas pesadas **no** se ejecutan en laptops ni en runners compartidos de CI. Corren en **máquinas EC2 temporales** que **Terraform** crea para cada ejecución y destruye al terminar. Pruebas pesadas son los loops de caídas, Jepsen, las pruebas de larga duración (soak), las campañas de fuzzing y los macro benchmarks.

Todo el código de infraestructura vive en la carpeta **`infra/`**, en la raíz del repositorio.

> [!WARNING]
> Ninguna máquina de AWS es permanente. Cada recurso se crea para **una ejecución**, se etiqueta con una fecha de expiración y se destruye al terminar, haya pasado o fallado.

## Por qué AWS + EC2 efímeras

| Necesidad | Cómo la resuelven las EC2 efímeras |
|---|---|
| Benchmarks reproducibles | El mismo tipo de instancia, AMI y disco en cada ejecución, registrados en el reporte |
| Discos reales para pruebas de durabilidad | NVMe local (instance store) y EBS, para el comportamiento de fsync, LazyFS y dm-flakey |
| Clústeres para Jepsen / Raft | N nodos de base de datos + 1 nodo de control en un placement group |
| Control de costos | Las máquinas existen solo mientras dura una ejecución; instancias spot para trabajos tolerantes a fallos |
| Estado limpio | Cada ejecución parte de una AMI nueva, así que nunca queda estado de una ejecución a otra |

## Estructura de `infra/`

```text
infra/
├── README.md
├── Makefile                 # make up / run / collect / down
├── versions.tf              # versiones fijadas de Terraform + provider AWS
├── backend.tf               # estado remoto en S3 (use_lockfile = true)
├── modules/
│   ├── network/             # VPC, subredes privadas, security groups, endpoint VPC de S3
│   ├── node/                # instancia EC2 para catasqld (instance store / EBS, user-data)
│   ├── loadgen/             # generadores de carga (go-tpc, go-ycsb, pgbench, OMB, k6)
│   ├── control/             # nodo de control de Jepsen
│   └── artifacts/           # bucket S3 para binarios y resultados (reglas de ciclo de vida)
├── stacks/
│   ├── check/               # ciclo interno completo (fmt, clippy, tests, kill -9) en una máquina de build
│   ├── bench/               # 1 nodo + 1–2 loadgen, tenancy dedicada opcional
│   ├── stress/              # caídas / LazyFS / dm-flakey (1 nodo, spot)
│   ├── soak/                # carga mixta de 24 h (1 nodo + loadgen)
│   ├── jepsen/              # 5 nodos + control, placement group tipo cluster
│   └── fuzz/                # N instancias spot para cargo-fuzz / SQLancer / DST largo
├── scripts/                 # cloud-init, wrappers de ejecución, subida de resultados, reaper
└── images/                  # plantilla Packer de la AMI de pruebas (toolchain Rust, LazyFS, herramientas)
```

Todas las carpetas tienen un nombre de una sola palabra, según la [regla del repositorio](/es/repository/).

## Credenciales

| Contexto | Mecanismo |
|---|---|
| Máquina local del desarrollador | `.env` en la raíz del repositorio (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`, `AWS_PROFILE` opcional). **`.env` está en `.gitignore` y nunca se debe commitear.** Lo carga `infra/Makefile` (`include ../.env`). |
| GitHub Actions | **OIDC → rol IAM** (`aws-actions/configure-aws-credentials` con `role-to-assume`). No se guardan llaves de larga duración en GitHub. |
| Instancias EC2 | Instance profile limitado al prefijo S3 de la ejecución (`s3://<artifacts>/runs/<run_id>/*`) |

Mínimo privilegio: el rol de Terraform solo puede administrar recursos con la etiqueta `project=catasql`, en una sola región.

## Ciclo de vida de una ejecución

```mermaid
sequenceDiagram
    autonumber
    participant CI as GitHub Actions / desarrollador
    participant S3 as Artefactos S3
    participant TF as Terraform (infra/stacks/X)
    participant EC2 as EC2 efímera
    CI->>CI: cargo build --release (SHA del commit)
    CI->>S3: subir catasqld + bundle de pruebas a runs/RUN_ID/
    CI->>TF: terraform apply -var run_id=RUN_ID -var sha=SHA
    TF->>EC2: lanzar instancias (etiquetas: run_id, sha, expires_at)
    EC2->>S3: descargar binarios del SHA
    EC2->>EC2: ejecutar escenario (crash, jepsen, bench, soak, fuzz)
    EC2->>S3: subir resultados, histogramas HDR, logs, semillas
    CI->>S3: recoger resultados en benchmarks/reports o issues
    CI->>TF: terraform destroy (siempre, incluso si falla)
    Note over EC2: red de seguridad: temporizador de apagado + Lambda reaper
```

### Comandos (`infra/Makefile`)

```bash
make -C infra up      STACK=stress SHA=$(git rev-parse HEAD)   # terraform apply en su propio workspace
make -C infra run     STACK=stress SCENARIO=kill9-oltp         # ejecuta el escenario vía SSM (sin llaves SSH)
make -C infra collect STACK=stress                             # descarga resultados desde S3
make -C infra down    STACK=stress                             # terraform destroy
make -C infra all     STACK=bench  SCENARIO=tpcc-w100          # up → run → collect → down (trap si falla)
```

Cada ejecución usa su propio **workspace de Terraform** (`<stack>-<run_id>`), así que las ejecuciones en paralelo nunca comparten estado.

### Lo que existe hoy (v0.1)

Están implementados los stacks `check` y `bench` y los módulos `network` y `node`. `check` lleva el ciclo interno local a una máquina más grande:

```bash
make -C infra all STACK=check        # up → run → collect → down; down siempre se ejecuta
make -C infra down RUN_ID=<id>       # destruye una ejecución que quedó viva
```

- **Código:** el árbol de trabajo se sube como tarball, incluidos los archivos sin commitear y excluido `.env`. No hace falta hacer push antes.
- **Máquina:** `c7i.2xlarge`, Ubuntu 24.04, en una VPC creada para la ejecución (una subnet pública), así que la cuenta no necesita VPC por defecto. Una ejecución completa tarda unos 3 minutos, más ~1 minuto de `up` y `down`. El toolchain sale de `rust-toolchain.toml`.
- **Pasos:** `infra/scripts/check.sh` corre fmt, clippy, `cargo test --workspace` y 30 ciclos de kill -9.
- **Estado y logs:** cada ejecución guarda su estado local de Terraform y sus logs en `infra/runs/<run_id>/` (ignorado por git). El backend en S3 y los workspaces llegan con el ciclo nocturno.
- **Vista previa:** `make -C infra plan` muestra qué se crearía, sin crear nada.
- **Acceso:** SSH con una clave por ejecución que genera Terraform. El puerto 22 solo se abre a la IP pública del operador, y la clave se borra en `down`. SSM reemplaza a SSH cuando el módulo `network` tenga subnets privadas.
- **Protecciones:** `down` siempre se ejecuta; la instancia se termina sola a los 120 minutos; todos los recursos llevan el tag `expires_at`.

`bench` mide catasqld contra un PostgreSQL 16 estándar en la misma máquina, con pgbench (perfil `oltp-point`):

```bash
make -C infra all STACK=bench TTL_MINUTES=150   # unos 70 minutos; resultados en infra/runs/<id>/results
make -C infra all STACK=bench SCENARIO=profile  # perfiles perf de catasqld, unos 25 minutos
make -C infra all STACK=bench SCENARIO=tune BASE_REF=HEAD   # A/B: árbol de trabajo vs. HEAD, mismas máquinas
make -C infra all STACK=bench RUN_ENV="SYSTEMS=catasql"     # solo catasqld (para comparar con una línea base anterior)
```

- **Máquinas:** el servidor es una `i4i.2xlarge` (8 vCPU, 64 GiB, NVMe local formateado ext4 en `/data`); el generador de carga, una `c7i.2xlarge`, en la misma subnet y en un mismo placement group de tipo cluster (el mismo rack). La subnet va en la primera zona que ofrece ambos tipos. Los puertos SQL (5432 catasqld, 5433 PostgreSQL), SSH e ICMP solo se abren dentro de la VPC.
- **La latencia de red importa:** los casos con pocos clientes están limitados por el viaje de ida y vuelta, no por el servidor. Sin el placement group, el mismo build midió 26.877 y 41.960 TPS (select, 16 clientes) en dos corridas. Cada corrida registra el tiempo de ping en `results/setup.txt` (`rtt_ms`); compara corridas solo con valores parecidos o, mejor, dentro de una misma corrida (A/B, abajo).
- **Pasos:** `infra/scripts/bench-server.sh` registra el hardware y `pg_test_fsync`, compila catasqld en modo release y arranca ambos servidores. Después `infra/scripts/bench.sh` corre en el generador: carga, calentamiento, tres ventanas fijas por configuración, corridas en lazo abierto, la verificación del invariante de saldos y `infra/scripts/bench_summary.py`.
- **Cargas:** `benchmarks/pgbench/` (esquema con claves primarias, cargador y los scripts `select`, `update` y `tpcb`). Se pueden hacer corridas más chicas en local contra dos servidores cualesquiera: `CATASQL_HOST=127.0.0.1 PGBENCH=$(which pgbench) SCALE=1 DURATION=3 RUNS=2 CLIENTS="1 4" RATE_CLIENTS=4 infra/scripts/bench.sh`.
- **Perfiles:** `SCENARIO` elige el script que corre en el generador (`infra/scripts/<escenario>.sh`; por defecto, el nombre del stack). Con `SCENARIO=profile`, el servidor compila catasqld con frame pointers e instala `perf`. `infra/scripts/profile.sh` corre cada caso de pgbench y, después de un calentamiento, hace que el servidor ejecute `infra/scripts/profile-record.sh` por SSH (el puerto 22 está abierto dentro de la VPC; la llave de la corrida se copia al generador). Por caso, `results/profile/` recibe las funciones por tiempo propio e inclusivo, las pilas plegadas y un flame graph, la CPU por hilo y, en los casos de escritura, dónde duerme el hilo del secuenciador de commits y cuánto (`infra/scripts/offcpu_gaps.py`).
- **A/B y tuning:** con `BASE_REF=<ref de git>` el Makefile sube también ese commit (`git archive`) y el servidor lo compila en `target/base`. `SCENARIO=tune` (`infra/scripts/tune.sh`) reinicia catasqld por cada línea de `CONFIGS`, cada vez con datos nuevos (las versiones viejas de las filas todavía no se recolectan y frenan las lecturas posteriores), e imprime una tabla de TPS. Una línea es una etiqueta más argumentos para `infra/scripts/catasqld-start.sh`: `--base` para el build de `BASE_REF`, y luego variables de entorno como los parámetros ocultos de tuning `CATASQL_IO_THREADS` y `CATASQL_EVENT_INTERVAL`. Las líneas también se pueden separar con `;` (un salto de línea no sobrevive a `RUN_ENV`), p. ej. `RUN_ENV="CONFIGS='base --base;patched'"`.
- **Pausas de escritura:** un caso `carga:clientes@ritmo` en `CASES` corre pgbench a ritmo fijo (`-R`) y su celda es la latencia p99.9 en ms. Después de cada configuración, las líneas de commit lento del servidor van a `results/slow-commits.txt`. Con `TRACE=1` en `RUN_ENV` y en `SERVER_ENV`, cada caso a ritmo fijo además corre `infra/scripts/trace-slow.sh` en el servidor: las llamadas al sistema de más de 30 ms por hilo (`perf trace`), y los cambios de contexto y muestras de CPU con stacks del secuenciador y de los workers de fjall (`*.stacks.txt.gz`).
- **Preparación del servidor:** `SERVER_ENV` pasa variables de entorno a `infra/scripts/<stack>-server.sh`. Para `bench`, `DATA_FS=xfs` formatea `/data` como XFS en vez de ext4, y `DATA_MOUNT` agrega opciones de montaje (p. ej. `data=writeback`).

## Protecciones contra máquinas olvidadas

| Capa | Mecanismo |
|---|---|
| Terraform | `make all` ejecuta `down` en un `trap` de shell al salir, incluso si falla |
| Instancia | `instance_initiated_shutdown_behavior = "terminate"` + `shutdown -h +<max_minutes>` en el user-data (240 por defecto; soak 1.560) |
| Etiquetas | `project=catasql`, `run_id`, `sha`, `owner`, `expires_at` en todos los recursos |
| Reaper | Un job programado (EventBridge + Lambda, o una GitHub Action nocturna) termina todo lo que tenga `expires_at` vencido y ejecuta `terraform destroy` sobre los workspaces abandonados |
| Presupuesto | Alarma de AWS Budgets sobre el gasto mensual de `project=catasql` |

## Perfiles de instancia (candidatos a validar)

| Stack | Rol | Familia candidata | Compra |
|---|---|---|---|
| `bench` | catasqld | Optimizada para almacenamiento con NVMe local (p. ej. `i4i`), variantes x86 y Graviton | On-demand (resultados estables) |
| `bench` | Generador de carga | Optimizada para cómputo (p. ej. `c7i`) | On-demand |
| `stress` | catasqld + LazyFS / dm-flakey | Propósito general con EBS + instance store | Spot |
| `jepsen` | 5 nodos BD + 1 control | Propósito general, un placement group tipo cluster | On-demand |
| `fuzz` | cargo-fuzz, SQLancer, DST largo | Optimizada para cómputo | Spot |
| `soak` | catasqld + loadgen, 24 h | Igual que `bench` | On-demand |

Cada reporte registra el tipo de instancia, el ID de la AMI, el kernel, el disco y la latencia de fsync medida (ver [Stress y benchmarks](/es/testing/stress.md)). Nunca se comparan resultados de tipos de instancia distintos.

## Red y seguridad

- Solo subredes privadas. El acceso es por **SSM Session Manager** (sin SSH entrante ni IPs públicas). A S3 se llega por un endpoint VPC.
- Los security groups solo permiten tráfico entre los nodos de una misma ejecución.
- Los datos de prueba son sintéticos. Nunca se copian datos de producción a las máquinas de prueba.

## Convenciones de Terraform

- El estado vive en un backend S3 con locking (`use_lockfile = true`). El bucket de estado está versionado y cifrado. Es el único recurso de larga duración, junto con el bucket de artefactos y el reaper.
- Las versiones del provider y de los módulos se fijan en `versions.tf`.
- `terraform fmt -check`, `terraform validate` y `tflint` se ejecutan en CI cuando cambia `infra/**`.
- No hay IDs de cuenta ni regiones fijos en el código: vienen de variables o de `.env`.
