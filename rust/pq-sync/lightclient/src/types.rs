//! Containers, their SSZ encoding and hash_tree_root, the toy beacon-state layout
//! (generalized indices) and the signing domain / signing root.
//!
//! Wire shapes follow the Altair light-client protocol with three changes forced by
//! leanXMSS: `SyncCommittee` has 36-byte keys and no `aggregate_pubkey`,
//! `SyncAggregate` carries a leanVM proof (`ByteList[MAX_STARK_PROOF_SIZE]`) instead of
//! a 96-byte BLS signature, and the 36-byte signing root of the `pq` branch.
//! Headers are bare `BeaconBlockHeader`s: the execution part of `LightClientHeader`
//! is unchanged by this design and left out of the prototype.

use crate::ssz::{self, Reader, Root};

pub const SYNC_COMMITTEE_SIZE: usize = 512;
pub const PUBKEY_SIZE: usize = 36;
pub const SIGNATURE_SIZE: usize = 1894;
pub const MESSAGE_SIZE: usize = 36;
pub const MAX_STARK_PROOF_SIZE: usize = 1 << 20;
pub const DOMAIN_BEACON_PROPOSER: [u8; 4] = [0, 0, 0, 0];
pub const DOMAIN_SYNC_COMMITTEE: [u8; 4] = [7, 0, 0, 0];
pub const VALIDATOR_REGISTRY_LIMIT_LOG: u32 = 20;
/// Fulu's `proposer_lookahead`: `(MIN_SEED_LOOKAHEAD + 1) * SLOTS_PER_EPOCH` entries.
pub const PROPOSER_LOOKAHEAD_LEN: usize = 64;

pub type Pubkey = [u8; PUBKEY_SIZE];
pub type Message = [u8; MESSAGE_SIZE];

/// Chain parameters a light client is configured with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub slots_per_epoch: u64,
    pub epochs_per_period: u64,
    /// The committee signs at slots `s` with `s % cadence == 0` (K in the design note).
    pub cadence: u64,
    pub fork_version: [u8; 4],
    pub genesis_validators_root: Root,
}

impl Config {
    pub fn epoch(&self, slot: u64) -> u64 {
        slot / self.slots_per_epoch
    }
    pub fn period(&self, slot: u64) -> u64 {
        slot / (self.slots_per_epoch * self.epochs_per_period)
    }
    pub fn domain(&self, domain_type: [u8; 4]) -> Root {
        let fork_data_root = ssz::container_root(&[
            ssz::bytes_root(&self.fork_version),
            self.genesis_validators_root,
        ]);
        let mut d = [0u8; 32];
        d[..4].copy_from_slice(&domain_type);
        d[4..].copy_from_slice(&fork_data_root[..28]);
        d
    }
}

/// The `pq` branch's `compute_signing_root`: the SigningData root, padded with four
/// zero bytes to the 36 bytes leanXMSS signs.
pub fn signing_root(object_root: &Root, domain: &Root) -> Message {
    let r = ssz::container_root(&[*object_root, *domain]);
    let mut m = [0u8; MESSAGE_SIZE];
    m[..32].copy_from_slice(&r);
    m
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BeaconBlockHeader {
    pub slot: u64,
    pub proposer_index: u64,
    pub parent_root: Root,
    pub state_root: Root,
    pub body_root: Root,
}

impl BeaconBlockHeader {
    pub const SIZE: usize = 112;
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.slot.to_le_bytes());
        out.extend(self.proposer_index.to_le_bytes());
        out.extend(self.parent_root);
        out.extend(self.state_root);
        out.extend(self.body_root);
    }
    pub fn read(r: &mut Reader) -> Option<Self> {
        Some(Self {
            slot: r.u64()?,
            proposer_index: r.u64()?,
            parent_root: r.array()?,
            state_root: r.array()?,
            body_root: r.array()?,
        })
    }
    pub fn root(&self) -> Root {
        ssz::container_root(&[
            ssz::u64_root(self.slot),
            ssz::u64_root(self.proposer_index),
            self.parent_root,
            self.state_root,
            self.body_root,
        ])
    }
}

/// `SyncCommittee` without `aggregate_pubkey`: leanXMSS keys do not aggregate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncCommittee {
    pub pubkeys: Vec<Pubkey>,
}

impl SyncCommittee {
    pub const SIZE: usize = SYNC_COMMITTEE_SIZE * PUBKEY_SIZE;
    pub fn encode(&self, out: &mut Vec<u8>) {
        assert_eq!(self.pubkeys.len(), SYNC_COMMITTEE_SIZE);
        for pk in &self.pubkeys {
            out.extend(pk);
        }
    }
    pub fn read(r: &mut Reader) -> Option<Self> {
        Some(Self {
            pubkeys: (0..SYNC_COMMITTEE_SIZE)
                .map(|_| r.array())
                .collect::<Option<_>>()?,
        })
    }
    pub fn root(&self) -> Root {
        let leaves: Vec<Root> = self.pubkeys.iter().map(|pk| ssz::bytes_root(pk)).collect();
        // Container { pubkeys: Vector[XMSSPubkey, 512] }: one field, so the vector's root.
        ssz::container_root(&[ssz::merkleize(&leaves, SYNC_COMMITTEE_SIZE)])
    }
}

