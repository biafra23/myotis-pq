//! Replays the simulator's fixtures (`scripts/run-sims.sh`) through the light client.
//!
//! Fixtures live in `../fixtures/<run>` (or `$PQ_SYNC_FIXTURES/<run>`); a test whose
//! run is missing prints a note and passes, so `cargo test` works on a fresh clone.
//! The `smoke` run (`pq-sync-sim chain --out fixtures/smoke --cadence 32 --slots 64`,
//! under a minute) is enough for every negative test.

use myotis_pq_sync::statement::StatementError;
use myotis_pq_sync::*;
use std::path::{Path, PathBuf};

fn dir(run: &str) -> Option<PathBuf> {
    let base = std::env::var("PQ_SYNC_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures"));
    let d = base.join(run);
    if d.join("config.json").exists() {
        Some(d)
    } else {
        eprintln!(
            "skipped: no fixtures at {} (run scripts/run-sims.sh)",
            d.display()
        );
        None
    }
}

/// The first run that exists among `runs`.
fn any(runs: &[&str]) -> Option<PathBuf> {
    runs.iter()
        .find_map(|r| {
            let base = std::env::var("PQ_SYNC_FIXTURES")
                .map(PathBuf::from)
                .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures"));
            let d = base.join(r);
            d.join("config.json").exists().then_some(d)
        })
        .or_else(|| {
            eprintln!("skipped: none of {runs:?} generated (run scripts/run-sims.sh)");
            None
        })
}

fn json_field<'a>(json: &'a str, key: &str) -> &'a str {
    let at = json
        .find(&format!("\"{key}\":"))
        .unwrap_or_else(|| panic!("{key} in config.json"))
        + key.len()
        + 3;
    json[at..]
        .trim_start()
        .split([',', '\n', '}'])
        .next()
        .unwrap()
        .trim()
        .trim_matches('"')
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

struct Run {
    dir: PathBuf,
    config: Config,
}

impl Run {
    fn open(dir: PathBuf) -> Self {
        let json = std::fs::read_to_string(dir.join("config.json")).unwrap();
        let config = Config {
            slots_per_epoch: json_field(&json, "slots_per_epoch").parse().unwrap(),
            epochs_per_period: json_field(&json, "epochs_per_period").parse().unwrap(),
            cadence: json_field(&json, "cadence").parse().unwrap(),
            fork_version: unhex(json_field(&json, "fork_version")).try_into().unwrap(),
            genesis_validators_root: unhex(json_field(&json, "genesis_validators_root"))
                .try_into()
                .unwrap(),
        };
        Run { dir, config }
    }
    fn bytes(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.dir.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    }
    fn store(&self) -> LightClientStore {
        let root: [u8; 32] =
            unhex(std::str::from_utf8(&self.bytes("trusted_block_root.hex")).unwrap())
                .try_into()
                .unwrap();
        let b = LightClientBootstrap::decode(&self.bytes("bootstrap.ssz")).unwrap();
        LightClientStore::bootstrap(self.config.clone(), root, &b).unwrap()
    }
    fn files(&self, sub: &str, suffix: &str) -> Vec<(u64, PathBuf)> {
        let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(self.dir.join(sub))
            .unwrap()
            .filter_map(|e| {
                let p = e.unwrap().path();
                let name = p.file_name()?.to_str()?.to_string();
                name.ends_with(suffix)
                    .then(|| (name[..6].parse().unwrap(), p))
            })
            .collect();
        v.sort();
        v
    }
    fn updates(&self, kind: UpdateKind) -> Vec<(u64, LightClientUpdate)> {
        let suffix = match kind {
            UpdateKind::Full => ".full.ssz",
            UpdateKind::Finality => ".finality.ssz",
            UpdateKind::Optimistic => ".optimistic.ssz",
        };
        self.files("updates", suffix)
            .into_iter()
            .map(|(s, p)| {
                (
                    s,
                    LightClientUpdate::decode(kind, &std::fs::read(p).unwrap()).unwrap(),
                )
            })
            .collect()
    }
    fn header(&self, slot: u64) -> ProposerSignedHeader {
        ProposerSignedHeader::decode(&self.bytes(&format!("headers/{slot:06}.ssz"))).unwrap()
    }
    fn special(&self, prefix: &str) -> Vec<u8> {
        let p = std::fs::read_dir(self.dir.join("special"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix))
            .unwrap_or_else(|| panic!("special/{prefix}*"));
        std::fs::read(p).unwrap()
    }
}

