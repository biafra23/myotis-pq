//! The one statement a sync aggregate proves, as leanVM claims.
//!
//! Duplicate seats (a validator sampled into several of the 512 seats): leanVM rejects
//! a claim list that is not strictly sorted, so the statement holds each participating
//! key once, sorted by key bytes. The rule this prototype defines:
//!
//! - all seats of one key must carry the same participation bit (otherwise the
//!   aggregate is invalid);
//! - the statement is `sorted(set(pubkeys[i] for i with bit i set))`, each with the
//!   committee message;
//! - participation (the 2/3 threshold, rewards) counts seats, as in Altair, so a key
//!   holding three seats counts three times iff it is in the statement.

use crate::types::{Message, SYNC_COMMITTEE_SIZE, SyncAggregate, SyncCommittee};
use aggregation::AggregateClaims;
use lean_xmss::LeanXmssPublicKey;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementError {
    /// Seats `a` and `b` hold the same key but only one of them is set.
    InconsistentDuplicateSeats { a: usize, b: usize },
    /// No seat participated: there is nothing to prove (the proof must be empty).
    Empty,
}

/// The distinct participating keys, sorted, after the duplicate-seat check.
pub fn participating_keys(
    committee: &SyncCommittee,
    agg: &SyncAggregate,
) -> Result<Vec<[u8; 36]>, StatementError> {
    let mut first_seat: BTreeMap<[u8; 36], usize> = BTreeMap::new();
    for i in 0..SYNC_COMMITTEE_SIZE {
        let pk = committee.pubkeys[i];
        match first_seat.get(&pk) {
            Some(&a) if agg.bit(a) != agg.bit(i) => {
                return Err(StatementError::InconsistentDuplicateSeats { a, b: i });
            }
            Some(_) => {}
            None => {
                first_seat.insert(pk, i);
            }
        }
    }
    let keys: Vec<[u8; 36]> = first_seat
        .into_iter()
        .filter(|(_, i)| agg.bit(*i))
        .map(|(pk, _)| pk)
        .collect();
    if keys.is_empty() {
        Err(StatementError::Empty)
    } else {
        Ok(keys)
    }
}

/// The leanVM claims of the statement: `(pubkey, message)` per distinct participating
/// key, sorted by key bytes. `LeanXmssPublicKey`'s derived `Ord` compares
/// `(merkle_root, public_param)`, its byte layout, so byte order is leanVM's order.
pub fn claims(
    committee: &SyncCommittee,
    agg: &SyncAggregate,
    message: &Message,
) -> Result<AggregateClaims, StatementError> {
    let lean_xmss = participating_keys(committee, agg)?
        .into_iter()
        .map(|pk| (LeanXmssPublicKey::from_bytes(&pk), *message))
        .collect();
    Ok(AggregateClaims {
        lean_xmss,
        lean_sphincs: vec![],
        da_commitment: None,
    })
}
