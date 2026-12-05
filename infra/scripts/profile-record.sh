#!/usr/bin/env bash
# Runs on the bench server (over SSH from the load generator) while a
# workload is running: records catasqld for SECONDS and writes the reports
# to results/profile/<name>.*:
#
#   .report.txt     functions by self time (perf report)
#   .callers.txt    functions by inclusive time, the cumulative view
#   .folded / .svg  folded stacks and flame graph
#   .threads.txt    per-thread CPU (top -H), and .vmstat.txt, every 5 s
#   .sequencer.txt  (with "sequencer") where the commit sequencer thread
#                   sleeps, and for how long (offcpu_gaps.py)
#
# Usage: profile-record.sh <name> <seconds> [sequencer]
set -euo pipefail
unset LC_CTYPE
export LANG=C.UTF-8 LC_ALL=C.UTF-8
name=$1 secs=$2 seq=${3:-}
out=results/profile; data=/data/perf
mkdir -p "$out" "$data"
pid=$(pidof catasqld)
fg="$HOME/FlameGraph"

pids=()
sudo perf record -q -F 999 -g -p "$pid" -o "$data/$name.data" -- sleep "$secs" 2>/dev/null &
pids+=($!)
if [ -n "$seq" ]; then
  tid=$(ps -T -p "$pid" -o spid=,comm= | awk '$2 ~ /^catasql-sequen/ {print $1; exit}')
  sudo perf record -q -e sched:sched_switch -g -t "$tid" -o "$data/$name.seq.data" -- sleep "$secs" 2>/dev/null &
  pids+=($!)
fi
top -H -b -w 200 -d 5 -n $((secs / 5)) -p "$pid" | grep -E '^ *[0-9]+ |^top -' > "$out/$name.threads.txt" &
top_pid=$!
vmstat -w 5 $((secs / 5 + 1)) | sed 's/^/vmstat /' > "$out/$name.vmstat.txt"
wait "$top_pid" "${pids[@]}" || true

sudo chown ubuntu "$data"/*
perf report -i "$data/$name.data" --stdio --no-children --percent-limit 0.3 2>/dev/null \
  | grep -v '^$' > "$out/$name.report.txt"
perf report -i "$data/$name.data" --stdio --children -g none --percent-limit 1 2>/dev/null \
  | grep -v '^$' > "$out/$name.callers.txt"
perf script -i "$data/$name.data" 2>/dev/null | "$fg/stackcollapse-perf.pl" > "$out/$name.folded"
"$fg/flamegraph.pl" --title "catasqld: $name" --width 1600 "$out/$name.folded" > "$out/$name.svg"
if [ -n "$seq" ]; then
  perf script -i "$data/$name.seq.data" 2>/dev/null \
    | python3 infra/scripts/offcpu_gaps.py "$secs" > "$out/$name.sequencer.txt"
fi
rm -f "$data/$name".*data
echo "-- profiled $name ($secs s): $(wc -l < "$out/$name.folded") distinct stacks"