/// Follow the whole chain: every full update, and between them every proposer-signed
/// header, as a client following the head would.
fn replay(run: &str) {
    let Some(d) = dir(run) else { return };
    let r = Run::open(d);
    let mut store = r.store();
    let updates = r.updates(UpdateKind::Full);
    let last_slot = updates.last().unwrap().0;
    let mut next_header = 1;
    for (s, u) in &updates {
        // Proposer-signed heads up to this update's attested block, then the update.
        while next_header < *s {
            let head = store
                .process_proposer_header(&r.header(next_header), next_header)
                .unwrap();
            assert_eq!(head.slot, next_header);
            assert_eq!(
                store.head(),
                (head.header, false),
                "a proposer-signed head is unconfirmed"
            );
            next_header += 1;
        }
        store
            .process_update(u)
            .unwrap_or_else(|e| panic!("update at {s}: {e:?}"));
        assert_eq!(store.optimistic_header, u.attested_header);
        assert!(
            store.head().1 || store.head().0.slot >= *s,
            "the committee-verified head is confirmed"
        );
    }
    assert_eq!(
        store.store_period(),
        r.config.period(store.finalized_header.slot)
    );
    eprintln!(
        "{run}: {} updates up to slot {last_slot}, finalized slot {}, period {}",
        updates.len(),
        store.finalized_header.slot,
        store.store_period()
    );
}

#[test]
fn happy_path_k32() {
    replay("k32");
}
#[test]
fn happy_path_k8() {
    replay("k8");
}
#[test]
fn happy_path_k1() {
    replay("k1");
}
#[test]
fn happy_path_smoke() {
    replay("smoke");
}

/// The 14-day case: one update per period, 13 committee hand-overs, nothing else.
#[test]
fn catch_up_13_periods() {
    let Some(d) = dir("catchup") else { return };
    let r = Run::open(d);
    let mut store = r.store();
    let per_period = r.config.slots_per_epoch * r.config.epochs_per_period;
    let updates = r.updates(UpdateKind::Full);
    // The last update of each period: its finalized header lies in the same period.
    let mut picked: Vec<&LightClientUpdate> = vec![];
    for (s, u) in &updates {
        let is_last = !updates
            .iter()
            .any(|(s2, _)| s2 / per_period == s / per_period && s2 > s);
        if is_last {
            picked.push(u);
        }
    }
    let mut handovers = 0;
    for u in picked {
        let before = store.store_period();
        store
            .process_update(u)
            .unwrap_or_else(|e| panic!("signature slot {}: {e:?}", u.signature_slot));
        handovers += (store.store_period() - before) as usize;
    }
    assert!(handovers >= 13, "only {handovers} hand-overs");
}

/// A run for the negative tests, and its first full update (with the store that accepts it).
fn first_update() -> Option<(Run, LightClientStore, LightClientUpdate)> {
    let r = Run::open(any(&["smoke", "k32", "k8", "catchup", "k1"])?);
    let store = r.store();
    let u = r.updates(UpdateKind::Full).remove(0).1;
    Some((r, store, u))
}

#[test]
fn update_kinds_round_trip_and_verify() {
    let Some((r, store, _)) = first_update() else {
        return;
    };
    for kind in [
        UpdateKind::Full,
        UpdateKind::Finality,
        UpdateKind::Optimistic,
    ] {
        let (_, u) = r.updates(kind).remove(0);
        assert_eq!(LightClientUpdate::decode(kind, &u.encode()).unwrap(), u);
        let mut s = store.clone();
        s.process_update(&u).unwrap();
    }
}

#[test]
fn participation_threshold() {
    let Some((r, store, _)) = first_update() else {
        return;
    };
    let at = LightClientUpdate::decode(UpdateKind::Full, &r.special("at_threshold")).unwrap();
    assert_eq!(at.sync_aggregate.participants(), 342);
    store.clone().process_update(&at).unwrap();
    let below = LightClientUpdate::decode(UpdateKind::Full, &r.special("below_threshold")).unwrap();
    assert_eq!(
        store.clone().process_update(&below),
        Err(Error::InsufficientParticipation { participants: 341 })
    );
}

#[test]
fn tampered_proof_rejected() {
    let Some((_, store, u)) = first_update() else {
        return;
    };
    let mut bad = u.clone();
    let mid = bad.sync_aggregate.proof.len() / 2;
    bad.sync_aggregate.proof[mid] ^= 1;
    assert_eq!(store.clone().process_update(&bad), Err(Error::InvalidProof));
    let mut truncated = u.clone();
    truncated.sync_aggregate.proof.truncate(100);
    assert_eq!(
        store.clone().process_update(&truncated),
        Err(Error::InvalidProof)
    );
}

