#!/usr/bin/env bash
# Runs on the bench server: (re)starts catasqld as the systemd unit
# "catasqld" on :5432 with data in /data/catasql (kept across restarts).
# Arguments are extra environment for it, e.g. CATASQL_IO_THREADS=6;
# leading flags: --fresh starts from an empty data directory, --base runs
# the BASE_REF build (target/base) instead of the working tree's.
set -euo pipefail
sudo systemctl stop catasqld 2>/dev/null || true
sudo systemctl reset-failed catasqld 2>/dev/null || true
bin="$PWD/target/release/catasqld"
while [ $# -gt 0 ]; do
  case $1 in
    --fresh) rm -rf /data/catasql ;;
    --base) bin="$PWD/target/base/release/catasqld" ;;
    *) break ;;
  esac
  shift
done
# The same memory budget as the bench's PostgreSQL (shared_buffers = 8GB).
# Builds older than the flag ignore it.
setenv=(--setenv=CATASQL_PASSWORD="${CATASQL_PASSWORD:-bench}" --setenv=CATASQL_CACHE_MB=8192)
for kv in "$@"; do setenv+=(--setenv="$kv"); done
sudo systemd-run -q --unit=catasqld --uid=ubuntu --property=LimitNOFILE=65536 "${setenv[@]}" \
  "$bin" --data-dir /data/catasql --listen 0.0.0.0:5432
for _ in $(seq 1 30); do pg_isready -q -h 127.0.0.1 -p 5432 && exit 0; sleep 1; done
echo "catasqld did not come up"; sudo journalctl -u catasqld --no-pager | tail -20; exit 1
