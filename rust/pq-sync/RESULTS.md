# Results

Measured 2026-12-14 on a cloud VPS: AMD EPYC 7702P with 4 vCPUs and 11 GiB RAM, Linux 6.8, rustc 1.99.1, Node 22. Other work was running at the same time, so timings are noisy (roughly ±15 %). leanVM is at commit `59d879e6`, with the experimental prover built with `-C target-cpu=native` and log-inverse rate 2 (code rate 1/4). The simulator setup (see `fixtures/*/config.json`):
- 2,048 validators, eight of them with 512 ETH;
- 90 % of committee members sign;
- 32 slots per epoch and **4 epochs per period** (mainnet has 256), so 14 periods fit into 1,792 slots.

Everything below can be regenerated with `scripts/run-sims.sh`, `cargo test --release`, `scripts/test-wasm.sh` and `cargo run --release --example catchup -- fixtures/<run>`.

## Correctness

All 18 fixture tests and the 1 unit test pass, both natively and in wasm (wasm32-wasip1 under Node's WASI, V8). Fixture runs:

| run | cadence K | slots | aggregates | what the tests do with it |
|---|---|---|---|---|
| `k32` | 32 | 512 | 16 | replay every full update plus every proposer-signed header in between |
| `k8` | 8 | 256 | 32 | same |
| `k1` | 1 | 96 | 96 | same; the first update has the empty genesis finalized header |
| `catchup` | 32 | 1,792 | 56 | **13 period hand-overs** using only the last update of each period; also the replay |
| `smoke` | 32 | 64 | 2 | the negative tests (any run works) |

Negative tests, all rejected with the expected error:
- **Participation:** 341 of 512 seats is rejected and 342 is accepted.
- **Proof:** a flipped proof byte and a truncated proof are rejected.
- **Statement:**
  - a wrong message (attested body changed);
  - a wrong committee (one participating key replaced);
  - a bit set for a seat that did not sign.
- **Duplicate seats:** one seat of a multi-seat key cleared while another stays set gives `InconsistentDuplicateSeats`. Clearing all of its seats gives an invalid proof. The statement holds each key once.
- **Branches:** bad finality and next-committee branches, a forged next committee, a wrong trusted root, and a bad bootstrap branch.
- **Slots and periods:**
  - a non-cadence `signature_slot`;
  - an update two periods ahead;
  - a next-period update before the next committee is known;
  - a replayed update (`NotNewer`);
  - a next committee that contradicts the stored one.
- **Proposer headers:**
  - signed by the wrong key;
  - a wrong proposer index;
  - bad lookahead and validator branches;
  - an unknown anchor;
  - outside the lookahead;
  - a future slot;
  - an unknown parent;
  - **equivocation**: both headers and the child of the first are dropped from the head, and the slot is refused afterwards.
- **Malformed SSZ:** truncated input, a wrong offset, the wrong container kind, and an oversized proof.

## Wire bytes

| object | bytes | of which |
|---|---|---|
| full update (next committee + finality) | **260,528–262,352** | proof 241,568–243,392 (93 %), next committee 18,432 (512 × 36), headers 224, branches 224, bits 64, other 16 |
| finality update | ~242,000 | proof + 2 headers + finality branch |
| optimistic update | ~241,800 | proof + 1 header |
| bootstrap | 18,640 | header, committee, branch |
| proposer-signed header | **3,130** | header 112, XMSS signature 1,894, pubkey 36, lookahead chunk + branch 256, validator branch 800, anchor root 32 |

For comparison, Altair with BLS: a full update is about 25 KB, of which the 96-byte signature is a tiny part. Here the proof is about 93 % of every update, and its size hardly depends on K or on the number of signers (390 ± 10 distinct signers in every run).

The per-day figures below are scaled to mainnet: 7,200 slots a day, and a period of 8,192 slots, about 27.3 h.

| client following… | K = 32 | K = 8 | K = 1 |
|---|---|---|---|
| every committee update (optimistic) | 225/day × 242 KB = **54 MB/day** | 900/day = 218 MB/day | 7,200/day = 1.74 GB/day |
| plus a proposer-signed header every slot | +22.5 MB/day | +22.5 MB/day | (not needed) |
| finality only (one update per epoch at most) | ≤ 225/day = ≤ 54 MB/day | same | same |
| **catch-up after 14 days offline** | about 13 full updates + bootstrap = **3.4 MB** | same (one per period) | same |

Measured catch-up (`catchup` run, the last full update of each period): 15 updates over 13 hand-overs plus the bootstrap, **3,947,072 bytes**.

## Light-client verify time

The `catchup` example times setup separately from the per-update verify. The 13-period catch-up then follows 31 proposer-signed headers.

| | native (x86_64) | wasm (Node 22, V8) |
|---|---|---|
| leanVM guest setup, once (`warm_up`) | 4.2–4.4 s | 5.5–6.8 s |
| bootstrap | 0.4 ms | 7–9 ms |
| one update (decode + branches + statement + proof) | median **41 ms** (max 50) | median **65–68 ms** (max 94) |
| 13-period catch-up, 15 updates (excluding setup) | 636 ms | **1.0 s** |
| one proposer-signed header (decode + 2 branches + XMSS verify) | 0.05 ms | 0.16 ms |

Memory: the leanVM verifier in wasm peaks at about 156 MiB of heap during guest setup and keeps 101 MiB after it, so wasm linear memory is 222 MiB. One verify then needs about 2 MiB more. These figures come from `wasm-bench/`; the light client adds only the store, about 40 KB for two committees and the anchors.

**On a phone** (first device report from the benchmark page, 2026-12-14): a Pixel 10 Pro Fold (Google Tensor G5, a 2025 flagship) in an in-app WebView (Chrome 158), 8 cores, `deviceMemory` 8. A 512-signer proof verifies in a median of **19–26 ms** (SIMD build 19–23 ms). A 2→1 recursion proof takes 32–34 ms. Guest setup takes **2.6 s**. Memory matches the server: 155.5 MiB peak heap during setup and 222 MiB of wasm memory, plus about 2 MiB per verify. Every flipped-byte and wrong-message check was rejected. This phone is 2–3× faster than the server VPS in wasm. On that phone, the 13-period catch-up's 15 updates would take about 0.4 s after setup. **An iPhone 16e** (Safari 27.2, WebKit's wasm engine) is faster still. A 512-signer proof takes a median of **14–17 ms**, a recursion proof 22 ms, and guest setup **1.9 s**. Memory is the same, and every negative check was rejected. On a MacBook Pro 2021 (M1 Max) in Firefox 162 (SpiderMonkey), it takes 22–28 ms per 512-signer proof and 2.7 s of setup, so all three major wasm engines run it. **Without a JIT** it still works, but slowly. On a Pixel 7a in GrapheneOS's Vanadium browser, which disables the JIT by default, wasm is interpreted: 0.7–0.85 s per 512-signer proof and **82 s of setup**, with the same memory and all checks correct. A light client there would need about 1.5 minutes to start and under a second per update. With the JIT enabled for the site, the same Pixel 7a (a 2023 mid-range phone) takes **35–43 ms** per proof and **4.5 s** of setup, so the interpreter costs about 20×.

