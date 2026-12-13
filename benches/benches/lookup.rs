//! Time to build the response body of a lookup, without the HTTP stack.
//!
//! Runs on `tests-data/GeoIP2-City-Test_1`, or on the database in `ATLAS_BENCH_DB_PATH` if
//! `ATLAS_BENCH_DB_VARIANT` is set too. Cargo runs benchmarks in `benches/`, so a relative path
//! starts there. The test database is tiny, so only numbers of a real GeoLite2-City database are
//! worth comparing.

use atlas_rs::config::DownloadConfig;
use atlas_rs::maxmind_db::MaxmindDB;
use atlas_rs::models::{LookupResponseModel, LookupResult};
use atlas_rs::network_utils::SpecialIPCheck;
use criterion::{Criterion, criterion_group, criterion_main};
use std::env;
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

const LOOKUP_TYPES: [&str; 1] = ["city"];

/// Builds the response body the way `services::lookup::handle` does
fn response_body(db: &MaxmindDB, lookup_type: &str, ips: &[IpAddr]) -> String {
    let db = db.current();

    let results = match lookup_type {
        "city" => LookupResult::City(db.lookup(ips)),
        _ => unimplemented!("{lookup_type} lookups are not benchmarked"),
    };

    serde_json::to_string(&LookupResponseModel {
        results,
        database_build_epoch: db.build_epoch(),
    })
    .unwrap()
}

fn load_db() -> MaxmindDB {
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

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(MaxmindDB::init(
            &variant,
            &base_path,
            DownloadConfig::default(),
            false,
        ))
        .unwrap()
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
        let mut group = c.benchmark_group(format!("{}/{lookup_type}", db.variant));

        for (name, ips) in &cases {
            let body: serde_json::Value =
                serde_json::from_str(&response_body(&db, lookup_type, ips)).unwrap();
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
}

criterion_group!(benches, lookup);
criterion_main!(benches);
