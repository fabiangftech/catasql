#!/usr/bin/env bash
# Scenario "tune" of the bench stack (make -C infra all STACK=bench
# SCENARIO=tune). Runs on the load generator: loads pgbench's data once,
# then for each catasqld configuration in CONFIGS restarts the server with
# that environment (infra/scripts/catasqld-start.sh, over SSH) and runs a
# short pgbench matrix. Prints one TPS table; output in results/tune.txt.
set -euo pipefail
TUNE_DURATION=${DURATION:-20} TUNE_WARMUP=${WARMUP:-5}
source infra/scripts/bench.sh # setup, load() and bench()
DURATION=$TUNE_DURATION WARMUP=$TUNE_WARMUP
CASES=${CASES:-"ping:1 select:1 select:16 select:64 update:16 update:64 tpcb:64"}
# One configuration per line: a label, then arguments for catasqld-start.sh
# (--base for the BASE_REF build, then environment for catasqld).
CONFIGS=${CONFIGS:-"base --base
default
cache-256 CATASQL_CACHE_MB=256
storage-8 CATASQL_STORAGE_THREADS=8 CATASQL_JOURNAL_MB=2048"}
srv() {
  ssh -n -i ~/.ssh/server_key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR "ubuntu@$CATASQL_HOST" "cd catasql && $*"
}

echo "== catasqld"
table=results/tune.txt
printf '%-12s' config > "$table"
for c in $CASES; do printf '%14s' "$c" >> "$table"; done
echo >> "$table"
while read -r label env; do
  [ -n "$label" ] || continue
  echo "== $label ${env:-}"
  # Fresh data for each configuration: writes leave old versions behind
  # (no MVCC garbage collection yet), which slow down later reads.
  srv ./infra/scripts/catasqld-start.sh --fresh $env
  load 5432 >/dev/null
  printf '%-12s' "$label" >> "$table"
  for c in $CASES; do
    workload=${c%%:*} clients=${c##*:}
    DURATION=$WARMUP bench catasql 5432 "$workload" "$clients" "$label.warmup" >/dev/null
    line=$(bench catasql 5432 "$workload" "$clients" "$label")
    echo "$line"
    tps=$(awk '/tps =/ {print $4}' <<<"$line")
    printf '%14.0f' "${tps:-0}" >> "$table"
  done
  echo >> "$table"
done <<<"$CONFIGS"
check catasql 5432 || true
rm -rf "$OUT"/*.logs
echo "== summary (TPS, ${DURATION}s per cell)"
cat "$table"
