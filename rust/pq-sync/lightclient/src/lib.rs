//! Light client for a post-quantum sync committee (PROTOTYPE, not for production).
//!
//! The design keeps Altair's sync committee and light-client protocol and changes only
//! what BLS forces: 512 leanXMSS keys per committee (no aggregate key), and a
//! `SyncAggregate` whose 96-byte BLS signature becomes one leanVM proof of the
//! statement "every participating key signed the committee message". See README.md.
//!
//! The crate does no cryptography of its own: SSZ / Merkle checks here, signature and
//! proof checks by leanVM (`aggregation::AggregateProof::verify`, `lean_xmss::verify`).
//! It needs `std` (leanVM's verifier does), and builds for wasm32.

pub mod ssz;
pub mod statement;
pub mod store;
pub mod types;

pub use store::{Error, LightClientStore, UnconfirmedHead};
pub use types::*;

/// Compiles leanVM's aggregation guest, which every proof check needs first (several
/// seconds, ~150 MiB peak). Call it early, e.g. while the bootstrap downloads;
/// otherwise the first update pays for it.
pub fn warm_up() {
    aggregation::unified_guest();
}
