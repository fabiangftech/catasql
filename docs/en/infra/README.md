# Infrastructure — Ephemeral test machines on AWS

Heavy tests do **not** run on laptops or shared CI runners. They run on **temporary EC2 machines** that **Terraform** creates for each run and destroys afterwards. Heavy tests means crash loops, Jepsen, soak runs, fuzzing campaigns and macro benchmarks.

All infrastructure code lives in the **`infra/`** folder at the root of the repository.

> [!WARNING]
> No AWS machine is permanent. Every resource is created for **one run**, tagged with an expiry, and destroyed when the run ends, whether it passed or failed.

## Why AWS + ephemeral EC2

| Need | How ephemeral EC2 solves it |
|---|---|
| Reproducible benchmarks | The same instance type, AMI and disk for every run, recorded in the report |
| Real disks for durability tests | Local NVMe (instance store) and EBS, for fsync behaviour, LazyFS and dm-flakey |
| Clusters for Jepsen / Raft | N database nodes + 1 control node in one placement group |
| Cost control | Machines exist only while a run is active; spot instances for fault-tolerant jobs |
| Clean state | Every run starts from a fresh AMI, so state never leaks between runs |

## `infra/` layout

```text
infra/
├── README.md
├── Makefile                 # make up / run / collect / down
├── versions.tf              # Terraform + AWS provider pins
├── backend.tf               # S3 remote state (use_lockfile = true)
├── modules/
│   ├── network/             # VPC, private subnets, security groups, S3 VPC endpoint
│   ├── node/                # EC2 instance for catasqld (instance store / EBS, user-data)
│   ├── loadgen/             # load generators (go-tpc, go-ycsb, pgbench, OMB, k6)
│   ├── control/             # Jepsen control node
│   └── artifacts/           # S3 bucket for binaries and results (lifecycle rules)
├── stacks/
│   ├── check/               # full inner loop (fmt, clippy, tests, kill -9) on one build machine
│   ├── bench/               # 1 node + 1–2 loadgen, dedicated tenancy optional
│   ├── stress/              # crash / LazyFS / dm-flakey (1 node, spot)
│   ├── soak/                # 24 h mixed workload (1 node + loadgen)
│   ├── jepsen/              # 5 nodes + control, cluster placement group
│   └── fuzz/                # N spot instances for cargo-fuzz / SQLancer / long DST
├── scripts/                 # cloud-init, run wrappers, result upload, reaper
└── images/                  # Packer template for the test AMI (Rust toolchain, LazyFS, tools)
```

Every folder name is a single word, following the [repository rule](/en/repository/).

## Credentials

