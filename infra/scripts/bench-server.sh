#!/usr/bin/env bash
# Runs on the bench server, inside the uploaded source tree. Mounts the
# local NVMe at /data, builds catasqld (release) and starts it on :5432,
# and starts a stock PostgreSQL 16 on :5433 on the same disk, as the
# reference. Writes the hardware record to results/server/.
set -euo pipefail
# SSH forwards the operator's locale (macOS sends LC_CTYPE=UTF-8, invalid here).
unset LC_CTYPE
export LANG=C.UTF-8 LC_ALL=C.UTF-8
PASSWORD=bench
mkdir -p results/server

echo "== waiting for cloud-init"
cloud-init status --wait >/dev/null || true

echo "== system packages"
sudo apt-get update -qq
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential pkg-config postgresql-16 >/dev/null
sudo systemctl stop postgresql
PROFILE=; [ "${SCENARIO:-bench}" = profile ] || [ -n "${TRACE:-}" ] && PROFILE=1
if [ -n "$PROFILE" ]; then
  echo "== perf"
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq linux-tools-common "linux-tools-$(uname -r)" >/dev/null \
    || sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq linux-tools-common linux-tools-aws >/dev/null
  sudo sysctl -q kernel.perf_event_paranoid=-1 kernel.kptr_restrict=0
  [ -d "$HOME/FlameGraph" ] || git clone -q --depth 1 https://github.com/brendangregg/FlameGraph "$HOME/FlameGraph"
  perf --version
fi

# DATA_FS picks the file system (ext4 or xfs); DATA_MOUNT adds mount options
# (e.g. data=writeback for ext4). Both systems share it.
DATA_FS=${DATA_FS:-ext4}
DATA_MOUNT=${DATA_MOUNT:+,$DATA_MOUNT}
echo "== local NVMe at /data ($DATA_FS, noatime$DATA_MOUNT)"
disk=$(lsblk -dnpo NAME,MODEL | awk '/Instance Storage/{print $1; exit}')
[ -n "$disk" ] || { echo "no instance-store disk"; lsblk; exit 1; }
if ! mountpoint -q /data; then
  case $DATA_FS in
    ext4) sudo mkfs.ext4 -q -F "$disk" ;;
    xfs) command -v mkfs.xfs >/dev/null || sudo apt-get install -y -qq xfsprogs >/dev/null
         sudo mkfs.xfs -q -f "$disk" ;;
    *) echo "unknown DATA_FS=$DATA_FS"; exit 1 ;;
  esac
  sudo mkdir -p /data
  sudo mount -o "noatime$DATA_MOUNT" "$disk" /data
fi
findmnt -no FSTYPE,OPTIONS /data
sudo chown ubuntu:ubuntu /data

echo "== hardware record"
{
  echo "instance_type: $(curl -s -H "X-aws-ec2-metadata-token: $(curl -s -X PUT http://169.254.169.254/latest/api/token -H 'X-aws-ec2-metadata-token-ttl-seconds: 60')" http://169.254.169.254/latest/meta-data/instance-type)"
  echo "cpu: $(lscpu | sed -n 's/^Model name: *//p') x $(nproc)"
  echo "memory_gib: $(free -g | awk '/Mem:/{print $2}')"
  echo "kernel: $(uname -r)"
  echo "os: $(. /etc/os-release && echo "$PRETTY_NAME")"
  echo "disk: $disk $(lsblk -dno MODEL,SIZE "$disk" | xargs) ext4 noatime"
  echo "postgresql: $(/usr/lib/postgresql/16/bin/postgres --version)"
} | tee results/server/hardware.txt
echo "== fsync latency (pg_test_fsync on /data)"
/usr/lib/postgresql/16/bin/pg_test_fsync -f /data/fsync.test -s 3 | tee results/server/fsync.txt
rm -f /data/fsync.test

echo "== rust toolchain + release build"
if ! command -v cargo >/dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none >/dev/null
fi
source "$HOME/.cargo/env"
rustup toolchain install >/dev/null
start=$SECONDS
# Profiling builds keep frame pointers, so perf can walk the stacks.
${PROFILE:+env RUSTFLAGS=-Cforce-frame-pointers=yes} cargo build --release --quiet -p catasql-server
echo "-- built in $((SECONDS - start))s"
if [ -d base ]; then # BASE_REF: the other side of an A/B comparison
  (cd base && CARGO_TARGET_DIR="$PWD/../target/base" cargo build --release --quiet -p catasql-server)
  echo "-- built base too"
fi
rustc --version | tee results/server/rustc.txt

echo "== catasqld on :5432"
CATASQL_PASSWORD=$PASSWORD infra/scripts/catasqld-start.sh --fresh

echo "== PostgreSQL 16 on :5433 (data on /data/pg)"
sudo pg_dropcluster --stop 16 main 2>/dev/null || true
sudo mkdir -p /data/pg && sudo chown postgres:postgres /data/pg
sudo pg_createcluster -q -d /data/pg -p 5433 16 main -- --auth-local=peer --auth-host=scram-sha-256 >/dev/null
sudo tee /etc/postgresql/16/main/conf.d/bench.conf >/dev/null <<CONF
listen_addresses = '*'
max_connections = 300
shared_buffers = 8GB
CONF
echo "host all all 10.0.0.0/8 scram-sha-256" | sudo tee -a /etc/postgresql/16/main/pg_hba.conf >/dev/null
sudo pg_ctlcluster 16 main start
sudo -u postgres psql -p 5433 -qc "CREATE ROLE catasql SUPERUSER LOGIN PASSWORD '$PASSWORD'" 
sudo -u postgres psql -p 5433 -qc "CREATE DATABASE catasql OWNER catasql"
sudo -u postgres psql -p 5433 -Atc "SELECT name || ' = ' || setting FROM pg_settings WHERE name IN ('shared_buffers','synchronous_commit','fsync','wal_sync_method','default_transaction_isolation','max_connections')" \
  | tee results/server/postgresql.txt

for port in 5432 5433; do
  for i in $(seq 1 30); do pg_isready -q -h 127.0.0.1 -p $port && break; sleep 1; done
  pg_isready -h 127.0.0.1 -p $port
done
