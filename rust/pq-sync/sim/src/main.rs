//! pq-sync-sim: a deterministic toy beacon chain with a post-quantum sync committee.
//!
//! It plays every role the consensus layer would: validators with leanXMSS keys
//! (some with several committee seats), committees sampled per period, a block per
//! slot signed by its proposer, and every `cadence`-th block carrying a `SyncAggregate`
//! whose leanVM proof an aggregator made. Each included aggregate is checked as block
//! processing would check it (`process_sync_aggregate`), and the light-client data a
//! full node serves is written to disk: bootstrap, updates of the three kinds,
//! proposer-signed headers, and a few deliberately bad messages for the tests.
//!
//! Usage:
//!   pq-sync-sim chain   --out DIR [--cadence K] [--slots N] [--epochs-per-period E]
//!                       [--validators V] [--participation P] [--rate R]
//!   pq-sync-sim subnets --out DIR [--rate R]      (512 signers: one proof vs 4 x 128 merged)
//!
//! Proofs are cached in DIR/../proof-cache by statement, so an interrupted run resumes.

mod chain;

use std::collections::HashMap;

pub type P = experimental_dispatch::ExperimentalProver;

fn args() -> (String, HashMap<String, String>) {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().unwrap_or_default();
    let mut map = HashMap::new();
    while let Some(k) = it.next() {
        let v = it.next().unwrap_or_else(|| panic!("{k} needs a value"));
        map.insert(k.trim_start_matches("--").to_string(), v);
    }
    (cmd, map)
}

fn main() {
    let (cmd, a) = args();
    let get = |k: &str, d: &str| a.get(k).cloned().unwrap_or_else(|| d.to_string());
    lean_vm::setup(0);
    let opts = chain::Options {
        out: get("out", "fixtures/run").into(),
        cadence: get("cadence", "32").parse().unwrap(),
        slots: get("slots", "256").parse().unwrap(),
        epochs_per_period: get("epochs-per-period", "4").parse().unwrap(),
        validators: get("validators", "2048").parse().unwrap(),
        participation: get("participation", "0.9").parse().unwrap(),
        rate: get("rate", "2").parse().unwrap(),
    };
    match cmd.as_str() {
        "chain" => chain::run(&opts),
        "subnets" => chain::subnets(&opts),
        _ => {
            eprintln!(
                "usage: pq-sync-sim chain|subnets --out DIR [options], see the source header"
            );
            std::process::exit(2);
        }
    }
}