/// `SyncAggregate`: the participation bits and their own leanVM proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncAggregate {
    pub bits: [u8; SYNC_COMMITTEE_SIZE / 8],
    pub proof: Vec<u8>,
}

impl SyncAggregate {
    pub fn bit(&self, i: usize) -> bool {
        self.bits[i / 8] >> (i % 8) & 1 == 1
    }
    pub fn set_bit(&mut self, i: usize) {
        self.bits[i / 8] |= 1 << (i % 8);
    }
    pub fn participants(&self) -> usize {
        self.bits.iter().map(|b| b.count_ones() as usize).sum()
    }
    pub fn encoded_len(&self) -> usize {
        64 + 4 + self.proof.len()
    }
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.bits);
        out.extend(68u32.to_le_bytes());
        out.extend(&self.proof);
    }
    /// Decodes exactly `bytes` (a variable-size object owns the rest of its parent).
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let bits = r.array()?;
        if r.u32()? != 68 {
            return None;
        }
        let proof = bytes[68..].to_vec();
        (proof.len() <= MAX_STARK_PROOF_SIZE).then_some(Self { bits, proof })
    }
    pub fn root(&self) -> Root {
        ssz::container_root(&[
            ssz::bytes_root(&self.bits),
            ssz::byte_list_root(&self.proof, MAX_STARK_PROOF_SIZE),
        ])
    }
}

/// Toy `BeaconState`: only the fields the light-client branches need, laid out as an
/// 8-field container (depth 3). Real `BeaconState` gindices differ; the shape of the
/// checks does not.
pub mod state {
    use super::*;
    pub const DEPTH: u32 = 3;
    pub const GENESIS_VALIDATORS_ROOT: u64 = 8;
    pub const SLOT: u64 = 9;
    pub const VALIDATORS: u64 = 10;
    pub const FINALIZED_CHECKPOINT: u64 = 11;
    pub const CURRENT_SYNC_COMMITTEE: u64 = 12;
    pub const NEXT_SYNC_COMMITTEE: u64 = 13;
    pub const PROPOSER_LOOKAHEAD: u64 = 14;
    pub const RANDAO_MIX: u64 = 15;
    /// `finalized_checkpoint.root`.
    pub const FINALIZED_ROOT: u64 = FINALIZED_CHECKPOINT * 2 + 1;
    /// Chunk `j` (four u64 each) of `proposer_lookahead`.
    pub const fn lookahead_chunk(j: u64) -> u64 {
        ssz::gindex_child(PROPOSER_LOOKAHEAD, 4, j)
    }
    /// `validators[i].pubkey`: list data root (left child of the length mix-in), then
    /// the registry tree, then field 0 of `Validator { pubkey, effective_balance }`.
    pub const fn validator_pubkey(i: u64) -> u64 {
        ssz::gindex_child(
            ssz::gindex_child(VALIDATORS * 2, VALIDATOR_REGISTRY_LIMIT_LOG, i),
            1,
            0,
        )
    }
    pub const fn depth(gindex: u64) -> usize {
        (63 - gindex.leading_zeros()) as usize
    }
    pub const SYNC_COMMITTEE_BRANCH_LEN: usize = depth(NEXT_SYNC_COMMITTEE);
    pub const FINALITY_BRANCH_LEN: usize = depth(FINALIZED_ROOT);
    pub const LOOKAHEAD_BRANCH_LEN: usize = depth(lookahead_chunk(0));
    pub const VALIDATOR_BRANCH_LEN: usize = depth(validator_pubkey(0));
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightClientBootstrap {
    pub header: BeaconBlockHeader,
    pub current_sync_committee: SyncCommittee,
    pub current_sync_committee_branch: Vec<Root>,
}

impl LightClientBootstrap {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.header.encode(&mut out);
        self.current_sync_committee.encode(&mut out);
        self.current_sync_committee_branch
            .iter()
            .for_each(|r| out.extend(r));
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let v = Self {
            header: BeaconBlockHeader::read(&mut r)?,
            current_sync_committee: SyncCommittee::read(&mut r)?,
            current_sync_committee_branch: r.roots(state::SYNC_COMMITTEE_BRANCH_LEN)?,
        };
        (r.pos == bytes.len()).then_some(v)
    }
}

/// The three Altair update messages in one type: a full update carries everything,
/// a finality update has no `next_sync_committee`, an optimistic update has neither
/// that nor a finalized header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightClientUpdate {
    pub attested_header: BeaconBlockHeader,
    pub next_sync_committee: Option<(SyncCommittee, Vec<Root>)>,
    pub finalized: Option<(BeaconBlockHeader, Vec<Root>)>,
    pub sync_aggregate: SyncAggregate,
    pub signature_slot: u64,
}

