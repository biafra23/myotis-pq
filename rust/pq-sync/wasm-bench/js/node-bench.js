const fs = require('fs'); const path = require('path'); const zlib = require('zlib');
const { benchProof } = require('./core.js');
const { performance } = require('perf_hooks');
(async () => {
  const [wasmPath, proofDir, ...names] = process.argv.slice(2);
  const bytes = fs.readFileSync(wasmPath);
  let t0 = performance.now();
  const module = await WebAssembly.compile(bytes);
  const compileMs = performance.now() - t0;
  const out = { wasm: path.basename(wasmPath), node: process.version, compileMs, results: [] };
  for (const n of names) {
    const proof = new Uint8Array(fs.readFileSync(path.join(proofDir, n + '.proof')));
    const claims = new Uint8Array(fs.readFileSync(path.join(proofDir, n + '.claims')));
    const r = await benchProof(module, proof, claims, { now: () => performance.now() });
    out.results.push({ name: n, proofBytes: proof.length, ...r });
  }
  console.log(JSON.stringify(out));
})().catch(e => { console.error(e); process.exit(1); });
