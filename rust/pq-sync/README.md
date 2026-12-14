# pq-sync: a post-quantum sync committee for light clients (prototype)

**Experimental prototype for review. Not production code.** It depends on
[leanVM](https://github.com/leanEthereum/leanVM) pinned to one unstable commit
(`59d879e6acdcfd9c000f0a36a2bf18e453482fb4`, MIT OR Apache-2.0, used as a git dependency and not
vendored). leanXMSS parameters at that commit are explicitly not final. Nothing in the Myotis
engine depends on this directory: `rust/Cargo.toml` excludes it.

## The question

The `pq` branch of consensus-specs replaces BLS with leanXMSS and aggregates signatures in leanVM
STARK proofs. It also removes the sync committee (EIP-8390), which takes away the only thing an
Altair light client (Myotis, Helios, Lodestar's light client, wallets) follows the chain with. This
directory checks in code whether the sync committee can be kept instead. Can a light client:

- verify a post-quantum sync committee
- on a phone, in wasm
- at a bandwidth and CPU cost it can carry?

And what does the beacon chain pay for it: proving time, block bytes, rewards?

## Design in brief

- **Keep Altair; change only what BLS forces.**
  - `SyncCommittee` holds 512 leanXMSS public keys of 36 bytes each, with no aggregate key, because XMSS keys do not aggregate.
  - In `SyncAggregate`, the 96-byte BLS signature becomes a leanVM proof (about 240 KB at log-inverse rate 2) of the statement "every participating key signed this message".
  - Bootstrap, updates, branches, the 2/3 threshold and the period hand-over follow Altair, with the differences listed below. Messages use the pq branch's 36-byte `compute_signing_root` (root ‖ 4 zero bytes).
- **Cadence K.**
  - A committee signature is in a block only when `slot % K == 0`, with K = 1, 8 or 32.
  - Altair's timing is kept: the committee signs the block root of slot s-1 during slot s-1, using the committee of slot s's period.
  - Each signature is paid for the K slots it stands for, so total issuance stays at Altair's ceiling.
  - XMSS leaves are spent once per K slots instead of once per slot.
- **Duplicate seats.**
  - With EIP-7251 one validator can hold several of the 512 seats.
  - All seats of one key must carry the same participation bit. A mix is invalid (`StatementError::InconsistentDuplicateSeats`).
  - The proof's statement is the sorted, de-duplicated set of participating keys. Sorting by bytes is leanVM's order.
  - The 2/3 threshold counts seats, as in Altair.
  - See `lightclient/src/statement.rs`.
- **Following the head between cadence slots (informative).**
  - A client can check proposer-signed headers. The proposer index comes from `proposer_lookahead` in the state of a block the committee already verified, the anchor. The proposer's key comes from `validators[i].pubkey` in the same state, with a Merkle branch.
  - The header's XMSS signature is checked directly, which takes about 3 KB and under a millisecond.
  - A header is accepted only if its parent is the committee-verified head or a proposer-signed head already held, and only if its slot is not after the client's current slot.
  - `head()` reports such heads as unconfirmed until a committee update reaches them. That update drops every head that does not build on its attested block.
  - Two different headers for one slot signed by the same proposer are reported as `ProposerEquivocation`. The first header and every head built on it are dropped, and the slot is refused until a committee update passes it. This is detection only, not slashing.
- **Toy state, real SSZ.**
  - Containers, hashing, Merkle branches and the leanVM proofs are real.
  - The `BeaconState` is an 8-field stand-in with the fields a light client proves against, so the generalized indices differ from mainnet's (`types::state`).
  - The [consensus-specs feature](https://github.com/biafra23/consensus-specs/tree/pq-sync-committee) specifies the real containers.

## Differences from Altair's light client (prototype simplifications)

- **No `best_valid_update` and no force-update timeout.** If finality does not reach period P+1 before period P+2 starts, the store gets stuck: every later update is `WrongPeriod`, and the client must bootstrap again.
- **Every update needs 2/3 of the seats.** There is no separate lower safety threshold for the best-update path, because that path does not exist here.
- **The cadence check is a format check only.** `signature_slot` is not covered by the proof, just as in Altair, so a relabelled slot can at most select another committee, and the proof then fails.
- **No `current_slot` check for updates.** It exists only for proposer-signed headers.
- **The genesis finalized header.** As in Altair, it is accepted as the empty header against a zero checkpoint root. The toy chain commits the genesis block's root, not zero, while nothing is finalized after slot 0.

## Layout

- `lightclient/`, crate `myotis-pq-sync`: the verifier.
  - `bootstrap`, `process_update` and `process_proposer_header` are in `store.rs`; SSZ and Merkle code in `ssz.rs`; the containers in `types.rs`; the duplicate-seat statement in `statement.rs`.
  - It builds for `wasm32-unknown-unknown` and `wasm32-wasip1`. It needs `std`, because leanVM's verifier does.
  - The only proof system it links is leanVM's verifier (`AggregateProof::verify`, `lean_xmss::verify`). The prover is not linked into this crate.
- `sim/`, binary `pq-sync-sim`: a deterministic toy beacon chain that plays every other role.
  - It has 2,048 validators. Eight hold 512 ETH and so sit in several seats.
  - It samples committees per period, signs every block by its proposer, and has aggregators prove every K-th block's aggregate.
  - It runs `process_sync_aggregate` (the same statement and verifier, plus Altair rewards) on each block.
  - It writes what a full node would serve: bootstrap, full, finality and optimistic updates, proposer-signed headers, and some deliberately bad messages.
  - Its `subnets` mode compares one 512-signer proof with four 128-signer proofs merged by recursion.
- `lightclient/tests/fixtures.rs`: replays the fixtures through the verifier, natively and in wasm.
- `lightclient/examples/catchup.rs`: the catch-up and head-following measurement.
- `wasm-bench/`: the standalone leanVM wasm verify benchmark and phone page (its own README).
- `RESULTS.md`: the numbers.

## Running it

Rust as pinned by `rust/rust-toolchain.toml`, plus `rustup target add wasm32-wasip1 wasm32-unknown-unknown` and Node 20 or later.

```bash
cd rust/pq-sync
cargo test --release                          # unit tests; fixture tests skip until fixtures exist
RUSTFLAGS="-C target-cpu=native" cargo run --release -p pq-sync-sim -- chain --out fixtures/smoke --cadence 32 --slots 64   # ~30 s
cargo test --release                          # now every negative test runs against fixtures/smoke
./scripts/run-sims.sh                         # all runs: K=32/8/1, the 13-period catch-up, 4x128 subnets (~30 min on 4 vCPUs)
cargo test --release                          # replays all of them
./scripts/test-wasm.sh                        # the same tests, then the catch-up measurement, in wasm under Node
cargo run --release --example catchup -- fixtures/catchup   # native catch-up measurement
```

`fixtures/` is git-ignored. Proofs are cached in `fixtures/proof-cache`, so an interrupted run resumes where it stopped. The simulator is deterministic, so the same flags reproduce the same chain. Proving times vary with the machine.

The browser benchmark is in `wasm-bench/`: `./wasm-bench/run.sh`. A built copy of the page is at
https://biafra23.github.io/myotis-pq/pq-bench/.

## Not covered

- Slashing for proposer or committee equivocation (only detected).
- Gossip and the aggregation network: the subnet measurement covers only the proving side.
- Real `BeaconState` generalized indices.
- A precompiled leanVM guest: today the verifier compiles it from source at start-up, taking several seconds and about 150 MiB (see RESULTS.md).
- Production hardening: constant-time code, fuzzing, DoS limits beyond the SSZ size bounds.
