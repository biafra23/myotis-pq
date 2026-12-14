//! The toy chain and everything a full node would serve to a light client.

use crate::P;
use aggregation::{AggregateClaims, AggregateProof, OutputClaims};
use lean_xmss::{LeanXmssExpandedSecretKey, LeanXmssPublicKey, LeanXmssSignature};
use myotis_pq_sync::ssz::{self, Root};
use myotis_pq_sync::*;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct Options {
    pub out: PathBuf,
    pub cadence: u64,
    pub slots: u64,
    pub epochs_per_period: u64,
    pub validators: usize,
    pub participation: f64,
    pub rate: usize,
}

const SLOTS_PER_EPOCH: u64 = 32;
/// Validators `0..HEAVY` hold 512 ETH (consolidated, EIP-7251) and so are sampled into
/// several seats; the rest hold 32 ETH.
const HEAVY: usize = 8;
const MAX_EFFECTIVE_BALANCE_ETH: u64 = 2048;
const GWEI: u64 = 1_000_000_000;
// Altair reward constants.
const BASE_REWARD_FACTOR: u64 = 64;
const SYNC_REWARD_WEIGHT: u64 = 2;
const PROPOSER_WEIGHT: u64 = 8;
const WEIGHT_DENOMINATOR: u64 = 64;

fn balance_eth(v: usize) -> u64 {
    if v < HEAVY { 512 } else { 32 }
}

/// splitmix64: deterministic, seedable, no dependency.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Balance-weighted sampling as in `get_next_sync_committee_indices` (acceptance by
/// effective balance), with repetition allowed.
fn sample(rng: &mut Rng, n: usize, count: usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let cand = (rng.next() % n as u64) as usize;
        if balance_eth(cand) * 255 >= MAX_EFFECTIVE_BALANCE_ETH * (rng.next() % 256) {
            out.push(cand);
        }
    }
    out
}

struct Validator {
    pubkey: Pubkey,
    sk: LeanXmssExpandedSecretKey,
    next_leaf: u32,
}

impl Validator {
    fn take_leaf(&mut self) -> u32 {
        let l = self.next_leaf;
        assert!(self.sk.leaf_indices().contains(&l), "leaf budget exceeded");
        self.next_leaf += 1;
        l
    }
}

/// What the chain needs per slot to answer light-client requests later.
struct Snapshot {
    fields: [Root; 8],
    finalized_epoch: u64,
    lookahead_chunks: Vec<Root>,
}

struct World {
    cfg: Config,
    n: usize,
    committees: Vec<Vec<usize>>,
    validators: Vec<Validator>,
    validator_roots: Vec<Root>,
    validators_root: Root,
    headers: Vec<BeaconBlockHeader>,
    roots: Vec<Root>,
    snapshots: Vec<Snapshot>,
}

impl World {
    fn committee(&self, period: u64) -> SyncCommittee {
        SyncCommittee {
            pubkeys: self.committees[period as usize]
                .iter()
                .map(|&v| self.validators[v].pubkey)
                .collect(),
        }
    }

    fn proposer(&self, slot: u64) -> usize {
        let mut rng = Rng::new(0x5107 ^ slot);
        sample(&mut rng, self.n, 1)[0]
    }

    fn lookahead(&self, slot: u64) -> Vec<u64> {
        let first = self.cfg.epoch(slot) * SLOTS_PER_EPOCH;
        (0..PROPOSER_LOOKAHEAD_LEN as u64)
            .map(|i| self.proposer(first + i) as u64)
            .collect()
    }

    fn participates(&self, signature_slot: u64, v: usize, p: f64) -> bool {
        Rng::new(0xC0FFEE ^ (signature_slot << 20) ^ v as u64).unit() < p
    }

    fn header_at(&self, slot: u64) -> BeaconBlockHeader {
        self.headers[slot as usize]
    }

    fn field_branch(&self, slot: u64, field: usize) -> Vec<Root> {
        ssz::branch(
            &self.snapshots[slot as usize].fields,
            state::DEPTH as usize,
            field,
        )
    }

