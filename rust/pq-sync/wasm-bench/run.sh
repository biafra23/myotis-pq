#!/usr/bin/env bash
# leanVM verify benchmark: native prover/verifier, two wasm builds, Node and Chromium runs,
# and the self-contained phone page. Everything goes to wasm-bench/out (git-ignored).
# Needs: Rust with wasm32-unknown-unknown, Node >= 20, npm (binaryen + playwright-core are
# installed locally into out/tools), and a Chromium for the headless run (CHROMIUM=path).
set -euo pipefail
cd "$(dirname "$0")"
H=$PWD; O=$H/out; mkdir -p $O/proofs $O/build $O/tools
export CARGO_TARGET_DIR=$O/target

# 1. Proofs (native, experimental prover). Remove out/proofs to regenerate.
(cd native && RUSTFLAGS="-C target-cpu=native" cargo build --release)
N=$O/target/release/pqbench-native
if [ ! -f $O/proofs/rec2to1_r1.proof ]; then
  $N prove $O/proofs xmss1300_r2 1300 2
  for r in 1 2 3 4; do $N prove $O/proofs xmss512_r$r 512 $r; done
  $N prove $O/proofs leafA_650_r2 650 2 0
  $N prove $O/proofs leafB_650_r2 650 2 650
  $N recurse $O/proofs rec2to1_r1 1 leafA_650_r2 leafB_650_r2
fi
for p in xmss512_r1 xmss512_r2 xmss512_r3 xmss512_r4 xmss1300_r2 rec2to1_r1; do $N verify $O/proofs $p; done | tee $O/native-verify.jsonl

# 2. wasm: plain and simd128, then wasm-opt.
[ -x $O/tools/node_modules/.bin/wasm-opt ] || (cd $O/tools && npm init -y >/dev/null && npm i binaryen playwright-core >/dev/null)
REMAP="--remap-path-prefix=$HOME=/home"
(cd wasm && RUSTFLAGS="$REMAP" cargo build --release --target wasm32-unknown-unknown --target-dir $O/target-wasm)
(cd wasm && RUSTFLAGS="$REMAP -C target-feature=+simd128" cargo build --release --target wasm32-unknown-unknown --target-dir $O/target-wasm-simd)
cp $O/target-wasm/wasm32-unknown-unknown/release/pqbench_wasm.wasm $O/build/verifier.wasm
cp $O/target-wasm-simd/wasm32-unknown-unknown/release/pqbench_wasm.wasm $O/build/verifier-simd.wasm
F="--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals"
$O/tools/node_modules/.bin/wasm-opt -O3 $F $O/build/verifier.wasm -o $O/build/verifier.opt.wasm
$O/tools/node_modules/.bin/wasm-opt -O3 --enable-simd $F $O/build/verifier-simd.wasm -o $O/build/verifier-simd.opt.wasm

# 3. Node.
for w in verifier verifier-simd verifier.opt verifier-simd.opt; do
  node js/node-bench.js $O/build/$w.wasm $O/proofs xmss512_r1 xmss512_r2 xmss512_r3 xmss512_r4 xmss1300_r2 rec2to1_r1
done | tee $O/node-results.jsonl

# 4. Phone page, then a headless Chromium run of it.
python3 page/build.py "${BENCH_HOST:-the benchmark host}"
[ -z "${CHROMIUM:-}" ] || node js/chromium-run.js | tee $O/chromium-results.json
echo "page: $O/index.html"