/// Which wire container a [`LightClientUpdate`] travels in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    Full,
    Finality,
    Optimistic,
}

impl LightClientUpdate {
    /// `None` for a next committee without a finalized header, which no container holds
    /// (`validate_update` refuses it too).
    pub fn kind(&self) -> Option<UpdateKind> {
        match (&self.next_sync_committee, &self.finalized) {
            (Some(_), Some(_)) => Some(UpdateKind::Full),
            (None, Some(_)) => Some(UpdateKind::Finality),
            (None, None) => Some(UpdateKind::Optimistic),
            (Some(_), None) => None,
        }
    }

    /// SSZ of the container of [`Self::kind`]: fixed fields in Altair order, the
    /// sync aggregate (the one variable field) by offset.
    pub fn encode(&self) -> Vec<u8> {
        let mut fixed = Vec::new();
        self.attested_header.encode(&mut fixed);
        if let Some((sc, branch)) = &self.next_sync_committee {
            sc.encode(&mut fixed);
            branch.iter().for_each(|r| fixed.extend(r));
        }
        if let Some((h, branch)) = &self.finalized {
            h.encode(&mut fixed);
            branch.iter().for_each(|r| fixed.extend(r));
        }
        let offset = (fixed.len() + 4 + 8) as u32;
        fixed.extend(offset.to_le_bytes());
        fixed.extend(self.signature_slot.to_le_bytes());
        self.sync_aggregate.encode(&mut fixed);
        fixed
    }

    pub fn decode(kind: UpdateKind, bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let attested_header = BeaconBlockHeader::read(&mut r)?;
        let next_sync_committee = match kind {
            UpdateKind::Full => Some((
                SyncCommittee::read(&mut r)?,
                r.roots(state::SYNC_COMMITTEE_BRANCH_LEN)?,
            )),
            _ => None,
        };
        let finalized = match kind {
            UpdateKind::Optimistic => None,
            _ => Some((
                BeaconBlockHeader::read(&mut r)?,
                r.roots(state::FINALITY_BRANCH_LEN)?,
            )),
        };
        let offset = r.u32()? as usize;
        let signature_slot = r.u64()?;
        if offset != r.pos {
            return None;
        }
        let sync_aggregate = SyncAggregate::decode(&bytes[offset..])?;
        Some(Self {
            attested_header,
            next_sync_committee,
            finalized,
            sync_aggregate,
            signature_slot,
        })
    }

    /// Bytes on the wire split by part: (header(s), committee, branches, bitfield, proof, other).
    pub fn wire_breakdown(&self) -> WireBreakdown {
        let headers = BeaconBlockHeader::SIZE * (1 + self.finalized.is_some() as usize);
        let committee = self
            .next_sync_committee
            .as_ref()
            .map_or(0, |_| SyncCommittee::SIZE);
        let branches = 32
            * (self
                .next_sync_committee
                .as_ref()
                .map_or(0, |(_, b)| b.len())
                + self.finalized.as_ref().map_or(0, |(_, b)| b.len()));
        WireBreakdown {
            headers,
            committee,
            branches,
            bitfield: 64,
            proof: self.sync_aggregate.proof.len(),
            other: 4 + 8 + 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireBreakdown {
    pub headers: usize,
    pub committee: usize,
    pub branches: usize,
    pub bitfield: usize,
    pub proof: usize,
    /// Offsets and `signature_slot`.
    pub other: usize,
}

impl WireBreakdown {
    pub fn total(&self) -> usize {
        self.headers + self.committee + self.branches + self.bitfield + self.proof + self.other
    }
}

/// A header with its proposer's leanXMSS signature and the SSZ branches that tie the
/// proposer's index and key to a committee-verified state (the anchor).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposerSignedHeader {
    pub header: BeaconBlockHeader,
    pub signature: Vec<u8>,
    /// Root of the committee-verified block whose state proves the proposer.
    pub anchor_block_root: Root,
    pub lookahead_chunk: Root,
    pub lookahead_branch: Vec<Root>,
    pub proposer_pubkey: Pubkey,
    pub validator_branch: Vec<Root>,
}

impl ProposerSignedHeader {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.header.encode(&mut out);
        out.extend(&self.signature);
        out.extend(self.anchor_block_root);
        out.extend(self.lookahead_chunk);
        self.lookahead_branch.iter().for_each(|r| out.extend(r));
        out.extend(self.proposer_pubkey);
        self.validator_branch.iter().for_each(|r| out.extend(r));
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let v = Self {
            header: BeaconBlockHeader::read(&mut r)?,
            signature: r.bytes(SIGNATURE_SIZE)?.to_vec(),
            anchor_block_root: r.array()?,
            lookahead_chunk: r.array()?,
            lookahead_branch: r.roots(state::LOOKAHEAD_BRANCH_LEN)?,
            proposer_pubkey: r.array()?,
            validator_branch: r.roots(state::VALIDATOR_BRANCH_LEN)?,
        };
        (r.pos == bytes.len()).then_some(v)
    }
}
