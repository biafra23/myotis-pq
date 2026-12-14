# leanVM aggregate-proof verification in WebAssembly

Measured 2026-12-13. Reproduce with `./run.sh` (see the end of this file). The phone page built by it is also served at https://biafra23.github.io/myotis-pq/pq-bench/.

## Summary

- **The verifier builds for `wasm32-unknown-unknown` without any change to leanVM.** No patch was needed. The verifier crate is already portable (std only, no SIMD, no unsafe). The other crates it pulls in all have portable fallbacks, and the thread pool never starts on wasm because `available_parallelism()` fails there, so the pool falls back to 1 thread.
- **Verify time in wasm is about 60–75 ms for a 512-signer aggregate and about 95–105 ms for a 2→1 recursion proof** (Node 22 and headless Chromium 159 on this host). That is roughly **1.6–2× the native time on the same machine** (about 35–40 ms and 65 ms). simd128 (autovectorized only, no hand-written SIMD) gives 0–20 %, which is inside the noise on this busy 4-vCPU VPS.
- **Natively, this host is about 4.5× slower than the README's M4 Max**: 1,300 signatures at rate 1/4 verify in about 39 ms here, against 7.9 ms in the README. Expect a recent phone to land somewhere between these wasm numbers and 2× worse. That is a guess; the page measures it.
- **The real cost is the one-time setup, not the verify.** Before it can verify anything, the verifier compiles the aggregation guest from zkDSL source (`aggregation::unified_guest()`). In wasm this takes **about 6–7 s** and peaks at **156 MiB of Rust heap**. It keeps 101 MiB, and the wasm linear memory ends at 222 MiB. Natively the same step takes about 4 s and 186 MiB RSS. Once setup is done, one verify allocates only about 2 MiB more. On a phone, this setup (probably 10–20 s) and the ~220 MiB of memory are what matter. A precompiled or serialized guest bytecode would remove it, but that needs a change in leanVM (see "Not done / follow-ups").
- Every saved proof verifies in wasm. Every proof with one flipped byte, and every proof checked against a different message, is rejected (4 Node builds + 2 Chromium builds, 6 proofs each).

## Versions / host

