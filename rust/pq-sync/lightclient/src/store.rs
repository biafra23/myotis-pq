//! The light-client store: bootstrap, Altair-style updates verified by one leanVM
//! proof, and proposer-signed heads between committee proofs.

use crate::ssz::{self, Root};
use crate::statement::{self, StatementError};
use crate::types::*;
use aggregation::{AggregateClaims, AggregateProof};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Bootstrap header does not hash to the trusted block root.
    UntrustedBootstrap,
    /// A Merkle branch does not lead to the expected state root.
    InvalidBranch(&'static str),
    /// Fewer than 2/3 of the 512 seats participated.
    InsufficientParticipation { participants: usize },
    /// The committee signs only at slots that are a multiple of the cadence.
    NotCadenceSlot { signature_slot: u64, cadence: u64 },
    /// Slots out of order (signature not after attested, attested before finalized, ...).
    InvalidSlots,
    /// The signature period is neither the store's period nor, with the next committee
    /// known, the one after it.
    WrongPeriod {
        signature_period: u64,
        store_period: u64,
    },
    /// The update's next committee contradicts the one the store already holds.
    NextCommitteeMismatch,
    /// The configuration cannot be used (a zero length, or an epoch that is not the
    /// 32 slots the 64-entry proposer lookahead assumes).
    InvalidConfig,
    /// Seats of one key disagree on participation (see `statement`).
    Statement(StatementError),
    /// The proof bytes do not decode, or the proof does not prove the statement.
    InvalidProof,
    /// The update adds nothing (not newer than what the store has).
    NotNewer,
    /// The anchor of a proposer-signed header is not a committee-verified block.
    UnknownAnchor,
    /// The header's slot is not covered by the anchor state's proposer lookahead.
    OutsideLookahead,
    /// The header's slot is after the client's current slot.
    FutureSlot,
    /// The header's parent is neither the committee-verified head nor a proposer-signed
    /// head the store holds: it does not extend the chain the client follows.
    UnknownParent,
    /// The header names another proposer than the lookahead does.
    WrongProposer { expected: u64, got: u64 },
    /// The proposer's leanXMSS signature does not verify.
    InvalidProposerSignature,
    /// Two different headers for one slot, both signed by the slot's proposer:
    /// slashable evidence. Neither stays a head: the first one (and the heads built on it)
    /// is dropped, and the slot is refused until a committee update passes it.
    ProposerEquivocation {
        slot: u64,
        first: Root,
        second: Root,
    },
    /// The header is at or below the committee-verified head, or its slot saw an
    /// equivocation.
    StaleHeader,
}

impl From<StatementError> for Error {
    fn from(e: StatementError) -> Self {
        Error::Statement(e)
    }
}

/// A head the client follows on its proposer's signature alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnconfirmedHead {
    pub slot: u64,
    pub block_root: Root,
    pub header: BeaconBlockHeader,
}

#[derive(Clone, Debug)]
pub struct LightClientStore {
    pub config: Config,
    pub finalized_header: BeaconBlockHeader,
    pub current_sync_committee: SyncCommittee,
    pub next_sync_committee: Option<SyncCommittee>,
    /// The newest committee-verified header ("confirmed" head).
    pub optimistic_header: BeaconBlockHeader,
    /// Committee-verified block roots and their headers: anchors for proposer proofs.
    verified: BTreeMap<Root, BeaconBlockHeader>,
    /// Proposer-signed heads above the optimistic header, by slot.
    unconfirmed: BTreeMap<u64, UnconfirmedHead>,
    /// Slots above the committee-verified head whose proposer equivocated.
    equivocated: BTreeSet<u64>,
}

/// How many verified anchors the store keeps (newest by slot).
const MAX_ANCHORS: usize = 64;