    fn finality_branch(&self, slot: u64) -> Vec<Root> {
        let s = &self.snapshots[slot as usize];
        let mut b = vec![ssz::u64_root(s.finalized_epoch)];
        b.extend(self.field_branch(slot, 3));
        b
    }

    fn finalized_header(&self, slot: u64) -> BeaconBlockHeader {
        self.header_at(self.snapshots[slot as usize].finalized_epoch * SLOTS_PER_EPOCH)
    }

    fn validator_branch(&self, slot: u64, v: usize) -> Vec<Root> {
        let mut b = vec![ssz::u64_root(balance_eth(v) * GWEI)];
        b.extend(ssz::branch(
            &self.validator_roots,
            VALIDATOR_REGISTRY_LIMIT_LOG as usize,
            v,
        ));
        b.push(ssz::u64_root(self.n as u64));
        b.extend(self.field_branch(slot, 2));
        b
    }

    fn lookahead_branch(&self, slot: u64, chunk: usize) -> Vec<Root> {
        let mut b = ssz::branch(&self.snapshots[slot as usize].lookahead_chunks, 4, chunk);
        b.extend(self.field_branch(slot, 6));
        b
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn now_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// Prove one statement (or load it from the cache). `entries` hold one signature per
/// distinct key, in any order.
fn prove(
    cache: &Path,
    message: &Message,
    mut entries: Vec<(Pubkey, LeanXmssSignature)>,
    rate: usize,
) -> (Vec<u8>, Option<f64>) {
    entries.sort_by_key(|a| a.0);
    let mut id = message.to_vec();
    entries.iter().for_each(|(pk, _)| id.extend(pk));
    id.extend((rate as u64).to_le_bytes());
    let path = cache.join(format!("{}.proof", hex(&ssz::bytes_root(&id))));
    if let Ok(bytes) = std::fs::read(&path) {
        return (bytes, None);
    }
    let raw = entries
        .into_iter()
        .map(|(pk, sig)| (LeanXmssPublicKey::from_bytes(&pk), *message, sig))
        .collect();
    let t = Instant::now();
    let (_, proof, _) =
        aggregation::aggregate::<P>(&[], raw, vec![], None, OutputClaims::All, rate)
            .expect("aggregates");
    let ms = now_ms(t);
    let bytes = proof.to_bytes();
    write(&path, &bytes);
    (bytes, Some(ms))
}

/// Altair's sync-committee rewards, with each signature paid for the `cadence`
/// slots it stands for (so a slower cadence keeps the same issuance ceiling).
fn rewards(n: usize, cadence: u64) -> (u64, u64) {
    let total_gwei: u64 = (0..n).map(|v| balance_eth(v) * GWEI).sum();
    let increments = total_gwei / GWEI;
    let per_increment = GWEI * BASE_REWARD_FACTOR / total_gwei.isqrt();
    let max_participant =
        per_increment * increments * SYNC_REWARD_WEIGHT / WEIGHT_DENOMINATOR / SLOTS_PER_EPOCH;
    let participant = max_participant / SYNC_COMMITTEE_SIZE as u64 * cadence;
    let proposer = participant * PROPOSER_WEIGHT / (WEIGHT_DENOMINATOR - PROPOSER_WEIGHT);
    (participant, proposer)
}

pub fn run(o: &Options) {
    let t_all = Instant::now();
    let cfg = Config {
        slots_per_epoch: SLOTS_PER_EPOCH,
        epochs_per_period: o.epochs_per_period,
        cadence: o.cadence,
        fork_version: [0x50, 0x51, 0, 0],
        genesis_validators_root: ssz::bytes_root(b"pq-sync toy chain"),
    };
    let periods = cfg.period(o.slots) + 2;
    let committees: Vec<Vec<usize>> = (0..=periods)
        .map(|p| sample(&mut Rng::new(0x5C ^ p), o.validators, SYNC_COMMITTEE_SIZE))
        .collect();
    let cadence_slots: Vec<u64> = (1..=o.slots).filter(|s| s % o.cadence == 0).collect();

    // Pass 1: how many leaves each validator signs at, so every key is pruned to them.
    let mut world_lite = World {
        cfg: cfg.clone(),
        n: o.validators,
        committees,
        validators: vec![],
        validator_roots: vec![],
        validators_root: [0; 32],
        headers: vec![],
        roots: vec![],
        snapshots: vec![],
    };
    let mut leaves = vec![1u32; o.validators];
    for s in 1..=o.slots {
        leaves[world_lite.proposer(s)] += 1;
    }
    let extra_slot = o.cadence + 1; // equivocation, then a header signed by the wrong key
    leaves[world_lite.proposer(extra_slot)] += 1;
    leaves[(world_lite.proposer(extra_slot + 1) + 1) % o.validators] += 1;
    for &s in &cadence_slots {
        let committee = &world_lite.committees[cfg.period(s) as usize];
        let mut distinct = committee.clone();
        distinct.sort();
        distinct.dedup();
        for v in distinct {
            if world_lite.participates(s, v, o.participation) {
                leaves[v] += 1;
            }
        }
    }

    let t = Instant::now();
    let validators: Vec<Validator> = lean_vm::__map_collect(o.validators, |v| {
        let mut seed = [0x42u8; 32];
        seed[..8].copy_from_slice(&(v as u64).to_le_bytes());
        let sk = LeanXmssExpandedSecretKey::pruned(&seed, 0..=leaves[v] - 1).expect("leaf range");
        Validator {
            pubkey: sk.public_key().to_bytes(),
            sk,
            next_leaf: 0,
        }
    });
    let keygen_ms = now_ms(t);
    eprintln!(
        "keys: {} validators, {} leaves, {:.1} s",
        o.validators,
        leaves.iter().sum::<u32>(),
        keygen_ms / 1000.0
    );
    world_lite.validator_roots = validators
        .iter()
        .enumerate()
        .map(|(v, val)| {
            ssz::container_root(&[
                ssz::bytes_root(&val.pubkey),
                ssz::u64_root(balance_eth(v) * GWEI),
            ])
        })
        .collect();
    world_lite.validators_root = ssz::mix_in_length(
        &ssz::merkleize_depth(
            &world_lite.validator_roots,
            VALIDATOR_REGISTRY_LIMIT_LOG as usize,
        ),
        o.validators as u64,
    );
    world_lite.validators = validators;
    let mut w = world_lite;
    let committee_roots: Vec<Root> = (0..=periods).map(|p| w.committee(p).root()).collect();
    let cache = o.out.parent().unwrap_or(Path::new(".")).join("proof-cache");
    let sync_domain = cfg.domain(DOMAIN_SYNC_COMMITTEE);
    let proposer_domain = cfg.domain(DOMAIN_BEACON_PROPOSER);
    let (participant_reward, proposer_reward_per_seat) = rewards(o.validators, o.cadence);

    let mut prove_ms = vec![];
    let mut sign_ms = vec![];
    let mut cl_verify_ms = vec![];
    let mut aggregates: Vec<(u64, SyncAggregate)> = vec![];
    let mut signatures_at_first: Vec<(usize, Pubkey, LeanXmssSignature)> = vec![];
    let mut rewards_paid = 0u64;

    // Build the chain, slot by slot.
    for s in 0..=o.slots {
        let lookahead = w.lookahead(s);
        let lookahead_chunks: Vec<Root> = ssz::pack_bytes(
            &lookahead
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        let finalized_epoch = cfg.epoch(s).saturating_sub(2);
        let finalized_root = if s == 0 {
            [0; 32]
        } else {
            w.roots[(finalized_epoch * SLOTS_PER_EPOCH) as usize]
        };
        let period = cfg.period(s);
        let fields = [
            cfg.genesis_validators_root,
            ssz::u64_root(s),
            w.validators_root,
            ssz::container_root(&[ssz::u64_root(finalized_epoch), finalized_root]),
            committee_roots[period as usize],
            committee_roots[period as usize + 1],
            ssz::merkleize_depth(&lookahead_chunks, 4),
            ssz::bytes_root(&s.to_le_bytes()),
        ];
        let state_root = ssz::merkleize_depth(&fields, state::DEPTH as usize);

        // The block's sync aggregate: at cadence slots, over the previous block root,
        // signed during the previous slot by the committee of this slot's period.
        let mut agg = SyncAggregate {
            bits: [0; 64],
            proof: vec![],
        };
        if s > 0 && s % o.cadence == 0 {
            let message = signing_root(&w.roots[s as usize - 1], &sync_domain);
            let committee = w.committees[period as usize].clone();
            let mut distinct = committee.clone();
            distinct.sort();
            distinct.dedup();
            let chosen: Vec<usize> = distinct
                .into_iter()
                .filter(|&v| w.participates(s, v, o.participation))
                .collect();
            let signers: Vec<(usize, u32)> = chosen
                .into_iter()
                .map(|v| (v, w.validators[v].take_leaf()))
                .collect();
            let t = Instant::now();
            let sigs: Vec<LeanXmssSignature> = lean_vm::__map_collect(signers.len(), |i| {
                lean_xmss::sign(&w.validators[signers[i].0].sk, &message, signers[i].1)
            });
            sign_ms.push(now_ms(t) / signers.len() as f64);
            for (seat, v) in committee.iter().enumerate() {
                if signers.iter().any(|(sv, _)| sv == v) {
                    agg.set_bit(seat);
                }
            }
            let entries: Vec<(Pubkey, LeanXmssSignature)> = signers
                .iter()
                .zip(&sigs)
                .map(|((v, _), sig)| (w.validators[*v].pubkey, sig.clone()))
                .collect();
            if signatures_at_first.is_empty() {
                signatures_at_first = signers
                    .iter()
                    .zip(&sigs)
                    .map(|((v, _), sig)| (*v, w.validators[*v].pubkey, sig.clone()))
                    .collect();
            }
            let (proof, ms) = prove(&cache, &message, entries, o.rate);
            if let Some(ms) = ms {
                prove_ms.push(ms);
                eprintln!(
                    "slot {s}: {} signers, {} seats, proof {} B, proved in {:.2} s",
                    signers.len(),
                    agg.participants(),
                    proof.len(),
                    ms / 1000.0
                );
            }
            agg.proof = proof;
            // Block processing (`process_sync_aggregate`): the same statement, the same
            // verifier the light client runs, then rewards per participating seat.
            let t = Instant::now();
            let claims =
                statement::claims(&w.committee(period), &agg, &message).expect("consistent seats");
            store::verify_proof(&claims, &agg.proof).expect("the aggregate in the block verifies");
            cl_verify_ms.push(now_ms(t));
            rewards_paid +=
                agg.participants() as u64 * (participant_reward + proposer_reward_per_seat);
            aggregates.push((s, agg.clone()));
        }
        let body_root =
            ssz::container_root(&[ssz::bytes_root(&(s ^ 0xB0D7).to_le_bytes()), agg.root()]);
        let header = BeaconBlockHeader {
            slot: s,
            proposer_index: if s == 0 { 0 } else { w.proposer(s) as u64 },
            parent_root: if s == 0 {
                [0; 32]
            } else {
                w.roots[s as usize - 1]
            },
            state_root,
            body_root,
        };
        w.roots.push(header.root());
        w.headers.push(header);
        w.snapshots.push(Snapshot {
            fields,
            finalized_epoch,
            lookahead_chunks,
        });
    }

    // ---- light-client data ----
    let out = &o.out;
    let _ = std::fs::remove_dir_all(out);
    let bootstrap = LightClientBootstrap {
        header: w.header_at(0),
        current_sync_committee: w.committee(0),
        current_sync_committee_branch: w.field_branch(0, 4),
    };
    write(&out.join("bootstrap.ssz"), &bootstrap.encode());
    write(
        &out.join("trusted_block_root.hex"),
        hex(&w.roots[0]).as_bytes(),
    );

    let update_at = |w: &World, s: u64, agg: &SyncAggregate, kind: UpdateKind| {
        let a = s - 1;
        LightClientUpdate {
            attested_header: w.header_at(a),
            next_sync_committee: (kind == UpdateKind::Full)
                .then(|| (w.committee(cfg.period(a) + 1), w.field_branch(a, 5))),
            finalized: (kind != UpdateKind::Optimistic).then(|| {
                // Altair: before anything is finalized the checkpoint root is zero and the
                // update carries an empty header (the toy chain's state at slot 0 has that).
                let h = if a == 0 {
                    BeaconBlockHeader::default()
                } else {
                    w.finalized_header(a)
                };
                (h, w.finality_branch(a))
            }),
            sync_aggregate: agg.clone(),
            signature_slot: s,
        }
    };
    let mut sizes = vec![];
    for (s, agg) in &aggregates {
        for (kind, name) in [
            (UpdateKind::Full, "full"),
            (UpdateKind::Finality, "finality"),
            (UpdateKind::Optimistic, "optimistic"),
        ] {
            let u = update_at(&w, *s, agg, kind);
            let b = u.wire_breakdown();
            let bytes = u.encode();
            assert_eq!(bytes.len(), b.total());
            write(&out.join(format!("updates/{s:06}.{name}.ssz")), &bytes);
            if kind == UpdateKind::Full {
                sizes.push(b);
            }
        }
    }

    // Proposer-signed headers, each proven against the newest committee-verified block
    // (the attested header of the latest update at or before it; genesis before that).
    let anchor_for = |t: u64| -> u64 {
        aggregates
            .iter()
            .rev()
            .find(|(s, _)| *s <= t)
            .map_or(0, |(s, _)| s - 1)
    };
    let sign_header = |w: &mut World, header: &BeaconBlockHeader, signer: usize| -> Vec<u8> {
        let leaf = w.validators[signer].take_leaf();
        let msg = signing_root(&header.root(), &proposer_domain);
        lean_xmss::sign(&w.validators[signer].sk, &msg, leaf)
            .to_bytes()
            .to_vec()
    };
    let proposer_header =
        |w: &mut World, header: BeaconBlockHeader, signer: usize| -> ProposerSignedHeader {
            let t = header.slot;
            let anchor = anchor_for(t);
            let index = (cfg.epoch(t) - cfg.epoch(anchor)) * SLOTS_PER_EPOCH + t % SLOTS_PER_EPOCH;
            let chunk = (index / 4) as usize;
            let proposer = header.proposer_index as usize;
            ProposerSignedHeader {
                signature: sign_header(w, &header, signer),
                anchor_block_root: w.roots[anchor as usize],
                lookahead_chunk: w.snapshots[anchor as usize].lookahead_chunks[chunk],
                lookahead_branch: w.lookahead_branch(anchor, chunk),
                proposer_pubkey: w.validators[proposer].pubkey,
                validator_branch: w.validator_branch(anchor, proposer),
                header,
            }
        };
    let mut header_bytes = 0;
    for t in 1..=o.slots {
        let h = w.header_at(t);
        let p = proposer_header(&mut w, h, h.proposer_index as usize);
        let bytes = p.encode();
        header_bytes = bytes.len();
        write(&out.join(format!("headers/{t:06}.ssz")), &bytes);
    }

    // Deliberately bad or special messages for the tests.
    let mut eq = w.header_at(extra_slot);
    eq.body_root = ssz::bytes_root(b"another block for the same slot");
    let p = proposer_header(&mut w, eq, eq.proposer_index as usize);
    write(
        &out.join(format!("special/equivocation_{extra_slot:06}.ssz")),
        &p.encode(),
    );
    let h = w.header_at(extra_slot + 1);
    let wrong = (h.proposer_index as usize + 1) % o.validators;
    let p = proposer_header(&mut w, h, wrong);
    write(
        &out.join(format!("special/wrong_key_{:06}.ssz", extra_slot + 1)),
        &p.encode(),
    );

    // Threshold cases at the first cadence slot, from signatures already made: 342
    // seats (2/3 of 512, rounded up) is enough, 341 is not.
    let (s0, first) = aggregates.first().expect("at least one aggregate").clone();
    let message = signing_root(&w.roots[s0 as usize - 1], &sync_domain);
    let committee = w.committees[cfg.period(s0) as usize].clone();
    for (seats_wanted, name) in [(342usize, "at_threshold"), (341, "below_threshold")] {
        let mut agg = SyncAggregate {
            bits: [0; 64],
            proof: vec![],
        };
        let mut entries = vec![];
        for (v, pk, sig) in &signatures_at_first {
            let seats: Vec<usize> = committee
                .iter()
                .enumerate()
                .filter(|(_, c)| *c == v)
                .map(|(i, _)| i)
                .collect();
            if agg.participants() + seats.len() <= seats_wanted {
                seats.iter().for_each(|&i| agg.set_bit(i));
                entries.push((*pk, sig.clone()));
            }
        }
        assert_eq!(
            agg.participants(),
            seats_wanted,
            "pick exactly {seats_wanted} seats"
        );
        agg.proof = prove(&cache, &message, entries, o.rate).0;
        write(
            &out.join(format!("special/{name}_{s0:06}.full.ssz")),
            &update_at(&w, s0, &agg, UpdateKind::Full).encode(),
        );
    }
    drop(first);

    // ---- metadata and measurements ----
    let duplicates = {
        let c = &w.committees[0];
        let mut d = c.clone();
        d.sort();
        d.dedup();
        SYNC_COMMITTEE_SIZE - d.len()
    };
    let mean = |v: &[f64]| {
        if v.is_empty() {
            0.0
        } else {
            v.iter().sum::<f64>() / v.len() as f64
        }
    };
    let max = |v: &[f64]| v.iter().cloned().fold(0.0, f64::max);
    let full = sizes.first().copied().unwrap_or_default();
    let fin = update_at(&w, s0, &aggregates[0].1, UpdateKind::Finality).wire_breakdown();
    let opt = update_at(&w, s0, &aggregates[0].1, UpdateKind::Optimistic).wire_breakdown();
    let json = format!(
        concat!(
            "{{\n  \"slots_per_epoch\": {}, \"epochs_per_period\": {}, \"cadence\": {}, \"slots\": {},\n",
            "  \"validators\": {}, \"participation\": {}, \"log_inv_rate\": {},\n",
            "  \"fork_version\": \"{}\", \"genesis_validators_root\": \"{}\",\n",
            "  \"aggregates\": {}, \"duplicate_seats_period0\": {},\n",
            "  \"keygen_s\": {:.1}, \"sign_ms_per_signature_mean\": {:.3},\n",
            "  \"prove_s_mean\": {:.2}, \"prove_s_max\": {:.2}, \"proved_now\": {},\n",
            "  \"cl_verify_ms_mean\": {:.1},\n",
            "  \"participant_reward_gwei_per_signature\": {}, \"proposer_reward_gwei_per_seat\": {}, \"rewards_paid_gwei\": {},\n",
            "  \"full_update\": {{\"total\": {}, \"headers\": {}, \"committee\": {}, \"branches\": {}, \"bitfield\": {}, \"proof\": {}, \"other\": {}}},\n",
            "  \"finality_update_total\": {}, \"optimistic_update_total\": {}, \"proposer_header_bytes\": {},\n",
            "  \"bootstrap_bytes\": {}, \"run_s\": {:.0}\n}}\n"
        ),
        SLOTS_PER_EPOCH,
        o.epochs_per_period,
        o.cadence,
        o.slots,
        o.validators,
        o.participation,
        o.rate,
        hex(&cfg.fork_version),
        hex(&cfg.genesis_validators_root),
        aggregates.len(),
        duplicates,
        keygen_ms / 1000.0,
        mean(&sign_ms),
        mean(&prove_ms) / 1000.0,
        max(&prove_ms) / 1000.0,
        prove_ms.len(),
        mean(&cl_verify_ms),
        participant_reward,
        proposer_reward_per_seat,
        rewards_paid,
        full.total(),
        full.headers,
        full.committee,
        full.branches,
        full.bitfield,
        full.proof,
        full.other,
        fin.total(),
        opt.total(),
        header_bytes,
        bootstrap.encode().len(),
        t_all.elapsed().as_secs_f64(),
    );
    write(&out.join("config.json"), json.as_bytes());
    println!("{json}");
}

/// 512 distinct signers of one message: one proof, versus four 128-signer proofs
/// (one per subnet) merged by one leanVM recursion step.
pub fn subnets(o: &Options) {
    let message: Message = signing_root(
        &ssz::bytes_root(b"subnet block"),
        &ssz::bytes_root(b"domain"),
    );
    let t = Instant::now();
    let keyed: Vec<(Pubkey, LeanXmssSignature)> = lean_vm::__map_collect(512, |v| {
        let mut seed = [0x77u8; 32];
        seed[..8].copy_from_slice(&(v as u64).to_le_bytes());
        let sk = LeanXmssExpandedSecretKey::pruned(&seed, 0..=0).expect("range");
        (
            sk.public_key().to_bytes(),
            lean_xmss::sign(&sk, &message, 0),
        )
    });
    eprintln!(
        "512 keys and signatures in {:.1} s",
        t.elapsed().as_secs_f64()
    );
    let mut keyed = keyed;
    keyed.sort_by_key(|a| a.0);
    let raw = |part: &[(Pubkey, LeanXmssSignature)]| -> Vec<_> {
        part.iter()
            .map(|(pk, sig)| (LeanXmssPublicKey::from_bytes(pk), message, sig.clone()))
            .collect()
    };
    let claims_all = AggregateClaims {
        lean_xmss: keyed
            .iter()
            .map(|(pk, _)| (LeanXmssPublicKey::from_bytes(pk), message))
            .collect(),
        lean_sphincs: vec![],
        da_commitment: None,
    };
    let mut lines = vec![];
    for round in 0..2 {
        let t = Instant::now();
        let (c1, p1, _) =
            aggregation::aggregate::<P>(&[], raw(&keyed), vec![], None, OutputClaims::All, o.rate)
                .unwrap();
        let single = now_ms(t);
        assert!(c1 == claims_all && p1.verify(&claims_all));

        let mut leaf_ms = vec![];
        let mut children: Vec<(AggregateClaims, AggregateProof)> = vec![];
        for part in keyed.chunks(128) {
            let t = Instant::now();
            let (c, p, _) = aggregation::aggregate::<P>(
                &[],
                raw(part),
                vec![],
                None,
                OutputClaims::All,
                o.rate,
            )
            .unwrap();
            leaf_ms.push(now_ms(t));
            children.push((c, p));
        }
        let t = Instant::now();
        let (cm, pm, _) =
            aggregation::aggregate::<P>(&children, vec![], vec![], None, OutputClaims::All, o.rate)
                .unwrap();
        let merge = now_ms(t);
        assert!(
            cm == claims_all && pm.verify(&claims_all),
            "the merged proof proves the same statement"
        );
        let t = Instant::now();
        assert!(pm.verify(&claims_all));
        let verify_merged = now_ms(t);
        let t = Instant::now();
        assert!(p1.verify(&claims_all));
        let verify_single = now_ms(t);
        let line = format!(
            "{{\"round\": {round}, \"log_inv_rate\": {}, \"single_512_prove_ms\": {single:.0}, \"single_proof_bytes\": {}, \"single_verify_ms\": {verify_single:.1}, \"leaf_128_prove_ms\": [{}], \"merge_4_prove_ms\": {merge:.0}, \"merged_proof_bytes\": {}, \"merged_verify_ms\": {verify_merged:.1}, \"subnets_parallel_ms\": {:.0}, \"subnets_sequential_ms\": {:.0}}}",
            o.rate,
            p1.to_bytes().len(),
            leaf_ms
                .iter()
                .map(|x| format!("{x:.0}"))
                .collect::<Vec<_>>()
                .join(", "),
            pm.to_bytes().len(),
            leaf_ms.iter().cloned().fold(0.0, f64::max) + merge,
            leaf_ms.iter().sum::<f64>() + merge,
        );
        println!("{line}");
        lines.push(line);
    }
    write(
        &o.out.join("subnets.jsonl"),
        (lines.join("\n") + "\n").as_bytes(),
    );
}
