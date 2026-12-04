#!/usr/bin/env bash
# Runs the stock-driver smoke tests (pgjdbc, pgx, psycopg, node-postgres)
# against a fresh catasqld. Drivers whose toolchain is missing are skipped,
# unless CATASQL_REQUIRE_ALL=1 (CI).
#
# Usage: tests/conformance/stock/run.sh [path/to/catasqld]
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
bin="${1:-$root/target/debug/catasqld}"
port="${CATASQL_SMOKE_PORT:-55432}"
work="$(mktemp -d)"
pgjdbc_version=42.7.8

if [[ ! -x "$bin" ]]; then
  (cd "$root" && cargo build -q -p catasql-server)
fi

CATASQL_PASSWORD=pencil "$bin" --data-dir "$work/data" --listen "127.0.0.1:$port" >"$work/catasqld.log" 2>&1 &
server=$!
cleanup() {
  kill "$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

for _ in $(seq 1 50); do
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then break; fi
  sleep 0.2
done

url="postgresql://catasql:pencil@127.0.0.1:$port/catasql"
failed=()
skipped=()

run() { # name, required tool, command...
  local name="$1" tool="$2"; shift 2
  if ! command -v "$tool" >/dev/null; then
    skipped+=("$name"); return
  fi
  echo "--- $name"
  if ! "$@"; then failed+=("$name"); fi
}

java_smoke() {
  local jar="$work/postgresql-$pgjdbc_version.jar"
  curl -sSfL -o "$jar" "https://repo1.maven.org/maven2/org/postgresql/postgresql/$pgjdbc_version/postgresql-$pgjdbc_version.jar"
  CATASQL_URL="jdbc:postgresql://127.0.0.1:$port/catasql" java -cp "$jar" "$here/java/Smoke.java"
}
go_smoke() { (cd "$here/go" && CATASQL_URL="$url" go run .); }
python_smoke() {
  python3 -m venv "$work/venv"
  "$work/venv/bin/pip" -q --disable-pip-version-check install -r "$here/python/requirements.txt"
  CATASQL_URL="$url" "$work/venv/bin/python" -I "$here/python/smoke.py"
}
node_smoke() {
  (cd "$here/typescript" && npm ci --no-audit --no-fund --silent && CATASQL_URL="$url" node smoke.mjs)
}

run pgjdbc java java_smoke
run pgx go go_smoke
run psycopg python3 python_smoke
run node-postgres node node_smoke

if ((${#skipped[@]})); then
  echo "skipped (toolchain missing): ${skipped[*]}"
  if [[ "${CATASQL_REQUIRE_ALL:-0}" == 1 ]]; then failed+=("${skipped[@]}"); fi
fi
if ((${#failed[@]})); then
  echo "FAILED: ${failed[*]}"
  echo "--- catasqld log"; cat "$work/catasqld.log"
  exit 1
fi
echo "all stock drivers ok"