impl LightClientStore {
    /// `initialize_light_client_store`: the bootstrap header must hash to the root the
    /// client trusts, and its state must commit to the current committee.
    pub fn bootstrap(
        config: Config,
        trusted_block_root: Root,
        b: &LightClientBootstrap,
    ) -> Result<Self, Error> {
        if config.slots_per_epoch != 32 || config.epochs_per_period == 0 || config.cadence == 0 {
            return Err(Error::InvalidConfig);
        }
        if b.header.root() != trusted_block_root {
            return Err(Error::UntrustedBootstrap);
        }
        if !ssz::is_valid_branch(
            &b.current_sync_committee.root(),
            &b.current_sync_committee_branch,
            state::CURRENT_SYNC_COMMITTEE,
            &b.header.state_root,
        ) {
            return Err(Error::InvalidBranch("current_sync_committee"));
        }
        let mut verified = BTreeMap::new();
        verified.insert(trusted_block_root, b.header);
        Ok(Self {
            config,
            finalized_header: b.header,
            current_sync_committee: b.current_sync_committee.clone(),
            next_sync_committee: None,
            optimistic_header: b.header,
            verified,
            unconfirmed: BTreeMap::new(),
            equivocated: BTreeSet::new(),
        })
    }

    pub fn store_period(&self) -> u64 {
        self.config.period(self.finalized_header.slot)
    }

    /// The committee message for an attested header.
    pub fn message(&self, attested: &BeaconBlockHeader) -> Message {
        signing_root(&attested.root(), &self.config.domain(DOMAIN_SYNC_COMMITTEE))
    }

    /// `validate_light_client_update` for the prototype; `Ok` returns nothing new.
    pub fn validate_update(&self, u: &LightClientUpdate) -> Result<(), Error> {
        let cfg = &self.config;
        if u.kind().is_none() {
            return Err(Error::InvalidSlots);
        }
        let participants = u.sync_aggregate.participants();
        if participants * 3 < SYNC_COMMITTEE_SIZE * 2 {
            return Err(Error::InsufficientParticipation { participants });
        }
        if !u.signature_slot.is_multiple_of(cfg.cadence) {
            return Err(Error::NotCadenceSlot {
                signature_slot: u.signature_slot,
                cadence: cfg.cadence,
            });
        }
        let finalized_slot = u
            .finalized
            .as_ref()
            .map_or(u.attested_header.slot, |(h, _)| h.slot);
        if !(u.signature_slot > u.attested_header.slot
            && u.attested_header.slot >= finalized_slot
            && finalized_slot >= self.finalized_header.slot)
        {
            return Err(Error::InvalidSlots);
        }
        let store_period = self.store_period();
        let signature_period = cfg.period(u.signature_slot);
        let allowed = signature_period == store_period
            || (self.next_sync_committee.is_some() && signature_period == store_period + 1);
        if !allowed {
            return Err(Error::WrongPeriod {
                signature_period,
                store_period,
            });
        }
        // Something to learn: a newer header, or the next committee while unknown.
        let attested_period = cfg.period(u.attested_header.slot);
        let learns_committee = self.next_sync_committee.is_none()
            && u.next_sync_committee.is_some()
            && attested_period == store_period;
        let newer_finalized = u
            .finalized
            .as_ref()
            .is_some_and(|(h, _)| h.slot > self.finalized_header.slot);
        if u.attested_header.slot <= self.optimistic_header.slot
            && !newer_finalized
            && !learns_committee
        {
            return Err(Error::NotNewer);
        }
        if let Some((fin, branch)) = &u.finalized {
            // Altair: before the first finalization the checkpoint root is zero, and the
            // update carries an empty finalized header.
            let leaf = if fin.slot == 0 && *fin == BeaconBlockHeader::default() {
                [0; 32]
            } else {
                fin.root()
            };
            if !ssz::is_valid_branch(
                &leaf,
                branch,
                state::FINALIZED_ROOT,
                &u.attested_header.state_root,
            ) {
                return Err(Error::InvalidBranch("finalized_checkpoint.root"));
            }
        }
        if let Some((sc, branch)) = &u.next_sync_committee {
            if attested_period == store_period
                && let Some(next) = &self.next_sync_committee
                && next != sc
            {
                return Err(Error::NextCommitteeMismatch);
            }
            if !ssz::is_valid_branch(
                &sc.root(),
                branch,
                state::NEXT_SYNC_COMMITTEE,
                &u.attested_header.state_root,
            ) {
                return Err(Error::InvalidBranch("next_sync_committee"));
            }
        }
        let committee = if signature_period == store_period {
            &self.current_sync_committee
        } else {
            self.next_sync_committee.as_ref().expect("checked above")
        };
        let claims = statement::claims(
            committee,
            &u.sync_aggregate,
            &self.message(&u.attested_header),
        )?;
        verify_proof(&claims, &u.sync_aggregate.proof)
    }

