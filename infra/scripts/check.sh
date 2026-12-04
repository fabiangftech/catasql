#!/usr/bin/env bash
# Runs on the EC2 node, inside the uploaded source tree.
# Installs the toolchain, then the same checks as the local inner loop.
set -euo pipefail

echo "== waiting for cloud-init"
cloud-init status --wait >/dev/null || true

echo "== system packages"
sudo apt-get update -qq
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential pkg-config >/dev/null

echo "== rust toolchain"
if ! command -v cargo >/dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none >/dev/null
fi
source "$HOME/.cargo/env"
rustup toolchain install   # reads rust-toolchain.toml

status=0
step() {
  local name=$1; shift
  echo "== $name"
  local start=$SECONDS
  if "$@"; then
    echo "-- $name: ok ($((SECONDS - start))s)"
  else
    echo "-- $name: FAILED ($((SECONDS - start))s)"
    status=1
  fi
}

step fmt cargo fmt --all --check
step clippy cargo clippy --workspace --all-targets -- -D warnings
step deny bash -c 'cargo install --locked --quiet cargo-deny && cargo deny check'
step test cargo test --workspace --no-fail-fast
step crash env CATASQL_CRASH_CYCLES="${CATASQL_CRASH_CYCLES:-30}" CATASQL_SEED="${CATASQL_SEED:-7}" \
  cargo test -p catasql-tests --test crash -- --nocapture

echo "== nproc=$(nproc) mem=$(free -g | awk '/Mem:/{print $2}')G"
exit $status
