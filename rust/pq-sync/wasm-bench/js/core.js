// Shared benchmark core for Node and browsers. Raw C-ABI wasm exports: alloc, dealloc, init, verify, heap_*.
function putBytes(ex, bytes) { const p = ex.alloc(bytes.length); new Uint8Array(ex.memory.buffer, p, bytes.length).set(bytes); return p; }

// Verify one proof on an instance whose init() already ran: first call, warm-ups, measured runs.
async function benchInstance(ex, proof, claims, opts) {
  const now = opts.now, warm = opts.warmups ?? 3, runs = opts.runs ?? 20;
  const pp = putBytes(ex, proof), cp = putBytes(ex, claims);
  const verify = () => ex.verify(pp, proof.length, cp, claims.length);
  ex.heap_reset_peak();
  const heapBefore = ex.heap_current();
  let t0 = now();
  const first = verify();
  const firstVerifyMs = now() - t0;
  const heapVerifyPeak = ex.heap_peak() - heapBefore;
  for (let i = 0; i < warm; i++) if (verify() !== 1) throw new Error('warm-up verify failed');
  const times = [];
  for (let i = 0; i < runs; i++) {
    t0 = now();
    const r = verify();
    times.push(now() - t0);
    if (r !== 1) throw new Error('verify returned ' + r);
  }
  ex.dealloc(pp, proof.length); ex.dealloc(cp, claims.length);
  times.sort((a, b) => a - b);
  const medianMs = runs % 2 ? times[(runs - 1) / 2] : (times[runs / 2 - 1] + times[runs / 2]) / 2;
  return { valid: first === 1, firstVerifyMs, medianMs, minMs: times[0], maxMs: times[runs - 1],
           heapVerifyPeakMiB: heapVerifyPeak / 1048576, peakMemMiB: ex.memory.buffer.byteLength / 1048576 };
}

// Fresh instance per proof (Node runs): instantiate, init, then benchInstance.
async function benchProof(module, proof, claims, opts) {
  const now = opts.now;
  let t0 = now();
  const inst = await WebAssembly.instantiate(module, {});
  const instantiateMs = now() - t0;
  const ex = inst.exports;
  t0 = now();
  ex.init();
  const initMs = now() - t0;
  const setup = { instantiateMs, initMs, memAfterInitMiB: ex.memory.buffer.byteLength / 1048576,
                  heapInitPeakMiB: ex.heap_peak() / 1048576, heapAfterInitMiB: ex.heap_current() / 1048576 };
  const r = await benchInstance(ex, proof, claims, opts);
  return { ...setup, ...r, neg: negativeOn(ex, proof, claims) };
}

// Correct proof accepted (1); proof with one flipped byte and proof against a different message rejected (0).
function negativeOn(ex, proof, claims) {
  const run = (p, c) => {
    const a = putBytes(ex, p), b = putBytes(ex, c);
    const r = ex.verify(a, p.length, b, c.length); ex.dealloc(a, p.length); ex.dealloc(b, c.length); return r;
  };
  const flipped = proof.slice(); flipped[Math.floor(flipped.length / 2)] ^= 0x01;
  // Claims: u64 count, then (pubkey, message) pairs, then u64 0 (no leanSPHINCS) and byte 0 (no DA root).
  // Every signer signed the same message: flip its last byte in every pair (keeps the list sorted by pubkey).
  const wrongMsg = claims.slice();
  const nX = Number(new DataView(claims.buffer, claims.byteOffset).getBigUint64(0, true));
  const pairLen = (claims.length - 8 - 8 - 1) / nX;
  for (let i = 0; i < nX; i++) wrongMsg[8 + (i + 1) * pairLen - 1] ^= 0x01;
  return { correct: run(proof, claims), flippedProofByte: run(flipped, claims), wrongMessage: run(proof, wrongMsg) };
}
if (typeof module !== 'undefined') module.exports = { benchProof, benchInstance, negativeOn };
