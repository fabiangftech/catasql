#!/usr/bin/env bash
# Smoke test for a CataSQL image: health check, SQL through psql, SIGTERM
# shutdown, and persistence across a restart on the same named volume.
#
# Usage: deploy/docker/smoke.sh <image>   (needs docker and psql)
set -euo pipefail

image="${1:?usage: smoke.sh <image>}"
name="catasql-smoke-$$"
volume="catasql-smoke-$$"
port="${CATASQL_SMOKE_PORT:-55433}"
url="postgresql://catasql:pencil@127.0.0.1:$port/catasql"

cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker volume rm -f "$volume" >/dev/null 2>&1 || true
}
trap cleanup EXIT

start() {
  docker run -d --name "$name" -p "127.0.0.1:$port:5432" \
    -e CATASQL_PASSWORD=pencil -v "$volume:/var/lib/catasql" "$image" >/dev/null
  for _ in $(seq 1 60); do
    status="$(docker inspect -f '{{.State.Health.Status}}' "$name")"
    if [[ "$status" == healthy ]]; then return 0; fi
    if [[ "$(docker inspect -f '{{.State.Running}}' "$name")" != true ]]; then break; fi
    sleep 1
  done
  echo "container did not become healthy (status: ${status:-?})"
  logs
  exit 1
}

sql() { psql "$url" -X -v ON_ERROR_STOP=1 -At -c "$1"; }
# Captured first: with pipefail, `cmd | grep -q` fails when cmd exits non-zero
# or dies of SIGPIPE after grep stops reading.
logs() { docker logs "$name" 2>&1; }

echo "--- first start"
start
version="$(sql "SELECT version()")"
[[ "$version" == *CataSQL* ]] || { echo "unexpected version(): $version"; exit 1; }
sql "CREATE TABLE smoke (id BIGINT PRIMARY KEY, note TEXT)"
sql "INSERT INTO smoke VALUES (1, 'persisted'), (2, 'too')"
[[ "$(sql "SELECT note FROM smoke WHERE id = 1")" == persisted ]]
# Wrong password is refused with 28P01.
if out="$(PGPASSWORD=wrong psql "postgresql://catasql@127.0.0.1:$port/catasql" -X -c "SELECT 1" 2>&1)"; then
  echo "wrong password was accepted"; exit 1
fi
# pgwire capitalises the message ("Password authentication failed").
[[ "${out,,}" == *"password authentication failed"* ]] || { echo "unexpected auth error: $out"; exit 1; }

echo "--- graceful stop (SIGTERM)"
docker stop -t 30 "$name" >/dev/null
[[ "$(docker inspect -f '{{.State.ExitCode}}' "$name")" == 0 ]] || { echo "non-zero exit"; logs; exit 1; }
[[ "$(logs)" == *"catasqld: stopped"* ]] || { echo "no clean shutdown"; logs; exit 1; }
docker rm "$name" >/dev/null

echo "--- restart on the same volume"
start
[[ "$(sql "SELECT note FROM smoke WHERE id = 2")" == too ]]
# The bootstrap password only applies on first start.
[[ "$(logs)" == *"roles already exist"* ]] || { echo "bootstrap ran twice"; logs; exit 1; }

echo "image smoke test ok"