#[test]
fn wrong_message_rejected() {
    // Another attested block (its body changed, its state and so its branches not):
    // the committee signed a different message.
    let Some((_, store, u)) = first_update() else {
        return;
    };
    let mut bad = u.clone();
    bad.attested_header.body_root[0] ^= 1;
    assert_eq!(store.clone().process_update(&bad), Err(Error::InvalidProof));
}

#[test]
fn wrong_committee_rejected() {
    let Some((_, store, u)) = first_update() else {
        return;
    };
    let mut s = store.clone();
    // Another key in a participating seat: the statement changes, the proof no longer fits.
    let seat = (0..SYNC_COMMITTEE_SIZE)
        .find(|&i| u.sync_aggregate.bit(i))
        .unwrap();
    s.current_sync_committee.pubkeys[seat] = [0xAB; 36];
    assert_eq!(s.process_update(&u), Err(Error::InvalidProof));
}

#[test]
fn bits_flipped_rejected() {
    // A seat claimed that did not sign (its key alone, no duplicates).
    let Some((_, store, u)) = first_update() else {
        return;
    };
    let pks = &store.current_sync_committee.pubkeys;
    let seat = (0..SYNC_COMMITTEE_SIZE)
        .find(|&i| !u.sync_aggregate.bit(i) && pks.iter().filter(|p| **p == pks[i]).count() == 1)
        .unwrap();
    let mut bad = u.clone();
    bad.sync_aggregate.set_bit(seat);
    assert_eq!(store.clone().process_update(&bad), Err(Error::InvalidProof));
}

#[test]
fn duplicate_seats() {
    let Some((_, store, u)) = first_update() else {
        return;
    };
    let pks = &store.current_sync_committee.pubkeys;
    // A key with several seats, all of which signed.
    let seat = (0..SYNC_COMMITTEE_SIZE)
        .find(|&i| u.sync_aggregate.bit(i) && pks.iter().filter(|p| **p == pks[i]).count() > 1)
        .expect("the fixture committee has a participating validator with several seats");
    let seats: Vec<usize> = (0..SYNC_COMMITTEE_SIZE)
        .filter(|&i| pks[i] == pks[seat])
        .collect();
    // The key appears once in the statement: the update is valid (the replay shows it),
    // and the claims hold no duplicate.
    let claims = statement::claims(
        &store.current_sync_committee,
        &u.sync_aggregate,
        &store.message(&u.attested_header),
    )
    .unwrap();
    let mut keys: Vec<_> = claims
        .lean_xmss
        .iter()
        .map(|(pk, _)| pk.to_bytes())
        .collect();
    let n = keys.len();
    keys.dedup();
    assert_eq!(keys.len(), n);
    assert!(n < u.sync_aggregate.participants(), "seats outnumber keys");
    // Clearing one of its seats while another stays set is inconsistent.
    let mut bad = u.clone();
    bad.sync_aggregate.bits[seats[1] / 8] &= !(1 << (seats[1] % 8));
    assert_eq!(
        store.clone().process_update(&bad),
        Err(Error::Statement(
            StatementError::InconsistentDuplicateSeats {
                a: seats[0],
                b: seats[1]
            }
        ))
    );
    // Clearing all of them drops the key from the statement: the proof no longer fits.
    let mut dropped = u.clone();
    for &i in &seats {
        dropped.sync_aggregate.bits[i / 8] &= !(1 << (i % 8));
    }
    if dropped.sync_aggregate.participants() * 3 >= 1024 {
        assert_eq!(
            store.clone().process_update(&dropped),
            Err(Error::InvalidProof)
        );
    }
}

#[test]
fn bad_branches_rejected() {
    let Some((r, store, u)) = first_update() else {
        return;
    };
    let mut bad = u.clone();
    bad.finalized.as_mut().unwrap().1[0][0] ^= 1;
    assert_eq!(
        store.clone().process_update(&bad),
        Err(Error::InvalidBranch("finalized_checkpoint.root"))
    );
    let mut bad = u.clone();
    bad.next_sync_committee.as_mut().unwrap().1[2][5] ^= 1;
    assert_eq!(
        store.clone().process_update(&bad),
        Err(Error::InvalidBranch("next_sync_committee"))
    );
    // A forged next committee (one key swapped) does not match the state.
    let mut bad = u.clone();
    bad.next_sync_committee.as_mut().unwrap().0.pubkeys[7] = [1; 36];
    assert_eq!(
        store.clone().process_update(&bad),
        Err(Error::InvalidBranch("next_sync_committee"))
    );
    // Bootstrap: wrong trusted root, bad committee branch.
    let mut b = LightClientBootstrap::decode(&r.bytes("bootstrap.ssz")).unwrap();
    assert_eq!(
        LightClientStore::bootstrap(r.config.clone(), [0; 32], &b).err(),
        Some(Error::UntrustedBootstrap)
    );
    let root = b.header.root();
    b.current_sync_committee_branch[1][0] ^= 1;
    assert_eq!(
        LightClientStore::bootstrap(r.config.clone(), root, &b).err(),
        Some(Error::InvalidBranch("current_sync_committee"))
    );
}