- leanVM: https://github.com/leanEthereum/leanVM, commit `59d879e6acdcfd9c000f0a36a2bf18e453482fb4` (2026-12-13), dual licence **MIT OR Apache-2.0** (`LICENSE-MIT`, `LICENSE-APACHE`). leanXMSS parameters are explicitly *not final*. leanVM says it is not production ready.
- Host: a cloud VPS, AMD EPYC 7702P (Zen 2, AVX2 + PCLMULQDQ, no VPCLMULQDQ/AVX-512), 4 vCPU, 11 GiB RAM (about 9 GiB available), Ubuntu kernel 6.8. Other services were running (load average about 2 throughout), so timings are noisy at about ±15 %. Min values are the most stable.
- rustc 1.99.0; Node v22.23.5 (V8); headless Chromium 159.0.8154.6 (Playwright's cached build, run with playwright-core 1.66). No Firefox run on this host. binaryen wasm-opt version 132 (npm).

## Verifier entry point and public input

- Aggregation and recursion use the same entry point: `aggregation::AggregateProof::verify(&self, claims: &AggregateClaims) -> bool` (`crates/aggregation/src/proof.rs`), re-exported by `lean_vm`. It checks that the claim lists are sorted, then runs `verifier::verify_execution(unified_guest().bytecode(), public_input_bytes(statement_digest(claims, defer)), proof)`, and finally recomputes the deferred bytecode claim.
- Public input = the **full claims list**, not a digest: `AggregateClaims::to_bytes()` = u64 count, then (leanXMSS pubkey 36 B ‖ message 36 B) per signer, then the leanSPHINCS list (empty here) and the DA flag. For 512 signers that is 36,881 B, and for 1,300 it is 93,617 B. The verifier hashes it into a 32-byte statement digest itself. A recursion proof's claims are the union of its children's (here the same 1,300 (pk, msg) pairs as the 1,300-signer leaf).
- Proof bytes = `AggregateProof::to_bytes()` (the deferred bytecode claim, then the VM proof).
- wasm ABI (no wasm-bindgen; raw C exports): `alloc`, `dealloc`, `init() -> u32` (guest setup), `verify(proof_ptr, proof_len, claims_ptr, claims_len) -> u32` (1 valid, 0 invalid, 2/3 undecodable proof/claims), plus `heap_current`, `heap_peak` and `heap_reset_peak` from a counting allocator in the wrapper crate.

## What had to change to build for wasm

Nothing in leanVM. The changes are outside it:
- `wasm/` is a new cdylib wrapper crate (`aggregation` as a path dependency, `opt-level=3`, `lto="fat"`, `codegen-units=1`, `panic="abort"`) that exposes the ABI above and the counting global allocator. It lives outside the leanVM tree so that leanVM's `.cargo/config.toml` (`-C target-cpu=native`) does not apply to it.
- SIMD build: the same crate built with `RUSTFLAGS="-C target-feature=+simd128"`. That build contains about 19k v128 instructions; the plain build has none.
- The wasm module still contains the zkDSL compiler and the guest source, because the verifier compiles the guest at run time. That is why it is 1.3–1.6 MB.

### Native baseline (experimental prover, 4 threads; verifier is single-threaded)

| proof (sigs · rate) | log-inv-rate | proof size | public input (claims) | proving time | prover peak RSS | native verify median (min–max), run 1 | run 2 |
|---|---|---|---|---|---|---|---|
| 512 · 1/2 | 1 | 337,728 B (329.8 KiB) | 36,881 B | 3.30 s | 1.01 GiB | 39.3 (33.6–45.8) ms | 35.0 (32.3–39.7) ms |
| 512 · 1/4 | 2 | 244,032 B (238.3 KiB) | 36,881 B | 3.75 s | 1.26 GiB | 35.6 (31.3–43.2) ms | 40.2 (34.5–45.6) ms |
| 512 · 1/8 | 3 | 207,080 B (202.2 KiB) | 36,881 B | 4.91 s | 1.77 GiB | 33.3 (30.5–38.9) ms | 35.7 (31.8–43.1) ms |
| 512 · 1/16 | 4 | 186,752 B (182.4 KiB) | 36,881 B | 7.91 s | 2.97 GiB | 36.4 (29.1–43.7) ms | 48.8 (39.2–72.2) ms |
| 1300 · 1/4 | 2 | 244,800 B (239.1 KiB) | 93,617 B | 11.01 s | 3.51 GiB | 38.6 (32.6–42.3) ms | 40.1 (32.7–55.4) ms |
| 2→1 rec (2×650) · 1/2 | 1 | 315,744 B (308.3 KiB) | 93,617 B | 1.91 s | 0.80 GiB | 64.7 (59.8–76.6) ms | 65.6 (58.3–72.0) ms |
| leaf A (650 · 1/4), recursion input | 2 | 235,496 B | 46,817 B | 5.45 s | 1.84 GiB | 35.0 (32.3–39.5) ms | – |
| leaf B (650 · 1/4), recursion input | 2 | 235,080 B | 46,817 B | 6.12 s | 1.84 GiB | 40.1 (34.3–46.9) ms | – |

### Verify time: native vs wasm vs wasm+simd128 (median ms, min–max in brackets; 3 warm-ups + 20 runs)

| proof | native (run 2) | Node wasm (opt) | Node wasm+simd (opt) | Node wasm (no wasm-opt) | Node wasm+simd (no wasm-opt) | Chromium wasm | Chromium wasm+simd |
|---|---|---|---|---|---|---|---|
| 512 · 1/2 | 35.0 (32–40) | 75.7 (68–83) | 72.1 (69–90) | 71.7 (67–82) | 94.8 (85–124) | 66.6 (62–78) | 67.2 (60–79) |
| 512 · 1/4 | 40.2 (34–46) | 68.0 (60–76) | 63.2 (57–77) | 66.0 (58–77) | 62.0 (57–75) | 67.5 (56–98) | 58.2 (53–74) |
| 512 · 1/8 | 35.7 (32–43) | 77.4 (71–86) | 61.8 (59–84) | 74.2 (69–84) | 65.4 (57–72) | 76.5 (65–97) | 60.1 (51–64) |
| 512 · 1/16 | 48.8 (39–72) | 64.7 (60–78) | 60.9 (51–65) | 66.1 (58–76) | 59.7 (55–69) | 63.8 (54–73) | 56.0 (53–76) |
| 1300 · 1/4 | 40.1 (33–55) | 66.0 (62–72) | 82.5 (73–97) | 73.4 (66–95) | 60.6 (55–70) | not embedded | not embedded |
| 2→1 rec (2×650) · 1/2 | 65.6 (58–72) | 103.8 (89–120) | 93.3 (83–120) | 99.6 (89–111) | 97.6 (90–117) | 104.8 (93–171) | 97.0 (86–121) |

### Correctness in wasm (Node, all four builds; Chromium, both page builds)

All proofs accepted; every flipped-byte proof and every wrong-message check rejected: True

### Setup and memory (Node, opt builds; same for every proof)

- wasm: instantiate 0.3 ms; guest setup (`init`) 6269 ms; Rust heap peak during setup 155.5 MiB, kept after setup 100.9 MiB; linear memory after setup 222.25 MiB; after verifying 222.25 MiB; extra heap during one verify 1.92 MiB
- wasm+simd: instantiate 0.3 ms; guest setup (`init`) 6328 ms; Rust heap peak during setup 155.5 MiB, kept after setup 100.9 MiB; linear memory after setup 222.25 MiB; after verifying 222.25 MiB; extra heap during one verify 1.92 MiB
- Node init per proof/build ranged 5912–7223 ms.
- Chromium: plain: compile 5.6 ms, instantiate 0.4 ms, guest setup 6800 ms; simd128: compile 5.2 ms, instantiate 0.4 ms, guest setup 7063 ms ; whole page run 33 s
- Verify heap per proof (MiB): 512 · 1/2 2.14, 512 · 1/4 1.92, 512 · 1/8 1.83, 512 · 1/16 1.79, 1300 · 1/4 2.00, 2→1 rec (2×650) · 1/2 2.17

Notes on the numbers:
- The README's figures on an M4 Max are 7.9 ms (1,300 signatures, rate 1/4, 239.1 KiB) and 13.1 ms (2→1 recursion, 321.6 KiB). The 1,300-signer proof here is 239.1 KiB, matching the README. The recursion proof here is 308.3 KiB rather than 321.6 KiB, because the leaves are 650 signatures each, not 1,300.
- "1st" (first verify after setup) in wasm is about 60–125 ms. V8 compiles the module lazily (Liftoff compile in about 5 ms) and tiers up during the first runs.
- Proof size vs rate (512 signers): 1/2 → 330 KiB, 1/4 → 238 KiB, 1/8 → 202 KiB, 1/16 → 182 KiB. Verify time hardly depends on the rate. Proving time and prover memory grow with it (3.3 s / 1.0 GiB at 1/2 → 7.9 s / 3.0 GiB at 1/16 on this host).

### wasm sizes (bytes)

| build | raw | gzip -9 | brotli q11 |
|---|---|---|---|
| plain, before wasm-opt | 1,593,696 | 456,935 | 338,925 |
| plain, after wasm-opt -O3 | 1,361,733 | 429,200 | 323,333 |
| simd128, before wasm-opt | 1,584,783 | 461,300 | 346,447 |
| simd128, after wasm-opt -O3 | 1,394,913 | 429,433 | 327,146 |
| whole page (2 opt modules + 5 proofs + claims, base64) | 5,586,705 | 2,578,436 | 2,113,583 |

## Phone results

These are reports pasted back from the page's "Copy results" button. Times are medians in ms (min–max); there were 20 runs per proof after 3 warm-ups.

| device | build | 512 · 1/2 | 512 · 1/4 | 512 · 1/8 | 512 · 1/16 | 2→1 rec | guest setup | memory |
|---|---|---|---|---|---|---|---|---|
| Pixel 10 Pro Fold (Tensor G5), WebView Chrome 158, 8 cores, deviceMemory 8 (2026-12-14) | plain | 25.8 (25–37) | 22.9 (22–24) | 21.8 (21–23) | 20.9 (20–21) | 34.0 (33–35) | 2,597 ms | 155.5 MiB heap peak, 222 MiB wasm |
| same | simd128 | 23.4 (23–26) | 21.0 (21–22) | 20.0 (19–20) | 19.2 (19–20) | 32.0 (31–34) | 2,583 ms | same |
| iPhone 16e, Safari 27.2 (iOS 18.7), 4 cores reported (2026-12-14) | plain | 17 (16–19) | 15 (14–15) | 14 (13–15) | 14 (14–15) | 22 (21–24) | 1,887 ms | 155.5 MiB heap peak, 222 MiB wasm |
| same | simd128 | 19 (18–21) | 16 (15–17) | 15 (15–16) | 15 (14–15) | 24 (23–25) | 1,942 ms | same |
| MacBook Pro 2021 (M1 Max), Firefox 162 (2026-12-14) | plain | 28 (27–31) | 24 (23–25) | 23 (22–25) | 22 (22–24) | 37 (36–39) | 2,665 ms | 155.5 MiB heap peak, 222 MiB wasm |
| same | simd128 | 28 (25–30) | 24.5 (23–25) | 24 (23–26) | 23 (22–28) | 37.5 (36–40) | 2,680 ms | same |
| Pixel 7a, GrapheneOS Vanadium 157, JIT disabled (wasm interpreted) (2026-12-14) | plain | 853 (844–870) | 761 (749–782) | 724 (708–741) | 706 (693–728) | 1,158 (1,141–1,177) | 82,153 ms | 155.5 MiB heap peak, 222 MiB wasm |
| same | simd128 | 840 (836–895) | 796 (794–806) | 742 (711–762) | 743 (738–772) | 1,363 (1,310–1,534) | 82,247 ms | same |
| Pixel 7a, GrapheneOS Vanadium 157, JIT enabled (2026-12-14) | plain | 42.5 (42–45) | 37.7 (37–38) | 36.1 (36–37) | 35.0 (35–36) | 57.4 (57–58) | 4,548 ms | 155.5 MiB heap peak, 222 MiB wasm |
| same | simd128 | 45.5 (45–47) | 40.1 (39–41) | 38.2 (38–39) | 37.5 (37–38) | 60.9 (59–62) | 4,575 ms | same |

The Pixel 7a row is the no-JIT case. GrapheneOS's Vanadium browser disables the JavaScript JIT by default, so WebAssembly runs in an interpreter: about 35–50× slower than JIT'd wasm on the other phones, with an 82 s setup. With the JIT enabled for the site, the same phone takes 35–43 ms per proof and 4.5 s of setup, so the interpreter costs about 20× on one device, for verify and setup alike. On every device every proof was accepted and every flipped-byte and wrong-message check was rejected. A whole run took 11.5 s on the Pixel, 8.3 s on the iPhone and 12.4 s in Firefox on the MacBook 386.5 s on the Pixel 7a without JIT and 20.3 s with it. Safari's timer has 1 ms resolution. On the iPhone the simd128 build is slightly slower than the plain one, and the tab handled the 222 MiB of wasm memory without reloading.

## The phone page

- File: `out/index.html`, built by `page/build.py` (5.6 MB, about 2.1 MB brotli). It is self-contained: both wasm-opt'd modules, the four 512-signer proofs (rates 1/2…1/16), the 2→1 recursion proof and the two claims lists are embedded as base64. There are no external requests (checked in headless Chromium: zero non-file/blob requests) and no trackers.
- One button runs everything in a Web Worker: compile, instantiate, guest setup, then for each proof 1 first verify, 3 warm-ups and 20 measured runs, plus the negative checks. It then does the same for the simd128 build if the browser supports wasm SIMD. It shows the user agent, hardwareConcurrency, deviceMemory (if exposed) and SIMD support, plus two tables. Per proof: size, median/min/max/first ms, wasm memory and verify heap, checks. Per build: wasm size, compile, instantiate, guest setup ms, setup heap, memory after setup. "Copy results" copies a plain-text table with the JSON below it (falling back to a selectable textarea).
- The page states the leanVM commit and that the parameters are not final. It ran end to end in headless Chromium (412×915 viewport) in 33 s on this host.
- URL: https://biafra23.github.io/myotis-pq/pq-bench/ (served from the `gh-pages` branch of the fork). Paste the "Copy results" output into an issue or a message to add a device to these numbers.

## Not done / follow-ups

- No Firefox numbers and no Safari numbers. The phone page covers those.
- **Guest setup dominates in the browser** (about 6–7 s, 156 MiB peak, 101 MiB kept). A follow-up worth measuring is a leanVM change that ships the compiled guest (`isa::Program`, i.e. the `verifier::Bytecode` blocks + Fiat-Shamir IV + stacked bytecode) as precomputed data, or computes it in a build script, instead of compiling zkDSL at run time. That would also drop the zkDSL compiler from the wasm module. It changes `aggregation::unified_guest`, which is more than build plumbing, so I did not do it here.
- simd128 gains are small because leanVM's verifier has no explicit SIMD. Its field multiply (GF(2^64) carry-less arithmetic) runs as portable code, and wasm has no carry-less multiply instruction, so a big jump from SIMD is not expected.

## Files and how to reproduce

- `native/`: helper that proves N-signer aggregates with the experimental prover, saves proof and claims, and times native verification (`prove`, `recurse`, `verify`).
- `wasm/`: the cdylib wrapper (raw C ABI above, counting allocator). Both depend on leanVM by pinned git commit; nothing in leanVM is patched.
- `js/core.js`: the benchmark loop shared by Node and the page; `js/node-bench.js`: Node runner; `js/chromium-run.js`: headless Chromium runner.
- `page/template.html` + `page/build.py`: the self-contained phone page.
- `run.sh`: does all of it into `out/` (git-ignored): proofs, native verify, both wasm builds and wasm-opt, Node runs, the page, and a Chromium run when `CHROMIUM` points at a Chromium binary. Proofs are not committed (about 2 MB); `run.sh` regenerates them in about a minute.
