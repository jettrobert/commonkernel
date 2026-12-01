//! Our Rust pricing against genai-prices' own Python library (the oracle), on the same data.
//! `scripts/price-oracle.py` computed `tests/fixtures/prices/oracle.json`; regenerate it after
//! refreshing the price data or changing the cases.

use commonkernel::pricing::{self, Tokens, data};
use serde_json::Value;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/prices");

fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(format!("{DIR}/{name}")).unwrap()).unwrap()
}

/// `2026-10-23T09:04:47.386612Z` → nanoseconds since the epoch.
fn wall_ns(at: &str) -> i64 {
    let (date, time) = at.trim_end_matches('Z').split_once('T').unwrap();
    let d: Vec<u32> = date.split('-').map(|x| x.parse().unwrap()).collect();
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let t: Vec<i64> = hms.split(':').map(|x| x.parse().unwrap()).collect();
    let frac_ns: i64 = format!("{frac:0<9}")[..9].parse().unwrap();
    (data::days_from_civil(d[0] as i32, d[1], d[2]) * 86_400 + t[0] * 3600 + t[1] * 60 + t[2])
        * 1_000_000_000
        + frac_ns
}

#[test]
fn rust_matches_genai_prices_to_the_picodollar() {
    let cases = load("cases.json");
    let oracle = load("oracle.json");
    assert_eq!(
        oracle["data_commit"].as_str(),
        Some(data::version().0),
        "oracle.json was computed on different price data: rerun scripts/price-oracle.py"
    );
    let results = oracle["results"].as_array().unwrap();
    for (c, o) in cases["cases"].as_array().unwrap().iter().zip(results) {
        let name = c["name"].as_str().unwrap();
        assert_eq!(
            o["name"].as_str(),
            Some(name),
            "cases and oracle out of step"
        );
        let n = |k: &str| c[k].as_u64().unwrap();
        let tokens = Tokens {
            input: n("input"),
            cache_read: n("cache_read"),
            cache_write: n("cache_write"),
            output: n("output"),
        };
        let q = pricing::quote(
            c["url"].as_str().unwrap(),
            c["model"].as_str().unwrap(),
            wall_ns(c["at"].as_str().unwrap()),
            tokens,
        );
        let ours = q
            .total()
            .unwrap_or_else(|| panic!("{name}: no price: {:?}", q.notes));
        let theirs = o["pusd"].as_i64().unwrap() as i128;
        if c["local_rule"].as_bool() == Some(true) {
            // Our overlay intentionally differs here, and says so.
            assert_ne!(
                ours, theirs,
                "{name}: the local rule should change the price"
            );
            assert!(
                q.notes.iter().any(|n| n.starts_with("local rule")),
                "{name}: {:?}",
                q.notes
            );
        } else {
            assert_eq!(
                ours,
                theirs,
                "{name}: ours {} vs genai-prices {}",
                pricing::usd_exact(ours),
                o["total_price"]
            );
        }
    }
}
