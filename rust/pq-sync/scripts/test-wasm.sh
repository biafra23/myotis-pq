#!/usr/bin/env bash
# Runs the light-client tests and the catch-up measurement in WebAssembly (V8, via
# Node's WASI). Needs `rustup target add wasm32-wasip1` and Node >= 20.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export CARGO_TARGET_WASM32_WASIP1_RUNNER="node $PWD/scripts/wasi-runner.mjs"
cargo test --release -p myotis-pq-sync --target wasm32-wasip1 "$@"
for run in catchup k32; do
  [ -f fixtures/$run/config.json ] || continue
  cargo run --release -q -p myotis-pq-sync --target wasm32-wasip1 --example catchup -- /fixtures/$run
done
