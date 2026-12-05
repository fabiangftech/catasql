#!/usr/bin/env bash
# Scenario "profile" of the bench stack (make -C infra all STACK=bench
# SCENARIO=profile). Runs on the load generator: loads pgbench's data into
# catasqld, then for each case runs pgbench and, after a warm-up, has the
# server record catasqld with perf (infra/scripts/profile-record.sh).
# Reports land in the server's results/profile/, pgbench output here.
set -euo pipefail
source infra/scripts/bench.sh # setup, load() and bench()
WARM=${WARM:-15}
RECORD=${RECORD:-30}
srv() {
  ssh -n -i ~/.ssh/server_key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
    -o LogLevel=ERROR "ubuntu@$CATASQL_HOST" "cd catasql && $*"
}

# profile <name> <workload> <clients> [sequencer] [-- extra pgbench args]
profile() {
  local name=$1 workload=$2 clients=$3 seq=${4:-}; shift $(( $# < 4 ? $# : 4 ))
  [ "${1:-}" = -- ] && shift
  DURATION=$(( WARM + RECORD + 5 )) bench catasql 5432 "$workload" "$clients" "$name" "$@" &
  local load_pid=$!
  sleep "$WARM"
  srv ./infra/scripts/profile-record.sh "$name" "$RECORD" "$seq" || echo "-- profile $name failed"
  wait "$load_pid"
}

echo "== catasqld (profiling build)"
load 5432
profile select-c1 select 1
profile select-c64 select 64
profile update-c64 update 64 sequencer
# The stalls showed most clearly at a fixed rate (p99.9 541 ms in the baseline).
RECORD=60 profile update-rate update 16 sequencer -- -R 4866
profile tpcb-c64 tpcb 64 sequencer
check catasql 5432 || true
rm -rf "$OUT"/*.logs