    /// `process_light_client_update` WITHOUT Altair's `best_valid_update` and force-update
    /// timeout (prototype): validate, then apply as Altair's `apply_light_client_update`.
    /// Without the force update, a store whose period never sees finality before the
    /// period after next starts is stuck (every update is then `WrongPeriod`); it has to
    /// bootstrap again.
    pub fn process_update(&mut self, u: &LightClientUpdate) -> Result<(), Error> {
        self.validate_update(u)?;
        let store_period = self.store_period();
        if let Some((fin, _)) = &u.finalized {
            let finalized_period = self.config.period(fin.slot);
            let attested_period = self.config.period(u.attested_header.slot);
            if self.next_sync_committee.is_none() {
                if attested_period == store_period {
                    self.next_sync_committee =
                        u.next_sync_committee.as_ref().map(|(sc, _)| sc.clone());
                }
            } else if finalized_period == store_period + 1 {
                // As Altair: a finality-only update rotates and leaves the next committee
                // unknown until a full update of the new period brings it.
                self.current_sync_committee = self.next_sync_committee.take().expect("known");
                self.next_sync_committee = u.next_sync_committee.as_ref().map(|(sc, _)| sc.clone());
            }
            if fin.slot > self.finalized_header.slot && fin.slot > 0 {
                self.finalized_header = *fin;
                self.remember(*fin);
            }
        }
        if u.attested_header.slot > self.optimistic_header.slot {
            self.optimistic_header = u.attested_header;
        }
        self.remember(u.attested_header);
        // Heads at or below the committee-verified one are confirmed or orphaned; heads
        // above it stay only if they build on it.
        let confirmed = self.optimistic_header.slot;
        self.unconfirmed.retain(|slot, _| *slot > confirmed);
        self.equivocated.retain(|slot| *slot > confirmed);
        let keep: BTreeSet<u64> = self
            .unconfirmed
            .keys()
            .copied()
            .filter(|&s| self.descends_from_optimistic(s))
            .collect();
        self.unconfirmed.retain(|slot, _| keep.contains(slot));
        Ok(())
    }

    /// Whether the unconfirmed head at `slot` reaches the optimistic header through
    /// parent links among the unconfirmed heads.
    fn descends_from_optimistic(&self, slot: u64) -> bool {
        let target = self.optimistic_header.root();
        let mut cur = &self.unconfirmed[&slot];
        loop {
            if cur.header.parent_root == target {
                return true;
            }
            match self
                .unconfirmed
                .values()
                .find(|h| h.block_root == cur.header.parent_root && h.slot < cur.slot)
            {
                Some(parent) => cur = parent,
                None => return false,
            }
        }
    }

    /// Whether the unconfirmed head at `slot` has `ancestor` (a root) on its parent path.
    fn descends_from(&self, slot: u64, ancestor: &Root) -> bool {
        let mut cur = &self.unconfirmed[&slot];
        loop {
            if cur.block_root == *ancestor {
                return true;
            }
            match self
                .unconfirmed
                .values()
                .find(|h| h.block_root == cur.header.parent_root && h.slot < cur.slot)
            {
                Some(parent) => cur = parent,
                None => return false,
            }
        }
    }

    fn remember(&mut self, h: BeaconBlockHeader) {
        self.verified.insert(h.root(), h);
        while self.verified.len() > MAX_ANCHORS {
            let oldest = *self
                .verified
                .iter()
                .min_by_key(|(_, h)| h.slot)
                .expect("non-empty")
                .0;
            self.verified.remove(&oldest);
        }
    }