Browser numbers from the same verifier are in `wasm-bench/README.md`: 55–75 ms per 512-signer proof in headless Chromium. Phones can be measured at https://biafra23.github.io/myotis-pq/pq-bench/.

## Beacon-chain side

### Proving one aggregate

This is 512 seats, with about 390 distinct keys signing (90 % participation, duplicate seats collapsed). The prover is the experimental one, on 4 threads.

| run | proofs | prove mean | min | max | proof size mean |
|---|---|---|---|---|---|
| k32 | 16 | 4.12 s | 3.22 s | 6.46 s | 242,692 B |
| k8 | 32 | 3.90 s | 3.00 s | 5.11 s | 243,244 B |
| k1 | 96 | 3.90 s | 2.97 s | 6.90 s | 243,109 B |
| catchup | 56 | 3.14 s | 2.72 s | 3.84 s | 242,936 B |

Prover peak RSS for 512 signers at rate 1/4 is 1.26 GiB (`wasm-bench/README.md`). With K = 1 a proof is due every 12 s, and 3–4 s on 4 vCPUs fits that. pq's validator guide gives aggregators a 2.4 s window, and this host does not meet it. Signing one committee message with leanXMSS takes 8–11 ms per signature on this host.

Block processing (`process_sync_aggregate` in the simulator: statement, leanVM verify, rewards) takes a mean of 38–43 ms per aggregate.

### 512 signers: one proof, or 4 × 128 merged by recursion

From `pq-sync-sim subnets`: 512 distinct keys, two rounds.

| | round 0 | round 1 |
|---|---|---|
| one 512-signer proof | 5.93 s, 243,904 B, verify 34 ms | 4.39 s, verify 49 ms |
| four 128-signer proofs (one per subnet) | 1.63 / 1.55 / 1.76 / 1.59 s | 1.97 / 1.63 / 1.32 / 1.48 s |
| merge of the four (one recursion step) | 4.92 s | 4.51 s |
| merged proof | 230,088 B, verify 53 ms | verify 79 ms |
| wall time with subnets in parallel (slowest leaf + merge) | **6.7 s** | **6.5 s** |
| sequential on one machine | 11.5 s | 10.9 s |

The merged proof proves the same statement, the full 512-key claims, and checks with the same verifier. Recursion lets aggregators split the work by subnet. It does not shorten the critical path on this host, because the merge step alone takes about 4.5–5 s.

### Rewards (Altair formulas, `SYNC_REWARD_WEIGHT = 2`)

A participant earns `max_participant_reward × K` per signature, so each signature is paid for the K slots it stands for and total issuance matches Altair's ceiling:

| K | participant reward per signature | proposer reward per included seat |
|---|---|---|
| 32 | 32,512 gwei | 4,644 gwei |
| 8 | 8,128 gwei | 1,161 gwei |
| 1 | 1,016 gwei | 145 gwei |

These are toy-chain values for 2,048 validators. Aggregators get no reward in this design, and the 2/64 weight is a ceiling for discussion, not a proposal.

## Limits of these numbers

- The `BeaconState` is a toy with 8 fields, so the branches are shorter than mainnet's by a few nodes, a few hundred bytes per object.
- The periods are 4 epochs long. That changes how many periods fit into a run, not the cost of one update.
- One host with 4 vCPUs. Phones still need to be measured (see the benchmark page).
- leanVM's prover is experimental and its XMSS parameters are not final. The proof sizes and times will move.