| Context | Mechanism |
|---|---|
| Local developer machine | `.env` at the repository root (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`, optional `AWS_PROFILE`). **`.env` is in `.gitignore` and must never be committed.** It is loaded by `infra/Makefile` (`include ../.env`). |
| GitHub Actions | **OIDC → IAM role** (`aws-actions/configure-aws-credentials` with `role-to-assume`). No long-lived keys are stored in GitHub. |
| EC2 instances | Instance profile limited to the run's S3 prefix (`s3://<artifacts>/runs/<run_id>/*`) |

Least privilege: the Terraform role can only manage resources tagged `project=catasql`, in one region.

## Lifecycle of a run

```mermaid
sequenceDiagram
    autonumber
    participant CI as GitHub Actions / developer
    participant S3 as S3 artifacts
    participant TF as Terraform (infra/stacks/X)
    participant EC2 as Ephemeral EC2
    CI->>CI: cargo build --release (commit SHA)
    CI->>S3: upload catasqld + test bundle to runs/RUN_ID/
    CI->>TF: terraform apply -var run_id=RUN_ID -var sha=SHA
    TF->>EC2: launch instances (tags: run_id, sha, expires_at)
    EC2->>S3: download binaries for SHA
    EC2->>EC2: run scenario (crash, jepsen, bench, soak, fuzz)
    EC2->>S3: upload results, HDR histograms, logs, seeds
    CI->>S3: collect results into benchmarks/reports or issues
    CI->>TF: terraform destroy (always, even on failure)
    Note over EC2: safety net: shutdown timer + reaper Lambda
```

### Commands (`infra/Makefile`)

```bash
make -C infra up      STACK=stress SHA=$(git rev-parse HEAD)   # terraform apply in its own workspace
make -C infra run     STACK=stress SCENARIO=kill9-oltp         # runs the scenario over SSM (no SSH keys)
make -C infra collect STACK=stress                             # downloads results from S3
make -C infra down    STACK=stress                             # terraform destroy
make -C infra all     STACK=bench  SCENARIO=tpcc-w100          # up → run → collect → down (trap on failure)
```

Each run uses its own **Terraform workspace** (`<stack>-<run_id>`), so parallel runs never share state.

### What exists today (v0.1)

The `check` and `bench` stacks and the `network` and `node` modules are implemented. `check` moves the local inner loop to a bigger machine:

```bash
make -C infra all STACK=check        # up → run → collect → down; down always runs
make -C infra down RUN_ID=<id>       # destroy a run that was left behind
```

- **Code:** the working tree is uploaded as a tarball, including uncommitted files and excluding `.env`. Nothing needs to be pushed first.
- **Machine:** `c7i.2xlarge`, Ubuntu 24.04, in a VPC created for the run (one public subnet), so the account needs no default VPC. A full run takes about 3 minutes plus ~1 minute for `up` and `down`. The toolchain comes from `rust-toolchain.toml`.
- **Steps:** `infra/scripts/check.sh` runs fmt, clippy, `cargo test --workspace` and 30 kill -9 cycles.
- **State and logs:** each run keeps local Terraform state and logs in `infra/runs/<run_id>/` (git-ignored). The S3 backend and workspaces arrive with the nightly loop.
- **Preview:** `make -C infra plan` shows what would be created, without creating anything.
- **Access:** SSH with a per-run key generated by Terraform. Port 22 is open only to the operator's public IP. The key file is deleted on `down`. SSM replaces SSH once the `network` module gains private subnets.
- **Guard rails:** `down` always runs; the instance terminates itself after 120 minutes; every resource is tagged with `expires_at`.

`bench` measures catasqld against a stock PostgreSQL 16 on the same machine, with pgbench (profile `oltp-point`):

```bash
make -C infra all STACK=bench TTL_MINUTES=150   # about 70 minutes; results in infra/runs/<id>/results
make -C infra all STACK=bench SCENARIO=profile  # perf profiles of catasqld, about 25 minutes
make -C infra all STACK=bench SCENARIO=tune BASE_REF=HEAD   # A/B: working tree vs. HEAD, same machines
make -C infra all STACK=bench RUN_ENV="SYSTEMS=catasql"     # catasqld only (compare with an earlier baseline)
```

- **Machines:** the server is an `i4i.2xlarge` (8 vCPU, 64 GiB, local NVMe formatted ext4 at `/data`); the load generator a `c7i.2xlarge`, in the same subnet and one cluster placement group (same rack). The subnet goes in the first zone that offers both types. SQL ports (5432 catasqld, 5433 PostgreSQL), SSH and ICMP are open inside the VPC only.
- **Network latency matters:** cases with few clients are bound by the round trip, not by the server. Without the placement group, the same build measured 26,877 and 41,960 TPS (select, 16 clients) on two runs. Each run records the ping time in `results/setup.txt` (`rtt_ms`); compare runs only with similar values, or better, within one run (A/B below).
- **Steps:** `infra/scripts/bench-server.sh` records the hardware and `pg_test_fsync`, builds catasqld in release mode and starts both servers. Then `infra/scripts/bench.sh` runs on the load generator: load, warm up, three fixed windows per configuration, open-loop runs, the balance invariant check, and `infra/scripts/bench_summary.py`.
- **Workloads:** `benchmarks/pgbench/` (schema with primary keys, loader, and the `select`, `update` and `tpcb` scripts). Smaller runs work locally against any two servers: `CATASQL_HOST=127.0.0.1 PGBENCH=$(which pgbench) SCALE=1 DURATION=3 RUNS=2 CLIENTS="1 4" RATE_CLIENTS=4 infra/scripts/bench.sh`.
- **Profiles:** `SCENARIO` picks the script run on the load generator (`infra/scripts/<scenario>.sh`, default: the stack name). With `SCENARIO=profile`, the server builds catasqld with frame pointers and installs `perf`. `infra/scripts/profile.sh` runs each pgbench case and, after a warm-up, has the server run `infra/scripts/profile-record.sh` over SSH (port 22 is open inside the VPC; the run's key is copied to the load generator). Per case, `results/profile/` gets functions by self and inclusive time, folded stacks and a flame graph, CPU per thread, and for write cases where the commit sequencer thread sleeps and for how long (`infra/scripts/offcpu_gaps.py`).
- **A/B and tuning:** with `BASE_REF=<git ref>` the Makefile uploads that commit too (`git archive`) and the server builds it into `target/base`. `SCENARIO=tune` (`infra/scripts/tune.sh`) restarts catasqld for each line of `CONFIGS`, on fresh data each time (old row versions are never collected yet, and they slow down later reads), and prints one TPS table. A line is a label plus arguments for `infra/scripts/catasqld-start.sh`: `--base` for the `BASE_REF` build, then environment such as the hidden tuning knobs `CATASQL_IO_THREADS` and `CATASQL_EVENT_INTERVAL`. Lines can also be separated by `;` (a newline does not survive `RUN_ENV`), e.g. `RUN_ENV="CONFIGS='base --base;patched'"`.
- **Write stalls:** a `CASES` entry `workload:clients@rate` runs pgbench at a fixed rate (`-R`) and its cell is the p99.9 latency in ms. After each configuration, the server's slow-commit lines go to `results/slow-commits.txt`. With `TRACE=1` in both `RUN_ENV` and `SERVER_ENV`, each fixed-rate case also runs `infra/scripts/trace-slow.sh` on the server: system calls over 30 ms per thread (`perf trace`), and the sequencer's and fjall workers' context switches and CPU samples with stacks (`*.stacks.txt.gz`).
- **Server setup:** `SERVER_ENV` passes environment to `infra/scripts/<stack>-server.sh`. For `bench`, `DATA_FS=xfs` formats `/data` as XFS instead of ext4, and `DATA_MOUNT` adds mount options (e.g. `data=writeback`).

## Guard rails against forgotten machines

| Layer | Mechanism |
|---|---|
| Terraform | `make all` runs `down` in a shell `trap` on exit, even on failure |
| Instance | `instance_initiated_shutdown_behavior = "terminate"` + user-data `shutdown -h +<max_minutes>` (default 240; soak 1,560) |
| Tags | `project=catasql`, `run_id`, `sha`, `owner`, `expires_at` on every resource |
| Reaper | A scheduled job (EventBridge + Lambda, or a nightly GitHub Action) terminates anything whose `expires_at` has passed and runs `terraform destroy` on stale workspaces |
| Budget | AWS Budgets alarm on monthly spend for `project=catasql` |

## Instance profiles (candidates to validate)

| Stack | Role | Candidate family | Purchase |
|---|---|---|---|
| `bench` | catasqld | Storage-optimized with local NVMe (e.g. `i4i`), x86 and Graviton variants | On-demand (stable results) |
| `bench` | Load generator | Compute-optimized (e.g. `c7i`) | On-demand |
| `stress` | catasqld + LazyFS / dm-flakey | General purpose with EBS + instance store | Spot |
| `jepsen` | 5 DB nodes + 1 control | General purpose, one cluster placement group | On-demand |
| `fuzz` | cargo-fuzz, SQLancer, long DST | Compute-optimized | Spot |
| `soak` | catasqld + loadgen, 24 h | Same as `bench` | On-demand |

Every report records the instance type, AMI ID, kernel, disk and measured fsync latency (see [Stress & benchmarks](/en/testing/stress.md)). Results from different instance types are never compared.

## Network and security

- Private subnets only. Access goes through **SSM Session Manager** (no inbound SSH, no public IPs). S3 is reached through a VPC endpoint.
- Security groups allow traffic only between the nodes of the same run.
- Test data is synthetic. No production data is ever copied to test machines.

## Terraform conventions

- State lives in an S3 backend with locking (`use_lockfile = true`). The state bucket is versioned and encrypted. It is the only long-lived resource, together with the artifacts bucket and the reaper.
- Provider and module versions are pinned in `versions.tf`.
- `terraform fmt -check`, `terraform validate` and `tflint` run in CI on changes to `infra/**`.
- No hard-coded account IDs or regions: they come from variables or `.env`.