#[test]
fn cadence_and_slot_rules() {
    let Some((_, store, u)) = first_update() else {
        return;
    };
    if store.config.cadence > 1 {
        let mut bad = u.clone();
        bad.signature_slot += 1;
        assert!(matches!(
            store.clone().process_update(&bad),
            Err(Error::NotCadenceSlot { .. })
        ));
    }
    let mut bad = u.clone();
    bad.signature_slot = bad.attested_header.slot; // not after the attested block
    bad.signature_slot -= bad.signature_slot % store.config.cadence;
    assert!(store.clone().process_update(&bad).is_err());
}

#[test]
fn stale_and_period_mixups() {
    let Some(d) = any(&["k32", "catchup", "k8"]) else {
        return;
    };
    let r = Run::open(d);
    let updates = r.updates(UpdateKind::Full);
    let per_period = r.config.slots_per_epoch * r.config.epochs_per_period;
    let mut store = r.store();
    // An update two periods ahead: no committee for it.
    if let Some((_, far)) = updates.iter().find(|(s, _)| s / per_period >= 2) {
        assert!(matches!(
            store.clone().process_update(far),
            Err(Error::WrongPeriod { .. })
        ));
    }
    // A next-period update before the next committee is known.
    if let Some((_, next)) = updates.iter().find(|(s, _)| s / per_period == 1) {
        assert!(matches!(
            store.clone().process_update(next),
            Err(Error::WrongPeriod { .. })
        ));
    }
    // Replaying an applied update teaches nothing.
    let (_, first) = &updates[0];
    store.process_update(first).unwrap();
    assert_eq!(store.clone().process_update(first), Err(Error::NotNewer));
    // Once the next committee is known, an update naming another one is refused.
    if let Some((_, later)) = updates
        .iter()
        .find(|(s, u)| s / per_period == 0 && u.attested_header.slot > store.optimistic_header.slot)
    {
        let mut bad = later.clone();
        bad.next_sync_committee.as_mut().unwrap().0.pubkeys[0] = [2; 36];
        assert_eq!(
            store.clone().process_update(&bad),
            Err(Error::NextCommitteeMismatch)
        );
    }
}

