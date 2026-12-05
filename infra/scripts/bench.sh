#!/usr/bin/env bash
# Runs on the bench load generator, inside the uploaded source tree.
# CATASQL_HOST is the server's private IP: catasqld on :5432, stock
# PostgreSQL 16 on :5433 (infra/scripts/bench-server.sh).
#
# For each system: load pgbench's data at SCALE, then for each workload and
# client count a WARMUP, then RUNS fixed windows of DURATION seconds
# (closed loop: as fast as the clients go). Then open-loop runs at a fixed
# rate (half of catasqld's closed-loop throughput at RATE_CLIENTS), the same
# rate for both systems. Finally the balance invariant is checked.
set -euo pipefail
# SSH forwards the operator's locale (macOS sends LC_CTYPE=UTF-8, invalid here).
unset LC_CTYPE
export LANG=C.UTF-8 LC_ALL=C.UTF-8
: "${CATASQL_HOST:?set by the Makefile}"
SCALE=${SCALE:-10}
DURATION=${DURATION:-30}
WARMUP=${WARMUP:-10}
RUNS=${RUNS:-3}
CLIENTS=${CLIENTS:-"1 16 64"}
# Retries of 40001 (pgbench 15+). Empty: no retries (older pgbench).
MAX_TRIES=${MAX_TRIES-1000}
# Open loop: this many clients, at half the closed-loop rate with as many.
RATE_CLIENTS=${RATE_CLIENTS:-16}
# Systems to measure; "catasql" alone compares against an earlier baseline.
SYSTEMS=${SYSTEMS:-"catasql postgres"}
export PGPASSWORD=bench
OUT=results/pgbench
mkdir -p "$OUT"

if [ -z "${PGBENCH:-}" ]; then # set PGBENCH to run outside the bench stack
  echo "== waiting for cloud-init"
  cloud-init status --wait >/dev/null || true
  echo "== pgbench"
  sudo apt-get update -qq
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq postgresql-client-16 python3 >/dev/null
  # postgresql-client-16 does not ship pgbench on Ubuntu; postgresql-16 does.
  PGBENCH=$(ls /usr/lib/postgresql/*/bin/pgbench 2>/dev/null | tail -1 || true)
  if [ -z "$PGBENCH" ]; then
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq postgresql-16 >/dev/null
    sudo systemctl stop postgresql
    PGBENCH=$(ls /usr/lib/postgresql/*/bin/pgbench | tail -1)
  fi
fi
$PGBENCH --version | tee results/pgbench-version.txt
{
  echo "git: ${CATASQL_GIT_SHA:-unknown}"
  echo "scale: $SCALE  duration: ${DURATION}s  warmup: ${WARMUP}s  runs: $RUNS  clients: $CLIENTS"
  echo "loadgen: $(nproc) vCPU, $(lscpu 2>/dev/null | sed -n 's/^Model name: *//p')"
  # Latency-bound cases (few clients) depend on it: record it every run.
  echo "rtt_ms: $(ping -q -c 50 -i 0.2 "$CATASQL_HOST" 2>/dev/null | sed -n 's|^rtt.* = [0-9.]*/\([0-9.]*\)/.*|\1|p') (ping avg of 50)"
} | tee results/setup.txt

url() { echo "postgresql://catasql@$CATASQL_HOST:$1/catasql?sslmode=disable"; }

load() { # port
  local u; u=$(url "$1")
  psql "$u" -X -q -v ON_ERROR_STOP=1 -f benchmarks/pgbench/schema.sql
  local start=$SECONDS
  python3 benchmarks/pgbench/load.py "$SCALE" | psql "$u" -X -q -v ON_ERROR_STOP=1
  echo "-- loaded scale $SCALE in $((SECONDS - start))s"
}

# bench <system> <port> <workload> <clients> <run> [extra pgbench args]
bench() {
  local system=$1 port=$2 workload=$3 clients=$4 run=$5; shift 5
  local name="$system.$workload.c$clients.$run" jobs=$(( clients < 8 ? clients : 8 ))
  local dir="$OUT/$name.logs"; mkdir -p "$dir"
  $PGBENCH -n -M prepared -s "$SCALE" -f "benchmarks/pgbench/$workload.sql" \
    -c "$clients" -j "$jobs" -T "$DURATION" ${MAX_TRIES:+--max-tries=$MAX_TRIES} \
    -l --sampling-rate=0.05 --log-prefix="$dir/tx" "$@" "$(url "$port")" > "$OUT/$name.txt" 2>&1 || true
  printf '%-40s %s\n' "$name" "$(grep -E '^tps' "$OUT/$name.txt" || tail -1 "$OUT/$name.txt")"
}

