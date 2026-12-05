#!/usr/bin/env bash
# Runs on the bench server: for <seconds>, records
#   - every system call of catasqld longer than MIN_MS (default 30), with its
#     thread (results/<name>.slow-syscalls.txt): shows what a stalled commit
#     waits on (an fsync, a lock (futex) or a sleep);
#   - the sequencer's and fjall workers' context switches and on-CPU samples,
#     with stacks (results/<name>.stacks.txt.gz, `perf script` text): shows
#     who holds that lock and what it is doing meanwhile.
# Needs perf and a frame-pointer build (TRACE=1 at server setup).
# Usage: trace-slow.sh <name> <seconds>
set -euo pipefail
name=$1 secs=$2 min=${MIN_MS:-30}
mkdir -p results
pid=$(pgrep -x catasqld)
tids=$(ps -T -p "$pid" -o spid=,comm= | awk '$2 ~ /^(catasql-sequen|fjall:)/ {print $1}' | paste -sd, -)
data=$(mktemp -d)
sudo perf record -q -e sched:sched_switch -e cpu-clock -F 499 -g -t "$tids" -o "$data/p.data" -- sleep "$secs" 2>/dev/null &
rec=$!
{
  echo "# threads"
  ps -T -p "$pid" -o spid=,comm=
  echo "# system calls over $min ms (duration in ms)"
  sudo timeout -s INT "$secs" perf trace -p "$pid" --duration "$min" 2>&1 || true
} > "results/$name.slow-syscalls.txt"
wait "$rec" || true
sudo perf script -i "$data/p.data" -F comm,tid,time,event,ip,sym 2>/dev/null | gzip > "results/$name.stacks.txt.gz"
sudo rm -rf "$data"
echo "-- traced $name: $(grep -c ' ms' "results/$name.slow-syscalls.txt" || true) slow system calls"
