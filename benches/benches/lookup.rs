//! Time to build the response body of a lookup, without the HTTP stack.
//!
//! Runs on `tests-data/GeoIP2-City-Test_1`, or on the database in `ATLAS_BENCH_DB_PATH` if
//! `ATLAS_BENCH_DB_VARIANT` is set too. Cargo runs benchmarks in `benches/`, so a relative path
//! starts there. The test database is tiny, so only numbers of a real GeoLite2-City database are
//! worth comparing.
//!
//! If `ATLAS_BENCH_BIN_PATH` names an IP2Location BIN file, its lookup type is measured as well,
//! under the name of the file. No BIN database is committed, so there is no default for it.

use atlas_rs::config::MaxmindConfig;
use atlas_rs::database::Database;
use atlas_rs::engine::{Engine, LookupType, Product};
use atlas_rs::network_utils::SpecialIPCheck;
use atlas_rs::services;
use atlas_rs::source::{MaxmindSource, Source};
use criterion::{Criterion, criterion_group, criterion_main};
use std::env;
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

const LOOKUP_TYPES: [&str; 2] = ["city", "raw"];

/// Builds the response body the way `services::lookup::handle` does
fn response_body(db: &Database, lookup_type: &str, ips: &[IpAddr]) -> Vec<u8> {
    let lookup_type: LookupType = lookup_type.parse().unwrap();
    let db = db.current();

    services::lookup::response_body(&db.engine, lookup_type, ips)
}

fn load_db() -> Database {
    let (base_path, variant) = match (
        env::var("ATLAS_BENCH_DB_PATH"),
        env::var("ATLAS_BENCH_DB_VARIANT"),
    ) {
        (Ok(base_path), Ok(variant)) => (base_path, variant),
        _ => {
            let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
            let base_path = repo.join("tests-data").display().to_string();
            (base_path, "GeoIP2-City-Test".to_string())
        }
    };

    // Without credentials, so nothing is ever downloaded
    let source = Source::Maxmind(MaxmindSource::new(MaxmindConfig {
        variant,
        ..MaxmindConfig::default()
    }));

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(Database::init(source, &base_path, false))
        .unwrap()
}

/// The BIN file of `ATLAS_BENCH_BIN_PATH` under its name, and the lookup type of its product
fn load_bin() -> Option<(String, Engine, &'static str)> {
    let path = env::var("ATLAS_BENCH_BIN_PATH").ok()?;
    let path = Path::new(&path);
    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
    let engine = Engine::open(path).unwrap();
    let lookup_type = match &engine {
        Engine::Ip2Location(bin) if bin.product() == Product::Ip2Proxy => "ip2proxy",
        Engine::Ip2Location(_) => "ip2location",
        Engine::Mmdb(_) => panic!("ATLAS_BENCH_BIN_PATH is not a BIN file"),
    };

    Some((name, engine, lookup_type))
}

/// Publicly routable IPv4 addresses without duplicates, from a fixed seed so runs are comparable
fn random_ips(count: usize, mut seed: u64) -> Vec<IpAddr> {
    let mut ips = Vec::with_capacity(count);

    while ips.len() < count {
        // xorshift64
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;

        let ip = IpAddr::V4(Ipv4Addr::from(seed as u32));

        if !ip.is_special_ip() && !ips.contains(&ip) {
            ips.push(ip);
        }
    }

    ips
}

fn lookup(c: &mut Criterion) {
    let db = load_db();

    // The seeds of the prototype that the plan's measurements come from
    let cases = [
        ("1_address", random_ips(1, 0x2545_F491_4F6C_DD1D)),
        ("50_addresses", random_ips(50, 0x9E37_79B9_7F4A_7C15)),
    ];

    for lookup_type in LOOKUP_TYPES {
        // The database is part of the name, so criterion never compares two databases
        let mut group = c.benchmark_group(format!("{}/{lookup_type}", db.name()));

        for (name, ips) in &cases {
            let body: serde_json::Value =
                serde_json::from_slice(&response_body(&db, lookup_type, ips)).unwrap();
            let found = body["results"]
                .as_object()
                .unwrap()
                .values()
                .filter(|record| !record.is_null())
                .count();
            println!("{name}: {found} of {} addresses found", ips.len());

            group.bench_function(*name, |b| {
                b.iter(|| response_body(black_box(&db), black_box(lookup_type), black_box(ips)));
            });
        }

        group.finish();
    }

    // Straight on the engine, so without the `current()` of the cases above
    if let Some((name, engine, lookup_type)) = load_bin() {
        let mut group = c.benchmark_group(format!("{name}/{lookup_type}"));
        let lookup_type: LookupType = lookup_type.parse().unwrap();

        for (name, ips) in &cases {
            let body = services::lookup::response_body(&engine, lookup_type, ips);
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let found = body["results"]
                .as_object()
                .unwrap()
                .values()
                .filter(|record| !record.is_null())
                .count();
            println!("{name}: {found} of {} addresses found", ips.len());

            group.bench_function(*name, |b| {
                b.iter(|| {
                    services::lookup::response_body(
                        black_box(&engine),
                        black_box(lookup_type),
                        black_box(ips),
                    )
                });
            });
        }

        group.finish();
    }
}

criterion_group!(benches, lookup);
criterion_main!(benches);
