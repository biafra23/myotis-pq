#!/usr/bin/env bash
# Generate every fixture set the tests and RESULTS.md use. Resumable: proofs are cached
# in fixtures/proof-cache. About 30 minutes on 4 vCPUs (AMD EPYC 7702P).
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target-native}"
RUSTFLAGS="-C target-cpu=native" cargo build --release -p pq-sync-sim
SIM="$CARGO_TARGET_DIR/release/pq-sync-sim"
$SIM chain --out fixtures/k32 --cadence 32 --slots 512
$SIM chain --out fixtures/k8 --cadence 8 --slots 256
$SIM chain --out fixtures/k1 --cadence 1 --slots 96
# 13 period hand-overs (14 periods of 4 epochs).
$SIM chain --out fixtures/catchup --cadence 32 --slots 1792
$SIM subnets --out fixtures/subnets
