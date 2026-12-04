# ADR 0011 — Heavy tests on ephemeral AWS EC2 managed by Terraform

- Status: Accepted
- Date: 2026-12-04

## Context
Crash/durability tests, Jepsen, soak runs, fuzzing campaigns and macro benchmarks need real disks, several machines and stable hardware. Shared CI runners are too noisy and too small for this, and permanent machines cost money while idle and keep state between runs.

## Decision
- Heavy tests run on **temporary EC2 instances on AWS**, created and destroyed per run with **Terraform**.
- All infrastructure code lives in **`infra/`** (`modules/`, `stacks/`, `scripts/`, `images/`).
- Credentials:
  - **Locally:** `.env` at the repo root, which is git-ignored.
  - **In CI:** GitHub OIDC → IAM role. No long-lived keys.
- Guard rails:
  - `terraform destroy` in a trap;
  - instance self-termination timer;
  - `expires_at` tags plus a reaper job;
  - a budget alarm.
- Benchmarks use on-demand instances of a fixed type. Fault-tolerant jobs (fuzz, stress) use spot.

## Alternatives considered
| Option | Why not |
|---|---|
| GitHub-hosted runners only | Noisy neighbours, no instance-store NVMe, no multi-node clusters |
| Permanent self-hosted runners | Idle cost; state leaks between runs |
| Kubernetes (EKS) | Extra layer that distorts disk and network measurements; more to operate |
| Local VMs / Docker | Not representative for fsync, network partitions and performance |

## Consequences
- Runs are reproducible: same AMI, instance type and binary SHA.
- Every report records the infrastructure metadata.
- The Terraform state bucket, artifacts bucket and reaper are the only long-lived resources.
- AWS cost has to be monitored. Nightly stacks are sized to stay within budget.
