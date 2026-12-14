//! Native helper: prove aggregates of N leanXMSS signatures over one message, save proof + claims, time verification.
use aggregation::{AggregateClaims, AggregateProof, OutputClaims, signers_cache};
use std::time::Instant;

type P = experimental_dispatch::ExperimentalProver;

fn peak_rss_mib() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    u.ru_maxrss as f64 / 1024.0
}

fn median(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let m = if v.len() % 2 == 1 { v[v.len() / 2] } else { (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0 };
    (m, v[0], v[v.len() - 1])
}

fn save(dir: &str, name: &str, claims: &AggregateClaims, proof: &AggregateProof) {
    std::fs::write(format!("{dir}/{name}.proof"), proof.to_bytes()).unwrap();
    std::fs::write(format!("{dir}/{name}.claims"), claims.to_bytes()).unwrap();
}

fn load(dir: &str, name: &str) -> (AggregateClaims, AggregateProof) {
    let c = AggregateClaims::from_bytes(&std::fs::read(format!("{dir}/{name}.claims")).unwrap()).unwrap();
    let p = AggregateProof::from_bytes(&std::fs::read(format!("{dir}/{name}.proof")).unwrap()).unwrap();
    (c, p)
}

fn verify_times(claims: &AggregateClaims, proof: &AggregateProof) -> (f64, f64, f64) {
    for _ in 0..3 {
        assert!(proof.verify(claims));
    }
    let mut t = Vec::new();
    for _ in 0..20 {
        let s = Instant::now();
        assert!(proof.verify(claims));
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    median(t)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = &args[2];
    let t = Instant::now();
    aggregation::unified_guest();
    eprintln!("guest compile {:.3} s, peak rss {:.0} MiB", t.elapsed().as_secs_f64(), peak_rss_mib());
    lean_vm::setup(0);
    match args[1].as_str() {
        // prove <dir> <name> <n> <rate>
        "prove" => {
            let (name, n, rate): (&str, usize, usize) = (&args[3], args[4].parse().unwrap(), args[5].parse().unwrap());
            let from: usize = args.get(6).map_or(0, |a| a.parse().unwrap());
            let signers = signers_cache::get_signers::<P>(from + n)[from..].to_vec();
            // warm-up pass, then measured pass
            let mut times = Vec::new();
            let mut out = None;
            for _ in 0..2 {
                let s = Instant::now();
                let r = aggregation::aggregate::<P>(&[], signers.clone(), vec![], None, OutputClaims::All, rate)
                    .expect("aggregates");
                times.push(s.elapsed().as_secs_f64());
                out = Some(r);
            }
            let (claims, proof, _) = out.unwrap();
            save(dir, name, &claims, &proof);
            let (m, lo, hi) = verify_times(&claims, &proof);
            println!(
                "{{\"name\":\"{name}\",\"n\":{n},\"rate\":{rate},\"proof_bytes\":{},\"claims_bytes\":{},\"prove_s\":{:.3},\"verify_ms_median\":{m:.3},\"verify_ms_min\":{lo:.3},\"verify_ms_max\":{hi:.3},\"peak_rss_mib\":{:.0}}}",
                proof.to_bytes().len(), claims.to_bytes().len(), times[1], peak_rss_mib()
            );
        }
        // recurse <dir> <name> <rate> <child1> <child2>
        "recurse" => {
            let (name, rate): (&str, usize) = (&args[3], args[4].parse().unwrap());
            let children: Vec<_> = args[5..].iter().map(|c| load(dir, c)).collect();
            let mut times = Vec::new();
            let mut out = None;
            for _ in 0..2 {
                let s = Instant::now();
                let r = aggregation::aggregate::<P>(&children, vec![], vec![], None, OutputClaims::All, rate)
                    .expect("aggregates");
                times.push(s.elapsed().as_secs_f64());
                out = Some(r);
            }
            let (claims, proof, _) = out.unwrap();
            save(dir, name, &claims, &proof);
            let (m, lo, hi) = verify_times(&claims, &proof);
            println!(
                "{{\"name\":\"{name}\",\"n\":{},\"rate\":{rate},\"proof_bytes\":{},\"claims_bytes\":{},\"prove_s\":{:.3},\"verify_ms_median\":{m:.3},\"verify_ms_min\":{lo:.3},\"verify_ms_max\":{hi:.3},\"peak_rss_mib\":{:.0}}}",
                claims.lean_xmss.len(), proof.to_bytes().len(), claims.to_bytes().len(), times[1], peak_rss_mib()
            );
        }
        // verify <dir> <name>
        "verify" => {
            let (c, p) = load(dir, &args[3]);
            let (m, lo, hi) = verify_times(&c, &p);
            println!("{{\"name\":\"{}\",\"verify_ms_median\":{m:.3},\"verify_ms_min\":{lo:.3},\"verify_ms_max\":{hi:.3}}}", args[3]);
        }
        _ => panic!("unknown command"),
    }
}