#[test]
fn proposer_headers() {
    let Some((r, store, _)) = first_update() else {
        return;
    };
    let now = u64::MAX;
    let mut s = store.clone();
    // Before the first update the anchor is the bootstrap block.
    let h1 = r.header(1);
    assert_eq!(s.process_proposer_header(&h1, 1).unwrap().slot, 1);
    // Not before its slot, and not twice in a different form.
    assert_eq!(
        store.clone().process_proposer_header(&h1, 0),
        Err(Error::FutureSlot)
    );
    assert_eq!(
        s.clone().process_proposer_header(&h1, 1).unwrap().slot,
        1,
        "the same header again is fine"
    );
    // Its parent must be followed: header 3 without header 2 is refused, then accepted.
    let (h2, h3) = (r.header(2), r.header(3));
    assert_eq!(
        s.clone().process_proposer_header(&h3, now),
        Err(Error::UnknownParent)
    );
    s.process_proposer_header(&h2, now).unwrap();
    s.process_proposer_header(&h3, now).unwrap();
    assert_eq!(s.head(), (h3.header, false));

    // Wrong key: a valid-looking header signed by another validator.
    let wrong = ProposerSignedHeader::decode(&r.special("wrong_key")).unwrap();
    let mut s2 = store.clone();
    for (_, u) in r
        .updates(UpdateKind::Full)
        .iter()
        .take_while(|(slot, _)| *slot <= wrong.header.slot)
    {
        s2.process_update(u).unwrap();
    }
    assert_eq!(
        s2.clone().process_proposer_header(&wrong, now),
        Err(Error::InvalidProposerSignature)
    );
    // Equivocation: the real header of that slot (and its child), then another header
    // for the slot signed by the same proposer. Both drop out; the slot is refused.
    let eq = ProposerSignedHeader::decode(&r.special("equivocation")).unwrap();
    let t = eq.header.slot;
    for slot in s2.optimistic_header.slot + 1..t {
        s2.process_proposer_header(&r.header(slot), now).unwrap();
    }
    let before = s2.head();
    let real = r.header(t);
    s2.process_proposer_header(&real, now).unwrap();
    s2.process_proposer_header(&r.header(t + 1), now).unwrap();
    assert_eq!(
        s2.process_proposer_header(&eq, now),
        Err(Error::ProposerEquivocation {
            slot: t,
            first: real.header.root(),
            second: eq.header.root()
        })
    );
    assert_eq!(
        s2.head(),
        before,
        "neither header, nor the child of the first, is the head"
    );
    assert_eq!(
        s2.clone().process_proposer_header(&real, now),
        Err(Error::StaleHeader)
    );

    // Another proposer index than the lookahead's.
    let mut bad = r.header(2);
    bad.header.proposer_index += 1;
    assert!(matches!(
        store.clone().process_proposer_header(&bad, now),
        Err(Error::WrongProposer { .. })
    ));
    // Bad branches, unknown anchor, outside the lookahead.
    let mut bad = r.header(2);
    bad.validator_branch[3][0] ^= 1;
    assert_eq!(
        store.clone().process_proposer_header(&bad, now),
        Err(Error::InvalidBranch("validators[proposer].pubkey"))
    );
    let mut bad = r.header(2);
    bad.lookahead_branch[0][0] ^= 1;
    assert_eq!(
        store.clone().process_proposer_header(&bad, now),
        Err(Error::InvalidBranch("proposer_lookahead"))
    );
    let mut bad = r.header(2);
    bad.anchor_block_root = [9; 32];
    assert_eq!(
        store.clone().process_proposer_header(&bad, now),
        Err(Error::UnknownAnchor)
    );
    // A header two epochs after the anchor (here genesis): the anchor's lookahead ends before it.
    let far = 2 * r.config.slots_per_epoch;
    if r.dir.join(format!("headers/{far:06}.ssz")).exists() {
        let mut h = r.header(far);
        h.anchor_block_root = store.optimistic_header.root();
        assert_eq!(
            store.clone().process_proposer_header(&h, now),
            Err(Error::OutsideLookahead)
        );
    }
}

/// A committee update confirms the proposer-signed heads up to its attested block, and
/// heads after it build on it. (The fixtures hold no fork, so the dropping of heads
/// that do not build on it is not exercised here.)
#[test]
fn update_keeps_heads_that_build_on_it() {
    let Some((r, store, u)) = first_update() else {
        return;
    };
    let mut s = store.clone();
    let a = u.attested_header.slot;
    for slot in 1..=a {
        s.process_proposer_header(&r.header(slot), slot).unwrap();
    }
    assert_eq!(
        s.head(),
        (u.attested_header, false),
        "followed on proposer signatures"
    );
    s.process_update(&u).unwrap();
    assert_eq!(
        s.head(),
        (u.attested_header, true),
        "now committee-verified"
    );
    for slot in a + 1..=a + 2 {
        s.process_proposer_header(&r.header(slot), slot).unwrap();
    }
    assert_eq!(s.head(), (r.header(a + 2).header, false));
}

#[test]
fn malformed_ssz_rejected() {
    let Some((r, _, u)) = first_update() else {
        return;
    };
    let bytes = u.encode();
    for cut in [
        0,
        1,
        111,
        5000,
        bytes.len() - u.sync_aggregate.proof.len() - 1,
    ] {
        assert!(
            LightClientUpdate::decode(UpdateKind::Full, &bytes[..cut]).is_none(),
            "cut at {cut}"
        );
    }
    // A wrong offset to the sync aggregate.
    let fixed = bytes.len() - 12 - 68 - u.sync_aggregate.proof.len();
    let mut bad = bytes.clone();
    bad[fixed] ^= 1;
    assert!(LightClientUpdate::decode(UpdateKind::Full, &bad).is_none());
    // The wrong kind for the bytes.
    assert!(LightClientUpdate::decode(UpdateKind::Optimistic, &bytes).is_none());
    // An oversized proof.
    let mut big = u.clone();
    big.sync_aggregate.proof = vec![0; MAX_STARK_PROOF_SIZE + 1];
    assert!(LightClientUpdate::decode(UpdateKind::Full, &big.encode()).is_none());
    // Bootstrap and proposer headers: truncated.
    let b = r.bytes("bootstrap.ssz");
    assert!(LightClientBootstrap::decode(&b[..b.len() - 1]).is_none());
    let h = r.bytes("headers/000001.ssz");
    assert!(ProposerSignedHeader::decode(&h[..h.len() - 1]).is_none());
}