    /// Check a header on its proposer's signature: the proposer comes from the anchor
    /// state's `proposer_lookahead`, its key from the anchor state's registry. The header
    /// must extend the followed chain (its parent is the committee-verified head or a
    /// proposer-signed head already held) and must not be ahead of `current_slot`.
    pub fn process_proposer_header(
        &mut self,
        p: &ProposerSignedHeader,
        current_slot: u64,
    ) -> Result<UnconfirmedHead, Error> {
        let cfg = &self.config;
        let anchor = *self
            .verified
            .get(&p.anchor_block_root)
            .ok_or(Error::UnknownAnchor)?;
        let slot = p.header.slot;
        if slot <= self.optimistic_header.slot || self.equivocated.contains(&slot) {
            return Err(Error::StaleHeader);
        }
        if slot > current_slot {
            return Err(Error::FutureSlot);
        }
        if slot <= anchor.slot || cfg.epoch(slot) > cfg.epoch(anchor.slot) + 1 {
            return Err(Error::OutsideLookahead);
        }
        let index = (cfg.epoch(slot) - cfg.epoch(anchor.slot)) * cfg.slots_per_epoch
            + slot % cfg.slots_per_epoch;
        if index as usize >= PROPOSER_LOOKAHEAD_LEN {
            return Err(Error::OutsideLookahead);
        }
        if !ssz::is_valid_branch(
            &p.lookahead_chunk,
            &p.lookahead_branch,
            state::lookahead_chunk(index / 4),
            &anchor.state_root,
        ) {
            return Err(Error::InvalidBranch("proposer_lookahead"));
        }
        let at = (index % 4) as usize * 8;
        let expected = u64::from_le_bytes(p.lookahead_chunk[at..at + 8].try_into().unwrap());
        if p.header.proposer_index != expected {
            return Err(Error::WrongProposer {
                expected,
                got: p.header.proposer_index,
            });
        }
        if expected >= 1 << VALIDATOR_REGISTRY_LIMIT_LOG {
            return Err(Error::InvalidBranch("validators[proposer].pubkey"));
        }
        if !ssz::is_valid_branch(
            &ssz::bytes_root(&p.proposer_pubkey),
            &p.validator_branch,
            state::validator_pubkey(expected),
            &anchor.state_root,
        ) {
            return Err(Error::InvalidBranch("validators[proposer].pubkey"));
        }
        let message = signing_root(&p.header.root(), &cfg.domain(DOMAIN_BEACON_PROPOSER));
        let sig: &[u8; SIGNATURE_SIZE] = p
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvalidProposerSignature)?;
        let pk = lean_xmss::LeanXmssPublicKey::from_bytes(&p.proposer_pubkey);
        if !lean_xmss::verify(
            &pk,
            &message,
            &lean_xmss::LeanXmssSignature::from_bytes(sig),
        ) {
            return Err(Error::InvalidProposerSignature);
        }
        let block_root = p.header.root();
        if let Some(seen) = self.unconfirmed.get(&slot).cloned() {
            if seen.block_root != block_root {
                // Drop the first header and every head built on it; refuse the slot.
                let doomed: Vec<u64> = self
                    .unconfirmed
                    .keys()
                    .copied()
                    .filter(|&s| self.descends_from(s, &seen.block_root))
                    .collect();
                doomed.iter().for_each(|s| {
                    self.unconfirmed.remove(s);
                });
                self.equivocated.insert(slot);
                return Err(Error::ProposerEquivocation {
                    slot,
                    first: seen.block_root,
                    second: block_root,
                });
            }
            return Ok(seen);
        }
        let parent = p.header.parent_root;
        if parent != self.optimistic_header.root()
            && !self.unconfirmed.values().any(|h| h.block_root == parent)
        {
            return Err(Error::UnknownParent);
        }
        let head = UnconfirmedHead {
            slot,
            block_root,
            header: p.header,
        };
        self.unconfirmed.insert(slot, head.clone());
        Ok(head)
    }

    /// The newest head: the highest proposer-signed head if any is above the
    /// committee-verified one (each extends that one through held heads), else the
    /// committee-verified head; `true` when it is committee-verified.
    pub fn head(&self) -> (BeaconBlockHeader, bool) {
        match self.unconfirmed.last_key_value() {
            Some((_, h)) => (h.header, false),
            None => (self.optimistic_header, true),
        }
    }
}

/// leanVM's verifier on the statement's claims.
pub fn verify_proof(claims: &AggregateClaims, proof: &[u8]) -> Result<(), Error> {
    let proof = AggregateProof::from_bytes(proof).ok_or(Error::InvalidProof)?;
    if proof.verify(claims) {
        Ok(())
    } else {
        Err(Error::InvalidProof)
    }
}
