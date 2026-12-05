#!/usr/bin/env bash
# Scenario "tune" of the bench stack (make -C infra all STACK=bench
# SCENARIO=tune). Runs on the load generator: loads pgbench's data once,
# then for each catasqld configuration in CONFIGS restarts the server with
# that environment (infra/scripts/catasqld-start.sh, over SSH) and runs a
# short pgbench matrix. Prints one TPS table; output in results/tune.txt.
# A case is workload:clients, or workload:clients@rate for a fixed rate
# (pgbench -R): its cell is then the p99.9 latency in ms, the measure of
# write stalls. The server's slow-commit lines go to results/slow-commits.txt.
set -euo pipefail
TUNE_DURATION=${DURATION:-30} TUNE_WARMUP=${WARMUP:-5}
source infra/scripts/bench.sh # setup, load() and bench()
DURATION=$TUNE_DURATION WARMUP=$TUNE_WARMUP
CASES=${CASES:-"select:64 update:64 tpcb:64 update:16@9000 update:64@20000"}
# One configuration per line: a label, then arguments for catasqld-start.sh
# (--base for the BASE_REF build, then environment for catasqld).
CONFIGS=${CONFIGS:-"default
storage-8 CATASQL_STORAGE_THREADS=8
journal-2g CATASQL_JOURNAL_MB=2048
memtable-256 CATASQL_MEMTABLE_MB=256 CATASQL_JOURNAL_MB=2048"}
# ";" also separates configurations (a newline does not survive RUN_ENV).
CONFIGS=${CONFIGS//;/$'\n'}
# p99.9 latency in ms of a fixed-rate run, counted from each transaction's
# scheduled start (as infra/scripts/bench_summary.py does).
p999_ms() {
  python3 - "$1" <<'PY'
import glob, os, sys
us = []
for path in glob.glob(os.path.join(sys.argv[1], "tx*")):
    for line in open(path):
        p = line.split()
        if len(p) >= 7 and p[2].isdigit() and p[6].isdigit():
            us.append(int(p[2]) + int(p[6]))
us.sort()
print(round(us[min(len(us) - 1, int(0.999 * (len(us) - 1)))] / 1000, 1) if us else "-")
PY
}
srv() {
  ssh -n -i ~/.ssh/server_key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR "ubuntu@$CATASQL_HOST" "cd catasql && $*"
}

echo "== catasqld"
table=results/tune.txt
printf '%-12s' config > "$table"
for c in $CASES; do printf '%16s' "$c" >> "$table"; done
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
    spec=${c%%@*} rate=
    [[ $c == *@* ]] && rate=${c##*@}
    workload=${spec%%:*} clients=${spec##*:}
    DURATION=$WARMUP bench catasql 5432 "$workload" "$clients" "$label.warmup" >/dev/null
    if [ -n "$rate" ]; then
      run="rate$rate.$label"
      # TRACE=1: also record catasqld's slow system calls during the run.
      [ -n "${TRACE:-}" ] && srv ./infra/scripts/trace-slow.sh "$label.$workload.c$clients" "$DURATION" &
      line=$(bench catasql 5432 "$workload" "$clients" "$run" -R "$rate")
      wait
      echo "$line"
      p999=$(p999_ms "$OUT/catasql.$workload.c$clients.$run.logs")
      printf '%13s ms' "$p999" >> "$table"
    else
      line=$(bench catasql 5432 "$workload" "$clients" "$label")
      echo "$line"
      tps=$(awk '/tps =/ {print $4}' <<<"$line")
      printf '%16.0f' "${tps:-0}" >> "$table"
    fi
  done
  echo >> "$table"
  echo "== $label" >> results/slow-commits.txt
  srv 'sudo journalctl --no-pager -o cat _SYSTEMD_INVOCATION_ID=$(systemctl show -p InvocationID --value catasqld) | grep "slow commit" || true' \
    >> results/slow-commits.txt
done <<<"$CONFIGS"
check catasql 5432 || true
rm -rf "$OUT"/*.logs
echo "== summary (TPS, ${DURATION}s per cell)"
cat "$table"
