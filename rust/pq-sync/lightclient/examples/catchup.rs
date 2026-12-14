//! Measures a light client catching up across periods and following the head:
//! `cargo run --release --example catchup -- <fixtures run dir>`
//! (also built for wasm32-wasip1 and run under Node by scripts/measure-wasm.sh).
//!
//! Prints JSON: guest setup (once), bootstrap, per-update verify time, bytes downloaded,
//! proposer-header check time.

use myotis_pq_sync::*;
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn field<'a>(json: &'a str, key: &str) -> &'a str {
    let at = json.find(&format!("\"{key}\":")).unwrap() + key.len() + 3;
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

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() { 0.0 } else { v[v.len() / 2] }
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("fixtures run directory"));
    let read = |rel: &str| std::fs::read(dir.join(rel)).unwrap();
    let json = String::from_utf8(read("config.json")).unwrap();
    let config = Config {
        slots_per_epoch: field(&json, "slots_per_epoch").parse().unwrap(),
        epochs_per_period: field(&json, "epochs_per_period").parse().unwrap(),
        cadence: field(&json, "cadence").parse().unwrap(),
        fork_version: unhex(field(&json, "fork_version")).try_into().unwrap(),
        genesis_validators_root: unhex(field(&json, "genesis_validators_root"))
            .try_into()
            .unwrap(),
    };
    let per_period = config.slots_per_epoch * config.epochs_per_period;

    let t = Instant::now();
    warm_up();
    let setup_ms = ms(t);

    let t = Instant::now();
    let boot_bytes = read("bootstrap.ssz");
    let root: [u8; 32] = unhex(std::str::from_utf8(&read("trusted_block_root.hex")).unwrap())
        .try_into()
        .unwrap();
    let mut store = LightClientStore::bootstrap(
        config.clone(),
        root,
        &LightClientBootstrap::decode(&boot_bytes).unwrap(),
    )
    .unwrap();
    let bootstrap_ms = ms(t);

    // Catch-up: the last full update of every period.
    let mut names: Vec<String> = std::fs::read_dir(dir.join("updates"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".full.ssz"))
        .collect();
    names.sort();
    let slots: Vec<u64> = names.iter().map(|n| n[..6].parse().unwrap()).collect();
    let picked: Vec<usize> = (0..slots.len())
        .filter(|&i| {
            slots
                .get(i + 1)
                .is_none_or(|n| n / per_period != slots[i] / per_period)
        })
        .collect();
    let (mut bytes, mut verify) = (boot_bytes.len(), vec![]);
    let (mut header_ms, mut header_bytes) = (vec![], 0);
    let t_all = Instant::now();
    for (n, &i) in picked.iter().enumerate() {
        let b = read(&format!("updates/{}", names[i]));
        bytes += b.len();
        let t = Instant::now();
        let u = LightClientUpdate::decode(UpdateKind::Full, &b).unwrap();
        store.process_update(&u).unwrap();
        verify.push(ms(t));
        // Before the last update: follow the head on proposer signatures for the
        // slots until the next committee signature (anchored on this update's block).
        if n + 2 == picked.len() {
            let first = store.optimistic_header.slot + 1;
            for slot in first..first + config.cadence.min(32) - 1 {
                let Ok(b) = std::fs::read(dir.join(format!("headers/{slot:06}.ssz"))) else {
                    break;
                };
                header_bytes = b.len();
                let t = Instant::now();
                let p = ProposerSignedHeader::decode(&b).unwrap();
                store.process_proposer_header(&p, slot).unwrap();
                header_ms.push(ms(t));
            }
        }
    }
    let catchup_ms = ms(t_all) - header_ms.iter().sum::<f64>();

    println!(
        "{{\"target\": \"{}\", \"guest_setup_ms\": {setup_ms:.0}, \"bootstrap_ms\": {bootstrap_ms:.1}, \"updates\": {}, \"periods_crossed\": {}, \"download_bytes\": {bytes}, \"update_verify_ms_median\": {:.1}, \"update_verify_ms_max\": {:.1}, \"catchup_verify_ms_total\": {catchup_ms:.0}, \"proposer_headers_checked\": {}, \"proposer_header_bytes\": {header_bytes}, \"proposer_header_ms_median\": {:.2}}}",
        std::env::consts::ARCH,
        picked.len(),
        store.store_period(),
        median(verify.clone()),
        verify.iter().cloned().fold(0.0, f64::max),
        header_ms.len(),
        median(header_ms),
    );
}