closed_loop() { # system port workloads...
  local system=$1 port=$2; shift 2
  for workload in "$@"; do
    for c in $CLIENTS; do
      DURATION=$WARMUP bench "$system" "$port" "$workload" "$c" warmup >/dev/null
      for r in $(seq 1 "$RUNS"); do bench "$system" "$port" "$workload" "$c" "r$r"; done
    done
  done
}

open_loop() { # system port workload rate
  for r in $(seq 1 "$RUNS"); do bench "$1" "$2" "$3" "$RATE_CLIENTS" "rate$4.r$r" -R "$4"; done
}

check() { # system port. Plain queries: CataSQL has no subqueries yet.
  local u; u=$(url "$2")
  q() { psql "$u" -X -At -v ON_ERROR_STOP=1 -c "$1"; }
  local accounts tellers branches all hot rows ok=f
  accounts=$(q "SELECT coalesce(sum(abalance), 0) FROM pgbench_accounts")
  tellers=$(q "SELECT coalesce(sum(tbalance), 0) FROM pgbench_tellers")
  branches=$(q "SELECT coalesce(sum(bbalance), 0) FROM pgbench_branches")
  all=$(q "SELECT coalesce(sum(delta), 0) FROM pgbench_history")
  hot=$(q "SELECT coalesce(sum(delta), 0) FROM pgbench_history WHERE tid > 0")
  rows=$(q "SELECT count(*) FROM pgbench_history")
  if [ -n "$all" ] && [ "$accounts" = "$all" ] && [ "$tellers" = "$hot" ] && [ "$branches" = "$hot" ]; then ok=t; fi
  echo "$1 balances consistent: $ok (history rows: $rows; accounts $accounts = history $all; tellers $tellers = branches $branches = $hot)" \
    | tee -a results/invariants.txt
  [ "$ok" = t ]
}

median_tps() { # file glob; at least 2, so half of it is a valid rate
  { grep -h '^tps' $1 2>/dev/null || true; } | awk '{print $3}' | sort -n \
    | awk '{a[NR]=$1} END {m = NR ? int(a[int((NR+1)/2)]) : 0; print (m < 2 ? 2 : m)}'
}

# Sourced by other scenarios (profile.sh) for the setup and helpers above.
[ "${BASH_SOURCE[0]}" = "$0" ] || return 0

status=0
echo "== catasqld"
load 5432
closed_loop catasql 5432 select update tpcb
CLIENTS=1 closed_loop catasql 5432 ping # round trip floor: SELECT 1
rate_select=$(( $(median_tps "$OUT/catasql.select.c$RATE_CLIENTS.r[0-9].txt") / 2 ))
rate_update=$(( $(median_tps "$OUT/catasql.update.c$RATE_CLIENTS.r[0-9].txt") / 2 ))
open_loop catasql 5432 select "$rate_select"
open_loop catasql 5432 update "$rate_update"
check catasql 5432 || status=1

if [[ " $SYSTEMS " == *" postgres "* ]]; then
echo "== PostgreSQL 16 (default: READ COMMITTED)"
load 5433
psql "$(url 5433)" -X -q -c "VACUUM ANALYZE"
closed_loop postgres 5433 select update tpcb
CLIENTS=1 closed_loop postgres 5433 ping
open_loop postgres 5433 select "$rate_select"
open_loop postgres 5433 update "$rate_update"
echo "== PostgreSQL 16 at REPEATABLE READ (CataSQL's default level)"
export PGOPTIONS='-c default_transaction_isolation=repeatable\ read'
closed_loop postgres-rr 5433 tpcb
unset PGOPTIONS
check postgres 5433 || status=1
fi

echo "== summary"
python3 infra/scripts/bench_summary.py "$OUT" results/summary.json results/summary.md
rm -rf "$OUT"/*.logs
cat results/summary.md
exit $status
