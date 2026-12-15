mod common;

use atlas_rs::engine::{Engine, Ip2LocationEngine, LookupType, MAX_RECORD_BYTES, Product};
use common::bin::{
    BinFile, Cell, DB11_MOUNTAIN_VIEW, DB11_UNKNOWN, IP2LOCATION, IP2PROXY, PX2_NONE, PX2_VPN,
    country, db11, db11_row, db11_unknown, px2, set_u32, text, u32_at,
};
use serde_json::{Value, json};
use std::net::IpAddr;

/// 2024-03-15, and midnight UTC of that day
const DATE: (u8, u8, u8) = (24, 3, 15);
const BUILD_EPOCH: u64 = 1_710_460_800;
const YEAR_2255_EPOCH: u64 = 9_000_028_800;

const GEOIP2_TYPES: [LookupType; 8] = [
    LookupType::AnonymousIp,
    LookupType::Asn,
    LookupType::City,
    LookupType::ConnectionType,
    LookupType::Country,
    LookupType::DensityIncome,
    LookupType::Enterprise,
    LookupType::Isp,
];

/// The columns of the packages `DB1` to `DB26` in the order of a row, behind its first address.
/// These are the position tables of the official library read the other way round, per package
/// and not per column, so a slip in either copy shows.
#[rustfmt::skip]
const DB_COLUMNS: [&[&str]; 26] = [
    &["country_code"],
    &["country_code", "isp"],
    &["country_code", "region_name", "city_name"],
    &["country_code", "region_name", "city_name", "isp"],
    &["country_code", "region_name", "city_name", "latitude", "longitude"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "isp"],
    &["country_code", "region_name", "city_name", "isp", "domain"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "isp", "domain"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "isp", "domain"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "time_zone", "net_speed"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "idd_code", "area_code"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "time_zone", "net_speed", "weather_station_code", "weather_station_name"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code", "weather_station_code", "weather_station_name"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "isp", "domain", "mcc", "mnc", "mobile_brand"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code", "weather_station_code", "weather_station_name", "mcc", "mnc", "mobile_brand"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "idd_code", "area_code", "elevation"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code", "weather_station_code", "weather_station_name", "mcc", "mnc", "mobile_brand", "elevation"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "isp", "domain", "mcc", "mnc", "mobile_brand", "usage_type"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code", "weather_station_code", "weather_station_name", "mcc", "mnc", "mobile_brand", "elevation", "usage_type"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code", "weather_station_code", "weather_station_name", "mcc", "mnc", "mobile_brand", "elevation", "usage_type", "address_type", "category"],
    &["country_code", "region_name", "city_name", "latitude", "longitude", "zip_code", "time_zone", "isp", "domain", "net_speed", "idd_code", "area_code", "weather_station_code", "weather_station_name", "mcc", "mnc", "mobile_brand", "elevation", "usage_type", "address_type", "category", "district", "asn", "as", "as_domain", "as_usage_type", "as_cidr"],
];

/// The columns of the packages `PX1` to `PX12` in the order of a row
#[rustfmt::skip]
const PX_COLUMNS: [&[&str]; 12] = [
    &["country_code"],
    &["proxy_type", "country_code"],
    &["proxy_type", "country_code", "region_name", "city_name"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type", "asn", "as"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type", "asn", "as", "last_seen"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type", "asn", "as", "last_seen", "threat"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type", "asn", "as", "last_seen", "threat"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type", "asn", "as", "last_seen", "threat", "provider"],
    &["proxy_type", "country_code", "region_name", "city_name", "isp", "domain", "usage_type", "asn", "as", "last_seen", "threat", "provider", "fraud_score"],
];

/// The order in which the fields of a record are written, whatever the order of the columns
const DB_FIELDS: [&str; 28] = [
    "country_code",
    "country_name",
    "region_name",
    "city_name",
    "isp",
    "latitude",
    "longitude",
    "domain",
    "zip_code",
    "time_zone",
    "net_speed",
    "idd_code",
    "area_code",
    "weather_station_code",
    "weather_station_name",
    "mcc",
    "mnc",
    "mobile_brand",
    "elevation",
    "usage_type",
    "address_type",
    "category",
    "district",
    "asn",
    "as",
    "as_domain",
    "as_usage_type",
    "as_cidr",
];

const PX_FIELDS: [&str; 15] = [
    "country_code",
    "country_name",
    "region_name",
    "city_name",
    "isp",
    "proxy_type",
    "domain",
    "usage_type",
    "asn",
    "as",
    "last_seen",
    "threat",
    "provider",
    "fraud_score",
    "is_proxy",
];

fn load(file: &[u8]) -> Ip2LocationEngine {
    Ip2LocationEngine::load(file.to_vec()).unwrap()
}

fn engine_of(file: &[u8]) -> Engine {
    Engine::Ip2Location(load(file))
}

fn load_error(file: &[u8]) -> String {
    Ip2LocationEngine::load(file.to_vec())
        .unwrap_err()
        .to_string()
}

/// The `results` object as it is written, for addresses as they are requested
fn results(engine: &Engine, lookup_type: LookupType, ips: &[&str]) -> String {
    let ips: Vec<IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
    let mut out = Vec::new();
    engine.write_results(lookup_type, &ips, &mut out);

    String::from_utf8(out).unwrap()
}

/// The record of one address as the reader finds it, a special address included
fn record(engine: &Ip2LocationEngine, ip: &str) -> Option<String> {
    let mut out = Vec::new();

    engine
        .write_record(ip.parse().unwrap(), &mut out)
        .then(|| String::from_utf8(out).unwrap())
}

/// The record of the one data row of a file with the columns `cells`
fn record_of(product: u8, package_type: u8, cells: Vec<Cell>) -> Option<String> {
    let file = BinFile {
        product,
        package_type,
        date: DATE,
        ipv4: vec![(0, cells)],
        ipv6: vec![],
        indexed: false,
    };

    record(&load(&file.build()), "1.1.1.1")
}

/// A small file without an index: `DB1`, one country per row
fn db1() -> BinFile {
    BinFile {
        product: IP2LOCATION,
        package_type: 1,
        date: DATE,
        ipv4: vec![
            (0, vec![country("-", "-")]),
            (0x0100_0000, vec![country("AU", "Australia")]),
            (0x0200_0000, vec![country("FR", "France")]),
        ],
        ipv6: vec![
            (0, vec![country("-", "-")]),
            (0x2a00 << 112, vec![country("DE", "Germany")]),
        ],
        indexed: false,
    }
}

fn db1_record(code: &str, name: &str) -> String {
    format!(r#"{{"country_code":"{code}","country_name":"{name}"}}"#)
}

#[test]
fn test_engine_open_reads_a_bin_file_by_its_extension() {
    let dir = tempfile::TempDir::new().unwrap();

    for name in ["DB11LITEBIN.bin", "IP2LOCATION-LITE-DB11.BIN", "x.Bin"] {
        let path = dir.path().join(name);
        std::fs::write(&path, db11(DATE).build()).unwrap();

        let engine = Engine::open(&path).unwrap();

        assert!(matches!(engine, Engine::Ip2Location(_)), "{name}");
        assert_eq!(engine.format(), "bin");
        assert_eq!(engine.build_epoch(), BUILD_EPOCH);
        assert_eq!(
            results(&engine, LookupType::Ip2Location, &["8.8.8.8"]),
            format!(r#"{{"8.8.8.8":{DB11_MOUNTAIN_VIEW}}}"#)
        );
    }

    // The extension decides, not the content
    let path = dir.path().join("city.bin");
    std::fs::write(&path, common::city_mmdb()).unwrap();
    let err = Engine::open(&path).unwrap_err().to_string();

    assert!(err.starts_with("Invalid IP2Location BIN file: "), "{err}");

    let path = dir.path().join("db11.mmdb");
    std::fs::write(&path, db11(DATE).build()).unwrap();

    assert!(
        Engine::open(&path)
            .unwrap_err()
            .is::<maxminddb::MaxMindDbError>()
    );

    assert!(Engine::open(&dir.path().join("missing.bin")).is_err());
}

#[test]
fn test_build_epoch_is_midnight_of_the_build_date() {
    for (date, epoch) in [
        (DATE, BUILD_EPOCH),
        ((0, 1, 1), 946_684_800),
        ((20, 12, 28), 1_609_113_600),
        ((24, 2, 29), 1_709_164_800),
        ((99, 12, 31), 4_102_358_400),
    ] {
        let engine = load(&db11(date).build());

        assert_eq!(engine.build_epoch(), epoch, "{date:?}");
        assert_eq!(engine.product(), Product::Ip2Location);
    }

    assert_eq!(load(&px2(DATE).build()).product(), Product::Ip2Proxy);
}

#[test]
fn test_debug_does_not_print_the_file() {
    let file = db11(DATE).build();
    let debug = format!("{:?}", engine_of(&file));

    assert!(debug.contains("Ip2Location"), "{debug}");
    assert!(debug.contains(&format!("len: {}", file.len())), "{debug}");
    assert!(debug.len() < 2000, "{}", debug.len());
}

#[test]
fn test_ipv4_and_ipv6_records() {
    let engine = engine_of(&db11(DATE).build());

    assert_eq!(
        results(
            &engine,
            LookupType::Ip2Location,
            &[
                "8.8.8.8",
                "1.0.0.1",
                "2a00:1450:4001::1",
                "2001:200::1",
                "9.9.9.9",
                "2a02::1"
            ],
        ),
        format!(
            r#"{{"8.8.8.8":{DB11_MOUNTAIN_VIEW},"1.0.0.1":{},"2a00:1450:4001::1":{DB11_MOUNTAIN_VIEW},"2001:200::1":{},"9.9.9.9":{DB11_UNKNOWN},"2a02::1":{DB11_UNKNOWN}}}"#,
            r#"{"country_code":"AU","country_name":"Australia","region_name":"Queensland","city_name":"Brisbane","latitude":-27.5,"longitude":153.0,"zip_code":"4000","time_zone":"+10:00"}"#,
            r#"{"country_code":"JP","country_name":"Japan","region_name":"Tokyo","city_name":"Tokyo","latitude":35.75,"longitude":139.75,"zip_code":"100-0001","time_zone":"+09:00"}"#,
        )
    );
    assert_eq!(results(&engine, LookupType::Ip2Location, &[]), "{}");

    let engine = engine_of(&px2(DATE).build());

    assert_eq!(
        results(
            &engine,
            LookupType::Ip2Proxy,
            &["8.8.8.8", "9.9.9.9", "1.0.0.1", "2a00:1450::1", "2a02::1"],
        ),
        format!(
            r#"{{"8.8.8.8":{PX2_VPN},"9.9.9.9":{PX2_NONE},"1.0.0.1":{},"2a00:1450::1":{PX2_VPN},"2a02::1":{PX2_NONE}}}"#,
            r#"{"country_code":"AU","country_name":"Australia","proxy_type":"DCH","is_proxy":2}"#,
        )
    );
}

/// The official libraries look these up in the IPv4 rows
#[test]
fn test_ipv4_mapped_6to4_and_teredo_addresses() {
    // 8.8.8.8 is 0808:0808, and f7f7:f7f7 with its bits inverted
    let ips = [
        "::ffff:8.8.8.8",
        "2002:808:808::",
        "2002:808:808:1234:5678:9abc:def0:1",
        "2001:0:4136:e378:8000:63bf:f7f7:f7f7",
        "2001::f7f7:f7f7",
    ];

    for file in [db11(DATE), without_ipv6(db11(DATE))] {
        let engine = engine_of(&file.build());
        let results: Value =
            serde_json::from_str(&results(&engine, LookupType::Ip2Location, &ips)).unwrap();

        for ip in ips {
            let ip = ip.parse::<IpAddr>().unwrap().to_string();

            assert_eq!(results[&ip]["city_name"], "Mountain View", "{ip}");
        }
    }

    // Next to the three ranges: an IPv6 address, which is in an IPv6 row
    let engine = load(&db11(DATE).build());

    for ip in [
        "::fffe:808:808",
        "::808:808",
        "2003:808:808::",
        "2001:1::f7f7:f7f7",
    ] {
        assert_eq!(record(&engine, ip).as_deref(), Some(DB11_UNKNOWN), "{ip}");
    }
}

fn without_ipv6(mut file: BinFile) -> BinFile {
    file.ipv6.clear();
    file
}

fn without_index(mut file: BinFile) -> BinFile {
    file.indexed = false;
    file
}

#[test]
fn test_file_without_ipv6_rows_has_no_record_for_an_ipv6_address() {
    let file = without_ipv6(db11(DATE)).build();
    let engine = engine_of(&file);

    // The places of the IPv6 rows and of their index are placeholders
    assert_eq!(u32_at(&file, 13), 0);
    assert_eq!(u32_at(&file, 17), 1);
    assert_eq!(u32_at(&file, 25), 1);

    assert_eq!(
        results(
            &engine,
            LookupType::Ip2Location,
            &[
                "2a00:1450::1",
                "8.8.8.8",
                "2001:200::1",
                "::ffff:8.8.8.8",
                "2a02::1"
            ],
        ),
        format!(
            r#"{{"2a00:1450::1":null,"8.8.8.8":{DB11_MOUNTAIN_VIEW},"2001:200::1":null,"::ffff:8.8.8.8":{DB11_MOUNTAIN_VIEW},"2a02::1":null}}"#
        )
    );

    for ip in ["::", "::1", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"] {
        assert_eq!(record(&load(&file), ip), None, "{ip}");
    }
}

/// The addresses at both ends of every row of `db11`, and what is found for them
const BOUNDARIES: [(&str, &str); 22] = [
    ("0.0.0.0", "-"),
    ("0.255.255.255", "-"),
    ("1.0.0.0", "AU"),
    ("1.0.0.255", "AU"),
    ("1.0.1.0", "CN"),
    ("8.8.7.255", "CN"),
    ("8.8.8.0", "US"),
    ("8.8.8.255", "US"),
    ("8.8.9.0", "-"),
    ("239.255.255.255", "-"),
    ("240.0.0.0", "ZZ"),
    ("255.255.255.254", "ZZ"),
    ("::", "-"),
    ("2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff", "-"),
    ("2001:200::", "JP"),
    ("2001:200:ffff:ffff:ffff:ffff:ffff:ffff", "JP"),
    ("2001:201::", "-"),
    ("2a00:144f:ffff:ffff:ffff:ffff:ffff:ffff", "-"),
    ("2a00:1450::", "US"),
    ("2a00:1450:ffff:ffff:ffff:ffff:ffff:ffff", "US"),
    ("2a00:1451::", "-"),
    ("ff00::", "ZZ"),
];

#[test]
fn test_first_and_last_address_of_every_row() {
    for file in [db11(DATE), without_index(db11(DATE))] {
        let engine = load(&file.build());

        for (ip, code) in BOUNDARIES {
            let record: Value = serde_json::from_str(&record(&engine, ip).unwrap()).unwrap();

            assert_eq!(
                record["country_code"], code,
                "{ip}, index: {}",
                file.indexed
            );
        }
    }
}

/// The last address of a family is where the row starts that ends the table. The official
/// libraries look it up as the address before it.
#[test]
fn test_last_address_of_the_file() {
    for file in [db11(DATE), without_index(db11(DATE))] {
        let engine = load(&file.build());

        for ip in [
            "255.255.255.255",
            "255.255.255.254",
            "::ffff:255.255.255.255",
            "2002:ffff:ffff::",
            "2001::",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffe",
        ] {
            let record: Value = serde_json::from_str(&record(&engine, ip).unwrap()).unwrap();

            assert_eq!(record["country_name"], "Last row", "{ip}");
        }
    }
}

/// A table whose rows do not cover every address: it starts above the first address, and its
/// last row starts below the last one
#[test]
fn test_address_outside_every_row() {
    for indexed in [true, false] {
        let file = BinFile {
            ipv4: vec![
                (0x0200_0000, vec![country("FR", "France")]),
                (0x0300_0000, vec![country("DE", "Germany")]),
            ],
            ipv6: vec![(0x2a00 << 112, vec![country("DE", "Germany")])],
            indexed,
            ..db1()
        };
        let mut file = file.build();

        // The rows that end the tables: at 9.0.0.0 and at 2a01::
        let ipv4_end = u32_at(&file, 9) as usize - 1 + 2 * 8;
        let ipv6_end = u32_at(&file, 17) as usize - 1 + 20;
        assert_eq!(u32_at(&file, ipv4_end), u32::MAX);
        set_u32(&mut file, ipv4_end, 0x0900_0000);
        assert_eq!(file[ipv6_end..ipv6_end + 16], [0xff; 16]);
        file[ipv6_end..ipv6_end + 16].copy_from_slice(&(0x2a01_u128 << 112).to_le_bytes());

        let engine = engine_of(&file);

        assert_eq!(
            results(
                &engine,
                LookupType::Ip2Location,
                &[
                    "1.1.1.1",
                    "1.255.255.255",
                    "2.0.0.0",
                    "8.255.255.255",
                    "9.0.0.0",
                    "9.9.9.9",
                    "200.1.1.1",
                    "2001:200::1",
                    "29ff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
                    "2a00::",
                    "2a00:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
                    "2a01::",
                    "2c0f::1",
                ],
            ),
            format!(
                r#"{{"1.1.1.1":null,"1.255.255.255":null,"2.0.0.0":{fr},"8.255.255.255":{de},"9.0.0.0":null,"9.9.9.9":null,"200.1.1.1":null,"2001:200::1":null,"29ff:ffff:ffff:ffff:ffff:ffff:ffff:ffff":null,"2a00::":{de},"2a00:ffff:ffff:ffff:ffff:ffff:ffff:ffff":{de},"2a01::":null,"2c0f::1":null}}"#,
                fr = db1_record("FR", "France"),
                de = db1_record("DE", "Germany"),
            ),
            "index: {indexed}"
        );

        let engine = load(&file);

        for ip in ["0.0.0.0", "255.255.255.255", "::", "ffff::"] {
            assert_eq!(record(&engine, ip), None, "{ip}");
        }
    }
}

/// Older files have no index, the whole table is searched then
#[test]
fn test_file_without_an_index_gives_the_same_records() {
    for file in [db11(DATE), px2(DATE), db1()] {
        let indexed = BinFile {
            indexed: true,
            ..file.clone()
        }
        .build();
        let plain = without_index(file).build();

        assert!(u32_at(&indexed, 21) > 0 && u32_at(&indexed, 25) > 0);
        assert_eq!(u32_at(&plain, 21), 0);
        assert_eq!(u32_at(&plain, 25), 0);
        assert_eq!(indexed.len(), plain.len() + 2 * 8 * 65_536);

        let (indexed, plain) = (load(&indexed), load(&plain));

        for (ip, _) in BOUNDARIES {
            assert!(record(&indexed, ip).is_some(), "{ip}");
            assert_eq!(record(&indexed, ip), record(&plain, ip), "{ip}");
        }
    }
}

/// Many rows, so the search takes more than a step or two: one row for every 256 addresses of
/// 1.0.0.0/8 to 4.0.0.0/8 and for every /32 of 2a00::/16
#[test]
fn test_every_row_of_a_large_table_is_found() {
    let name = |row: usize| vec![country("XX", &format!("row {row}"))];
    let ipv4: Vec<(u32, Vec<Cell>)> = (0..=0x4_0000_u32)
        .map(|row| {
            (
                if row == 0 {
                    0
                } else {
                    0x00ff_ff00 + (row << 8)
                },
                name(row as usize),
            )
        })
        .collect();
    let ipv6: Vec<(u128, Vec<Cell>)> = (0..=0x1_0000_u128)
        .map(|row| {
            (
                if row == 0 {
                    0
                } else {
                    (0x2a00_0000 + row - 1) << 96
                },
                name(row as usize),
            )
        })
        .collect();

    for indexed in [true, false] {
        let file = BinFile {
            ipv4: ipv4.clone(),
            ipv6: ipv6.clone(),
            indexed,
            ..db1()
        };
        let engine = load(&file.build());
        let mut out = Vec::new();
        let mut assert_row = |ip: IpAddr, row: usize| {
            out.clear();

            assert!(engine.write_record(ip, &mut out), "{ip}");
            assert_eq!(
                String::from_utf8_lossy(&out),
                format!(r#"{{"country_code":"XX","country_name":"row {row}"}}"#),
                "{ip}, index: {indexed}"
            );
        };

        for (row, (first, _)) in ipv4.iter().enumerate() {
            assert_row(IpAddr::V4((*first).into()), row);

            if row > 0 {
                assert_row(IpAddr::V4((first - 1).into()), row - 1);
            }
        }

        for (row, (first, _)) in ipv6.iter().enumerate().step_by(7) {
            assert_row(IpAddr::V6((*first).into()), row);

            if row > 0 {
                assert_row(IpAddr::V6((first - 1).into()), row - 1);
            }
        }

        assert_row("255.255.255.255".parse().unwrap(), ipv4.len() - 1);
        assert_row("ffff::".parse().unwrap(), ipv6.len() - 1);
    }
}

/// `file` with `extra` more columns in every row, behind the ones of its package
fn with_appended_columns(mut file: BinFile, extra: usize) -> BinFile {
    let cells = |row: usize| {
        (0..extra).map(move |column| match column % 3 {
            0 => text(&format!("appended {row} {column}")),
            1 => Cell::Raw(u32::MAX),
            _ => Cell::Float(1.5),
        })
    };

    for (row, (_, columns)) in file.ipv4.iter_mut().enumerate() {
        columns.extend(cells(row));
    }
    for (row, (_, columns)) in file.ipv6.iter_mut().enumerate() {
        columns.extend(cells(row));
    }

    file
}

/// The official libraries take the width of a row from the header and the place of a column
/// from their tables. So a file whose rows have more columns than its package has, which a
/// newer file may have, gives the records of the file without them.
#[test]
fn test_columns_behind_the_ones_of_the_package_are_not_read() {
    let ips: Vec<&str> = BOUNDARIES
        .iter()
        .map(|(ip, _)| *ip)
        .chain([
            "8.8.8.8",
            "1.0.0.1",
            "2a00:1450::1",
            "::ffff:8.8.8.8",
            "2002:808:808::",
            "2001::f7f7:f7f7",
            "255.255.255.255",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        ])
        .collect();

    for (file, columns, lookup_type, found) in [
        (db11(DATE), 8, LookupType::Ip2Location, DB11_MOUNTAIN_VIEW),
        (px2(DATE), 3, LookupType::Ip2Proxy, PX2_VPN),
    ] {
        for file in [
            file.clone(),
            without_index(file.clone()),
            without_ipv6(file),
        ] {
            let original = file.build();
            let reader = load(&original);

            assert_eq!(usize::from(original[1]), columns);
            assert_eq!(record(&reader, "8.8.8.8").as_deref(), Some(found));

            // The last one is the widest row that a header can describe
            for extra in [1, 2, 5, 255 - columns] {
                let wider = with_appended_columns(file.clone(), extra).build();
                let wider_reader = load(&wider);

                assert_eq!(usize::from(wider[1]), columns + extra);
                assert!(wider.len() > original.len());

                for ip in &ips {
                    assert_eq!(
                        record(&wider_reader, ip),
                        record(&reader, ip),
                        "{ip}, {extra} more columns"
                    );
                }

                for lookup_type in [lookup_type, LookupType::Raw] {
                    assert_eq!(
                        results(&engine_of(&wider), lookup_type, &ips),
                        results(&engine_of(&original), lookup_type, &ips),
                        "{extra} more columns"
                    );
                }
            }
        }
    }
}

/// A 6to4 or a Teredo address is looked up as the IPv4 address that it holds. If that is a
/// special address, the result is `null`, as it is for the address itself and for its
/// IPv4-mapped form.
#[test]
fn test_ipv6_address_that_holds_a_special_ipv4_address_is_null() {
    // 10.0.0.1 is 0a00:0001, and f5ff:fffe with its bits inverted, as Teredo stores it.
    // 127.0.0.1 is 7f00:0001 and 80ff:fffe.
    let special = [
        "10.0.0.1",
        "::ffff:10.0.0.1",
        "2002:a00:1::",
        "2002:a00:1:1234:5678:9abc:def0:1",
        "2001::f5ff:fffe",
        "2001:0:4136:e378:8000:63bf:f5ff:fffe",
        "127.0.0.1",
        "::ffff:127.0.0.1",
        "2002:7f00:1::",
        "2001::80ff:fffe",
        // 192.168.1.1, 169.254.0.1, 100.64.0.1 and 224.0.0.1
        "2002:c0a8:101::",
        "2002:a9fe:1::",
        "2002:6440:1::",
        "2002:e000:1::",
        // 0.0.0.0 and 255.255.255.255
        "2002::",
        "2001:0:ffff:ffff:ffff:ffff:ffff:ffff",
        "2002:ffff:ffff::",
        "2001::",
    ];
    // 8.8.8.8 and 1.0.0.1
    let public = [
        ("8.8.8.8", "US"),
        ("::ffff:8.8.8.8", "US"),
        ("2002:808:808::", "US"),
        ("2001::f7f7:f7f7", "US"),
        ("1.0.0.1", "AU"),
        ("2002:100:1::", "AU"),
        ("2001::feff:fffe", "AU"),
    ];
    let ips: Vec<&str> = special
        .into_iter()
        .chain(public.iter().map(|(ip, _)| *ip))
        .collect();

    for (file, lookup_type, unknown) in [
        (db11(DATE), LookupType::Ip2Location, DB11_UNKNOWN),
        (px2(DATE), LookupType::Ip2Proxy, PX2_NONE),
    ] {
        for file in [file.clone(), without_index(without_ipv6(file))] {
            let file = file.build();
            let engine = engine_of(&file);

            for lookup_type in [lookup_type, LookupType::Raw] {
                let results: Value =
                    serde_json::from_str(&results(&engine, lookup_type, &ips)).unwrap();

                assert_eq!(results.as_object().unwrap().len(), ips.len());

                for ip in special {
                    assert!(results[ip].is_null(), "{ip}: {}", results[ip]);
                }

                for (ip, code) in public {
                    assert_eq!(results[ip]["country_code"], code, "{ip}");
                }
            }

            // Looked up without this rule, the file has a row for 10.0.0.1 and for 127.0.0.1
            let reader = load(&file);

            for ip in &special[..10] {
                assert_eq!(record(&reader, ip).as_deref(), Some(unknown), "{ip}");
            }
        }
    }
}

/// Rows that start at the same address: all of them but the last one have an empty range, so
/// the last one is found. The search of the official libraries steps over a row that ends
/// where it starts, too.
#[test]
fn test_rows_with_the_same_first_address() {
    let row = |name: &str| vec![country("XX", name)];
    let name_of = |engine: &Ip2LocationEngine, ip: &str| {
        record(engine, ip).map(|record| {
            let record: Value = serde_json::from_str(&record).unwrap();
            record["country_name"].as_str().unwrap().to_string()
        })
    };

    for indexed in [true, false] {
        let engine = load(
            &BinFile {
                ipv4: vec![
                    (0, row("a")),
                    (0x0100_0000, row("b")),
                    (0x0100_0000, row("c")),
                    (0x0100_0000, row("d")),
                    (0x0200_0000, row("e")),
                    (0x0200_0000, row("f")),
                ],
                ipv6: vec![
                    (0, row("a")),
                    (0, row("b")),
                    (0x2a00 << 112, row("c")),
                    (0x2a00 << 112, row("d")),
                    (0x2a01 << 112, row("e")),
                ],
                indexed,
                ..db1()
            }
            .build(),
        );

        for (ip, name) in [
            ("0.0.0.0", "a"),
            ("0.255.255.255", "a"),
            ("1.0.0.0", "d"),
            ("1.0.0.1", "d"),
            ("1.255.255.255", "d"),
            ("2.0.0.0", "f"),
            ("255.255.255.255", "f"),
            ("::", "b"),
            ("29ff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "b"),
            ("2a00::", "d"),
            ("2a00:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "d"),
            ("2a01::", "e"),
            ("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "e"),
        ] {
            assert_eq!(
                name_of(&engine, ip).as_deref(),
                Some(name),
                "{ip}, index: {indexed}"
            );
        }

        // Every row at one address: the first one of the family, and the last one, where the
        // row that ends the table starts as well and no row has a range
        for (first, name) in [(0, Some("c")), (u32::MAX, None)] {
            let engine = load(
                &BinFile {
                    ipv4: vec![(first, row("a")), (first, row("b")), (first, row("c"))],
                    ipv6: vec![],
                    indexed,
                    ..db1()
                }
                .build(),
            );

            for ip in ["0.0.0.0", "8.8.8.8", "255.255.255.254", "255.255.255.255"] {
                assert_eq!(
                    name_of(&engine, ip).as_deref(),
                    name,
                    "{ip}, rows at {first}, index: {indexed}"
                );
            }
        }
    }
}

/// A column of a package, with a value that tells in which column it was stored
fn cell_of(field: &str, position: usize) -> Cell {
    match field {
        "country_code" => country("ZZ", &format!("country in column {position}")),
        "latitude" => Cell::Float(position as f32 + 0.25),
        "longitude" => Cell::Float(-(position as f32) - 0.5),
        "elevation" => text(&(100 * position).to_string()),
        "proxy_type" => text("VPN"),
        _ => text(&format!("{field} in column {position}")),
    }
}

/// What is written for the column that `cell_of` gives, the country name included
fn written_of(field: &str, position: usize) -> Vec<(&str, Value)> {
    match field {
        "country_code" => vec![
            ("country_code", json!("ZZ")),
            (
                "country_name",
                json!(format!("country in column {position}")),
            ),
        ],
        "latitude" => vec![(field, json!(position as f64 + 0.25))],
        "longitude" => vec![(field, json!(-(position as f64) - 0.5))],
        "elevation" => vec![(field, json!((100 * position) as f64))],
        "proxy_type" => vec![(field, json!("VPN"))],
        _ => vec![(field, json!(format!("{field} in column {position}")))],
    }
}

/// Every package type of both products: each field comes from its column, a field that the
/// package does not have is not written, and the fields are written in one order
#[test]
fn test_columns_of_every_package_type() {
    for (product, columns_of, fields, lookup_type) in [
        (
            IP2LOCATION,
            &DB_COLUMNS[..],
            &DB_FIELDS[..],
            LookupType::Ip2Location,
        ),
        (
            IP2PROXY,
            &PX_COLUMNS[..],
            &PX_FIELDS[..],
            LookupType::Ip2Proxy,
        ),
    ] {
        for (index, columns) in columns_of.iter().enumerate() {
            let package_type = index as u8 + 1;
            // The first column of a row is its address, so these start at the second one
            let cells = |salt: usize| -> Vec<Cell> {
                columns
                    .iter()
                    .enumerate()
                    .map(|(column, field)| cell_of(field, column + 2 + salt))
                    .collect()
            };
            let mut expected: Vec<(&str, Value)> = columns
                .iter()
                .enumerate()
                .flat_map(|(column, field)| written_of(field, column + 2))
                .collect();

            if product == IP2PROXY {
                expected.push(("is_proxy", json!(1)));
            }

            expected.sort_by_key(|(field, _)| fields.iter().position(|name| name == field));

            let expected_text = format!(
                "{{{}}}",
                expected
                    .iter()
                    .map(|(field, value)| format!("{}:{value}", json!(field)))
                    .collect::<Vec<_>>()
                    .join(",")
            );

            for indexed in [false, true] {
                let file = BinFile {
                    product,
                    package_type,
                    date: DATE,
                    ipv4: vec![
                        (0, cells(100)),
                        (0x0100_0000, cells(0)),
                        (0x0200_0000, cells(200)),
                    ],
                    ipv6: vec![
                        (0, cells(300)),
                        (0x2a00 << 112, cells(0)),
                        (0x2a01 << 112, cells(400)),
                    ],
                    indexed,
                };
                let file = file.build();

                assert_eq!(usize::from(file[1]), columns.len() + 1);

                let engine = engine_of(&file);

                for ip in ["1.2.3.4", "2a00::1"] {
                    assert_eq!(
                        results(&engine, lookup_type, &[ip]),
                        format!("{{\"{ip}\":{expected_text}}}"),
                        "product {product}, type {package_type}"
                    );
                    assert_eq!(
                        results(&engine, LookupType::Raw, &[ip]),
                        results(&engine, lookup_type, &[ip]),
                        "product {product}, type {package_type}"
                    );
                }
            }
        }
    }
}

/// The tables above agree with each other: every package has its fields once, and all of them
/// are fields that can be written
#[test]
fn test_column_tables_of_the_test_are_complete() {
    for (columns_of, fields) in [
        (&DB_COLUMNS[..], &DB_FIELDS[..]),
        (&PX_COLUMNS[..], &PX_FIELDS[..]),
    ] {
        let mut seen: Vec<&str> = Vec::new();

        for columns in columns_of {
            for (index, field) in columns.iter().enumerate() {
                assert!(fields.contains(field), "{field}");
                assert!(!columns[..index].contains(field), "{field}");
                seen.push(field);
            }
        }

        seen.sort_unstable();
        seen.dedup();

        // The country name and `is_proxy` have no column
        let without_column = fields.len() - seen.len();
        assert_eq!(without_column, if fields.len() == 28 { 1 } else { 2 });
    }
}

#[test]
fn test_raw_gives_the_record_of_the_product() {
    let ips = ["8.8.8.8", "9.9.9.9", "10.0.0.1", "2a00:1450::1", "8.8.8.8"];

    for (file, lookup_type, record) in [
        (db11(DATE), LookupType::Ip2Location, DB11_MOUNTAIN_VIEW),
        (px2(DATE), LookupType::Ip2Proxy, PX2_VPN),
    ] {
        let engine = engine_of(&file.build());
        let raw = results(&engine, LookupType::Raw, &ips);

        assert_eq!(raw, results(&engine, lookup_type, &ips));
        assert!(
            raw.starts_with(&format!("{{\"8.8.8.8\":{record},")),
            "{raw}"
        );
    }
}

/// A BIN file has no data for a GeoIP2 lookup type, nor for the lookup type of the other product
#[test]
fn test_other_lookup_types_are_null() {
    let ips = ["8.8.8.8", "10.0.0.1", "2a00:1450::1", "8.8.8.8", "1.0.0.1"];
    let nulls = r#"{"8.8.8.8":null,"10.0.0.1":null,"2a00:1450::1":null,"1.0.0.1":null}"#;

    for (file, own, other) in [
        (db11(DATE), LookupType::Ip2Location, LookupType::Ip2Proxy),
        (px2(DATE), LookupType::Ip2Proxy, LookupType::Ip2Location),
    ] {
        let engine = engine_of(&file.build());

        for lookup_type in GEOIP2_TYPES.into_iter().chain([other]) {
            assert_eq!(
                results(&engine, lookup_type, &ips),
                nulls,
                "{lookup_type:?}"
            );
        }

        assert_ne!(results(&engine, own, &ips), nulls);
    }
}

/// The other way round: an MMDB file has no data for the lookup types of the BIN files
#[test]
fn test_bin_lookup_types_are_null_on_an_mmdb_file() {
    let path = common::test_data_dir()
        .join(format!("{}_1", common::CITY_VARIANT))
        .join(format!("{}.mmdb", common::CITY_VARIANT));
    let engine = Engine::open(&path).unwrap();
    let ips = ["214.78.120.1", "10.0.0.1", "214.78.120.1", "2001:218::1"];

    for lookup_type in [LookupType::Ip2Location, LookupType::Ip2Proxy] {
        assert_eq!(
            results(&engine, lookup_type, &ips),
            r#"{"214.78.120.1":null,"10.0.0.1":null,"2001:218::1":null}"#
        );
    }

    assert!(results(&engine, LookupType::City, &ips).contains("San Diego"));
}

/// The rules that every engine has from `write_map`
#[test]
fn test_special_and_duplicate_addresses_and_the_order_of_the_request() {
    let engine = engine_of(&db11(DATE).build());

    // The file has a row for each of them, a special address is never looked up
    assert_eq!(
        results(
            &engine,
            LookupType::Ip2Location,
            &[
                "9.9.9.9",
                "10.0.0.1",
                "8.8.8.8",
                "9.9.9.9",
                "::ffff:8.8.8.8",
                "0.0.0.0",
                "::FFFF:0808:0808",
                "2A00:1450:0000::1",
                "255.255.255.255",
                "::ffff:10.0.0.1",
                "fe80::1",
                "ff02::1",
                "8.8.8.8",
                "2a00:1450::1",
                "127.0.0.1",
                "::1",
                "100.64.0.1",
                "2001:db8::1",
            ],
        ),
        format!(
            r#"{{"9.9.9.9":{DB11_UNKNOWN},"10.0.0.1":null,"8.8.8.8":{DB11_MOUNTAIN_VIEW},"::ffff:8.8.8.8":{DB11_MOUNTAIN_VIEW},"0.0.0.0":null,"2a00:1450::1":{DB11_MOUNTAIN_VIEW},"255.255.255.255":null,"::ffff:10.0.0.1":null,"fe80::1":null,"ff02::1":null,"127.0.0.1":null,"::1":null,"100.64.0.1":null,"2001:db8::1":null}}"#
        )
    );

    // Looked up without these rules, they are in the file
    let reader = load(&db11(DATE).build());

    for ip in ["10.0.0.1", "127.0.0.1", "fe80::1"] {
        assert_eq!(record(&reader, ip).as_deref(), Some(DB11_UNKNOWN), "{ip}");
    }
}

/// A string has at most 255 bytes, so the longest record that a BIN file can hold is far below
/// the limit of `write_map` and is written
#[test]
fn test_longest_record_is_below_the_size_limit() {
    // A control character is written as six bytes
    let long = Cell::Text(vec![1; 255]);
    let cells: Vec<Cell> = DB_COLUMNS[25]
        .iter()
        .map(|field| match *field {
            "latitude" | "longitude" => Cell::Float(-1.234_567_9e-38),
            _ => long.clone(),
        })
        .collect();
    let file = BinFile {
        package_type: 26,
        ipv4: vec![(0, cells)],
        ipv6: vec![],
        ..db1()
    };

    let results = results(
        &engine_of(&file.build()),
        LookupType::Ip2Location,
        &["1.1.1.1"],
    );
    let record: Value = serde_json::from_str(&results).unwrap();
    let record = record["1.1.1.1"].as_object().unwrap();

    assert_eq!(record.len(), 28);
    assert_eq!(record["as_cidr"], "\u{1}".repeat(255));
    // 24 strings of 255 control characters. The country name starts within the code, and the
    // elevation is no number.
    assert!(results.len() > 24 * 255 * 6, "{}", results.len());
    assert!(results.len() < 40_000, "{}", results.len());
    const { assert!(MAX_RECORD_BYTES > 40_000) };
}

#[test]
fn test_strings_are_escaped() {
    let region = "a \"quoted\" \\ back\u{8}\u{c}\n\r\t line \u{0}\u{1f} \u{7f} </script> \u{2028}";
    let city = "Malm\u{f6} \u{6771}\u{4eac} \u{1f30d} unicode! \u{262f}";
    let cells = db11_row(["C\"", "\\\n", region, city], (0.0, 0.0), "", "\"");

    let record = record_of(IP2LOCATION, 11, cells).unwrap();

    assert!(
        record.starts_with(
            r#"{"country_code":"C\"","country_name":"\\\n","region_name":"a \"quoted\" \\ back\b\f\n\r\t line \u0000\u001f "#
        ),
        "{record}"
    );
    assert!(
        record.ends_with(r#","zip_code":"","time_zone":"\""}"#),
        "{record}"
    );

    let parsed: Value = serde_json::from_str(&record).unwrap();

    assert_eq!(parsed["country_code"], "C\"");
    assert_eq!(parsed["country_name"], "\\\n");
    assert_eq!(parsed["region_name"], region);
    assert_eq!(parsed["city_name"], city);
    // As `serde_json` writes a string
    assert!(record.contains(&serde_json::to_string(region).unwrap()));
    assert!(record.contains(&serde_json::to_string(city).unwrap()));
}

/// A byte that is not UTF-8 is replaced, the record is written
#[test]
fn test_invalid_utf8_is_replaced() {
    let mut cells = db11_unknown();
    // Latin-1, a lone continuation byte, a sequence that is cut off, and an overlong one
    cells[1] = Cell::Text(b"Malm\xf6".to_vec());
    cells[2] = Cell::Text(b"\x80a\xe6\x9d\xc0\xaf".to_vec());
    cells[5] = Cell::Text(vec![0xff; 255]);
    cells[0] = Cell::Country(b"\xff\xfe".to_vec(), b"C\xf4te d'Ivoire".to_vec());

    let record = record_of(IP2LOCATION, 11, cells).unwrap();
    let parsed: Value = serde_json::from_str(&record).unwrap();

    assert_eq!(parsed["country_code"], "\u{fffd}\u{fffd}");
    assert_eq!(parsed["country_name"], "C\u{fffd}te d'Ivoire");
    assert_eq!(parsed["region_name"], "Malm\u{fffd}");
    assert_eq!(parsed["city_name"], "\u{fffd}a\u{fffd}\u{fffd}\u{fffd}");
    assert_eq!(parsed["zip_code"], "\u{fffd}".repeat(255));
    assert_eq!(parsed["time_zone"], "-");
}

/// Latitude and longitude are numbers in the row, written as short as they read back
#[test]
fn test_floats() {
    for (float, written) in [
        (0.0, "0.0"),
        (-0.0, "-0.0"),
        (37.40599, "37.40599"),
        (-122.078514, "-122.078514"),
        (1.0, "1.0"),
        (0.1, "0.1"),
        (-90.0, "-90.0"),
        (f32::MAX, "3.4028235e+38"),
        (f32::MIN_POSITIVE, "1.1754944e-38"),
        (f32::NAN, "null"),
        (f32::INFINITY, "null"),
        (f32::NEG_INFINITY, "null"),
    ] {
        let cells = db11_row(["-", "-", "-", "-"], (float, float), "-", "-");
        let record = record_of(IP2LOCATION, 11, cells).unwrap();

        assert!(
            record.contains(&format!(r#""latitude":{written},"longitude":{written},"#)),
            "{record}"
        );
        serde_json::from_str::<Value>(&record).unwrap();
    }
}

/// The elevation is stored as text and written as the number that the official library makes
/// of it. Text that is no number is `null`.
#[test]
fn test_elevation_is_a_number() {
    // DB21: country, region, city, latitude, longitude, ZIP code, time zone, IDD code, area
    // code and elevation
    assert_eq!(DB_COLUMNS[20].last(), Some(&"elevation"));

    for (stored, written) in [
        (&b"276"[..], "276.0"),
        (b"0", "0.0"),
        (b"-12", "-12.0"),
        (b"8848.86", "8848.86"),
        (b"+5", "5.0"),
        (b"1e3", "1000.0"),
        (b"-", "null"),
        (b"", "null"),
        (b" 276", "null"),
        (b"276m", "null"),
        (b"N/A", "null"),
        (b"NaN", "null"),
        (b"inf", "null"),
        (b"1e99", "null"),
        (b"\xff", "null"),
    ] {
        let mut cells: Vec<Cell> = DB_COLUMNS[20]
            .iter()
            .map(|field| cell_of(field, 2))
            .collect();
        *cells.last_mut().unwrap() = Cell::Text(stored.to_vec());

        let record = record_of(IP2LOCATION, 21, cells).unwrap();

        assert!(
            record.ends_with(&format!(r#","elevation":{written}}}"#)),
            "{stored:?}: {record}"
        );
        serde_json::from_str::<Value>(&record).unwrap();
    }
}

/// `is_proxy` as the official library derives it: 0 without a country or without a proxy type,
/// 2 for a data center, a search engine robot or an AI crawler, else 1
#[test]
fn test_is_proxy() {
    for (proxy_type, code, is_proxy) in [
        ("-", "-", 0),
        ("VPN", "US", 1),
        ("TOR", "US", 1),
        ("PUB", "US", 1),
        ("WEB", "US", 1),
        ("RES", "US", 1),
        ("CPN", "US", 1),
        ("EPN", "US", 1),
        ("DCH", "US", 2),
        ("SES", "US", 2),
        ("AIC", "US", 2),
        ("-", "US", 0),
        ("VPN", "-", 0),
        ("DCH", "-", 0),
        ("dch", "US", 1),
        ("", "US", 1),
        ("VPN", "", 1),
    ] {
        let record = record_of(IP2PROXY, 2, vec![text(proxy_type), country(code, "name")]).unwrap();

        assert_eq!(
            record,
            format!(
                r#"{{"country_code":"{code}","country_name":"name","proxy_type":"{proxy_type}","is_proxy":{is_proxy}}}"#
            )
        );
    }

    // PX1 has no proxy type
    for (code, is_proxy) in [("-", 0), ("US", 1)] {
        assert_eq!(
            record_of(IP2PROXY, 1, vec![country(code, "name")]).unwrap(),
            format!(r#"{{"country_code":"{code}","country_name":"name","is_proxy":{is_proxy}}}"#)
        );
    }

    // Not a field of the other product
    let record = record_of(IP2LOCATION, 1, vec![country("US", "name")]).unwrap();

    assert_eq!(record, r#"{"country_code":"US","country_name":"name"}"#);
}

/// A file that is cut off anywhere fails to load: its header says how long it is
#[test]
fn test_truncated_file_fails_to_load() {
    for file in [db1(), without_ipv6(db1())] {
        let file = file.build();

        assert_eq!(u32_at(&file, 31) as usize, file.len());

        for len in 0..file.len() {
            let err = load_error(&file[..len]);

            assert!(
                err.starts_with("Invalid IP2Location BIN file: "),
                "{len}: {err}"
            );
        }

        load(&file);
    }

    // An indexed file is too long to cut it at every byte
    let file = db11(DATE).build();
    let ipv4_index = u32_at(&file, 21) as usize - 1;
    let ipv6_index = u32_at(&file, 25) as usize - 1;
    let ipv4_rows = u32_at(&file, 9) as usize - 1;
    let ipv6_rows = u32_at(&file, 17) as usize - 1;
    let strings = ipv6_rows + 7 * (16 + 7 * 4);

    assert_eq!((ipv4_index, ipv6_index), (64, 64 + 8 * 65_536));
    assert_eq!(ipv4_rows, ipv6_index + 8 * 65_536);
    assert_eq!(ipv6_rows, ipv4_rows + 7 * 8 * 4);

    for boundary in [
        ipv4_index,
        ipv6_index,
        ipv4_rows,
        ipv6_rows,
        strings,
        file.len(),
    ] {
        for len in [boundary - 1, boundary, boundary + 1] {
            if len < file.len() {
                let err = load_error(&file[..len]);

                assert!(
                    err.starts_with("Invalid IP2Location BIN file: "),
                    "{len}: {err}"
                );
            }
        }
    }

    assert_eq!(
        load_error(&file[..file.len() - 1]),
        format!(
            "Invalid IP2Location BIN file: it has {} bytes of the {} that its header declares",
            file.len() - 1,
            file.len()
        )
    );
    assert_eq!(
        load_error(&file[..63]),
        "Invalid IP2Location BIN file: it is shorter than its header"
    );
    assert_eq!(
        load_error(&[]),
        "Invalid IP2Location BIN file: it is shorter than its header"
    );

    // Bytes behind the declared end do no harm
    let mut longer = file.clone();
    longer.extend_from_slice(b"trailing bytes");

    assert_eq!(
        record(&load(&longer), "8.8.8.8").as_deref(),
        Some(DB11_MOUNTAIN_VIEW)
    );
}

/// The same without the length in the header, where only the structure tells: the header, the
/// indexes and the rows have to be in the file. A file that ends within its strings loads, and
/// the records whose strings are missing are `null`.
#[test]
fn test_truncated_file_without_a_declared_length() {
    for file in [db1(), without_ipv6(db1()), db11(DATE)] {
        let has_ipv6 = !file.ipv6.is_empty();
        let mut file = file.build();
        set_u32(&mut file, 31, 0);

        let columns = usize::from(file[1]);
        let ipv4_end = u32_at(&file, 9) as usize - 1 + u32_at(&file, 5) as usize * 4 * columns;
        let rows_end = if has_ipv6 {
            u32_at(&file, 17) as usize - 1 + u32_at(&file, 13) as usize * (12 + 4 * columns)
        } else {
            ipv4_end
        };
        let mut boundaries = vec![1, 63, 64, 65, ipv4_end - 1, ipv4_end, rows_end - 1];

        for place in [21, 25, 9] {
            let part = u32_at(&file, place) as usize;

            if part > 64 {
                boundaries.extend([part - 2, part - 1, part]);
            }
        }

        for len in boundaries {
            if len < rows_end {
                let err = load_error(&file[..len]);

                assert!(
                    err.starts_with("Invalid IP2Location BIN file: "),
                    "{len}: {err}"
                );
            }
        }

        // From the end of the rows on it loads
        let ips: Vec<&str> = BOUNDARIES.iter().map(|(ip, _)| *ip).collect();
        let whole = load(&file);

        for len in (rows_end..=file.len()).rev().step_by(3).chain([rows_end]) {
            let cut = load(&file[..len]);

            for ip in &ips {
                let record = record(&cut, ip);

                assert!(
                    record.is_none() || record == self::record(&whole, ip),
                    "{len}, {ip}"
                );
            }
        }

        let cut = load(&file[..rows_end]);

        assert!(ips.iter().all(|ip| record(&cut, ip).is_none()));
    }
}

/// A header that does not describe the file fails to load, with a message that says why
#[test]
fn test_invalid_header_fails_to_load() {
    let valid = db11(DATE).build();
    let len = valid.len();
    let ipv4_rows = u32_at(&valid, 5);
    let ipv6_rows = u32_at(&valid, 13);
    let ipv4_start = u32_at(&valid, 9);
    let ipv6_start = u32_at(&valid, 17);

    let with_byte = |offset: usize, value: u8| {
        let mut file = valid.clone();
        file[offset] = value;
        load_error(&file)
    };
    let with_u32 = |offset: usize, value: u32| {
        let mut file = valid.clone();
        set_u32(&mut file, offset, value);
        load_error(&file)
    };
    let reason = |reason: &str| format!("Invalid IP2Location BIN file: {reason}");

    // The product code. Files from before 2021 have a zero there.
    assert_eq!(
        with_byte(29, 0),
        reason(
            "it has no product code: files that were built before 2021 have none and are not \
             supported"
        )
    );

    for code in [3, 4, 80, 255] {
        assert_eq!(
            with_byte(29, code),
            reason(&format!("unknown product code {code}"))
        );
    }

    // The package type: DB1 to DB26, and PX1 to PX12
    for package_type in [0, 27, 28, 80, 255] {
        assert_eq!(
            with_byte(0, package_type),
            reason(&format!(
                "unsupported package type {package_type} of the product IP2Location, only the \
                 types 1 to 26 (DB1 to DB26) are known"
            ))
        );
    }

    for package_type in [0, 13, 26, 255] {
        let mut file = px2(DATE).build();
        file[0] = package_type;

        assert_eq!(
            load_error(&file),
            reason(&format!(
                "unsupported package type {package_type} of the product IP2Proxy, only the \
                 types 1 to 12 (PX1 to PX12) are known"
            ))
        );
    }

    // The columns of a row: DB11 has eight, with the address. A row with fewer cannot hold them.
    for columns in [0, 1, 2, 7] {
        assert_eq!(
            with_byte(1, columns),
            reason(&format!("a row has {columns} columns, DB11 has 8"))
        );
    }

    for columns in [0, 1, 2] {
        let mut file = px2(DATE).build();
        file[1] = columns;

        assert_eq!(
            load_error(&file),
            reason(&format!("a row has {columns} columns, PX2 has 3"))
        );
    }

    // A file of another package or of the other product under this type
    assert_eq!(with_byte(0, 12), reason("a row has 8 columns, DB12 has 10"));
    assert_eq!(with_byte(29, 2), reason("a row has 8 columns, PX11 has 13"));

    // The build date
    for (offset, value, date) in [
        (3, 0, "2024-00-15"),
        (3, 13, "2024-13-15"),
        (3, 255, "2024-255-15"),
        (4, 0, "2024-03-00"),
        (4, 32, "2024-03-32"),
        (4, 255, "2024-03-255"),
    ] {
        assert_eq!(
            with_byte(offset, value),
            reason(&format!("its build date {date} is no date"))
        );
    }

    let mut file = valid.clone();
    file[2..5].copy_from_slice(&[23, 2, 29]);
    assert_eq!(
        load_error(&file),
        reason("its build date 2023-02-29 is no date")
    );

    // The year is counted from 2000, and 2100 is no leap year
    for (year, date) in [(0, "2000-02-30"), (100, "2100-02-29"), (255, "2255-02-29")] {
        file[2..5].copy_from_slice(&[year, 2, date[8..].parse().unwrap()]);
        assert_eq!(
            load_error(&file),
            reason(&format!("its build date {date} is no date"))
        );
    }

    // Any year is a year: 2255-03-15
    file[2..5].copy_from_slice(&[255, 3, 15]);
    assert_eq!(load(&file).build_epoch(), YEAR_2255_EPOCH);

    // The rows: one row has no range, and all of them are in the file behind the header
    for rows in [0, 1] {
        assert_eq!(
            with_u32(5, rows),
            reason(&format!("it has {rows} IPv4 rows"))
        );
    }
    assert_eq!(with_u32(13, 1), reason("it has 1 IPv6 rows"));

    let outside = |family: &str, part: &str, part_len: u64, place: u32| {
        reason(&format!(
            "its {family} {part} of {part_len} bytes at byte {place} is not within the {len} \
             bytes of the file"
        ))
    };

    for rows in [100, 1 << 16, u32::MAX / 32 + 1, u32::MAX] {
        assert_eq!(
            with_u32(5, rows),
            outside("IPv4", "rows", u64::from(rows) * 32, ipv4_start)
        );
    }

    for rows in [100, u32::MAX / 44 + 1, u32::MAX] {
        assert_eq!(
            with_u32(13, rows),
            outside("IPv6", "rows", u64::from(rows) * 44, ipv6_start)
        );
    }

    // More columns than the package has make the rows wider, and these do not fit
    for columns in [100_u8, 255] {
        assert_eq!(
            with_byte(1, columns),
            outside(
                "IPv4",
                "rows",
                u64::from(ipv4_rows) * 4 * u64::from(columns),
                ipv4_start
            )
        );
    }

    // One column more: the rows still end within the file, so the file loads. With as many
    // IPv6 rows as the header can count, the wider rows are what does not fit.
    let mut wider = valid.clone();
    wider[1] = 9;
    assert_eq!(load(&wider).build_epoch(), BUILD_EPOCH);
    set_u32(&mut wider, 13, u32::MAX);
    assert_eq!(
        load_error(&wider),
        outside("IPv6", "rows", u64::from(u32::MAX) * 48, ipv6_start)
    );

    let ipv4_len = u64::from(ipv4_rows) * 32;
    let ipv6_len = u64::from(ipv6_rows) * 44;
    let index_len = 8 * 65_536;
    // The first place at which a part of `part_len` bytes ends behind the file
    let too_late = |part_len: u64| (len as u64 - part_len + 2) as u32;
    let behind = [len as u32, len as u32 + 1, u32::MAX - 1, u32::MAX];

    // A place counts from 1, and the header takes the first 64 bytes
    for place in [0, 1, 2, 64].into_iter().chain(behind) {
        assert_eq!(with_u32(9, place), outside("IPv4", "rows", ipv4_len, place));
        assert_eq!(
            with_u32(17, place),
            outside("IPv6", "rows", ipv6_len, place)
        );
    }
    assert_eq!(
        with_u32(9, too_late(ipv4_len)),
        outside("IPv4", "rows", ipv4_len, too_late(ipv4_len))
    );
    assert_eq!(
        with_u32(17, too_late(ipv6_len)),
        outside("IPv6", "rows", ipv6_len, too_late(ipv6_len))
    );

    // The place of an index, where zero is a file without one
    for place in [1, 2, 64, too_late(index_len)].into_iter().chain(behind) {
        assert_eq!(
            with_u32(21, place),
            outside("IPv4", "index", index_len, place)
        );
        assert_eq!(
            with_u32(25, place),
            outside("IPv6", "index", index_len, place)
        );
    }

    // The first and the last place at which a part is within the file
    for (offset, part_len) in [
        (9, ipv4_len),
        (17, ipv6_len),
        (21, index_len),
        (25, index_len),
    ] {
        for place in [65, too_late(part_len) - 1] {
            let mut file = valid.clone();
            set_u32(&mut file, offset, place);

            assert_eq!(load(&file).build_epoch(), BUILD_EPOCH);
        }
    }

    // The declared length
    for declared in [len as u32 + 1, u32::MAX] {
        assert_eq!(
            with_u32(31, declared),
            reason(&format!(
                "it has {len} bytes of the {declared} that its header declares"
            ))
        );
    }

    // Not a BIN file at all
    for file in [
        &b"PK\x03\x04"[..],
        &[0; 64],
        &[0xff; 64],
        &[0; 4096],
        &[0xff; 4096],
    ] {
        assert!(load_error(file).starts_with("Invalid IP2Location BIN file: "));
    }
    assert!(load_error(&common::city_mmdb()).starts_with("Invalid IP2Location BIN file: "));
    assert!(
        load_error(&common::zip_archive(&[("x.BIN", &valid)]))
            .starts_with("Invalid IP2Location BIN file: ")
    );
}

/// In a file without IPv6 rows the other IPv6 fields of the header mean nothing
#[test]
fn test_ipv6_fields_of_a_file_without_ipv6_rows_are_not_read() {
    let valid = without_ipv6(db11(DATE)).build();

    for (start, index) in [(0, 0), (1, 1), (u32::MAX, u32::MAX), (5, 70_000)] {
        let mut file = valid.clone();
        set_u32(&mut file, 17, start);
        set_u32(&mut file, 25, index);

        let engine = load(&file);

        assert_eq!(
            record(&engine, "8.8.8.8").as_deref(),
            Some(DB11_MOUNTAIN_VIEW)
        );
        assert_eq!(record(&engine, "2a00:1450::1"), None);
    }
}

/// A pointer to a string that is not in the file: the record is `null`, the other records of
/// the request are written
#[test]
fn test_string_pointer_outside_the_file_is_null() {
    let file_with = |cell: usize, pointer: Cell| {
        let mut broken = db11_row(
            ["FR", "France", "Brittany", "Brest"],
            (48.5, -4.5),
            "29200",
            "+01:00",
        );
        broken[cell] = pointer;

        BinFile {
            package_type: 11,
            ipv4: vec![
                (0, db11_unknown()),
                (0x0200_0000, broken),
                (0x0300_0000, db11_unknown()),
            ],
            ipv6: vec![],
            ..db1()
        }
        .build()
    };
    // Without the string of the cell, so the files of a cell have one length
    let len_of = |cell: usize| file_with(cell, Cell::Raw(0)).len() as u32;

    // The country, the region, the city, the ZIP code and the time zone
    for cell in [0, 1, 2, 5, 6] {
        let len = len_of(cell);

        for pointer in [
            len,
            len + 1,
            len + 1000,
            u32::MAX - 3,
            u32::MAX - 2,
            u32::MAX,
        ] {
            let engine = engine_of(&file_with(cell, Cell::Raw(pointer)));

            assert_eq!(
                results(
                    &engine,
                    LookupType::Ip2Location,
                    &["1.1.1.1", "2.2.2.2", "3.3.3.3"]
                ),
                format!(r#"{{"1.1.1.1":{DB11_UNKNOWN},"2.2.2.2":null,"3.3.3.3":{DB11_UNKNOWN}}}"#),
                "cell {cell}, pointer {pointer}"
            );
            assert_eq!(
                results(&engine, LookupType::Raw, &["2.2.2.2"]),
                r#"{"2.2.2.2":null}"#
            );
        }
    }

    // The last string of the file is the time zone of the last row, a `-`. Read as a length it
    // asks for 45 bytes, which are not in the file.
    let len = len_of(1);
    let mut file = file_with(1, Cell::Raw(len - 1));

    assert_eq!(file[file.len() - 2..], *b"\x01-");
    assert_eq!(record(&load(&file), "2.2.2.2"), None);

    file.extend_from_slice(&[b'x'; 44]);
    assert_eq!(record(&load(&file), "2.2.2.2"), None);

    // With the last of them the record is written
    file.push(b'x');
    let written = record(&load(&file), "2.2.2.2").unwrap();

    assert!(
        written.contains(&format!(r#""region_name":"{}""#, "x".repeat(45))),
        "{written}"
    );

    // The country name is three bytes behind the code: the code is in the file, the name is not
    let file = file_with(0, Cell::Raw(len_of(0) - 2));

    assert_eq!(record(&load(&file), "2.2.2.2"), None);

    // A pointer into the header or the rows reads what is there, as a string
    for pointer in [0, 1, 29, 63, 64, 70] {
        let engine = load(&file_with(2, Cell::Raw(pointer)));

        if let Some(record) = record(&engine, "2.2.2.2") {
            serde_json::from_str::<Value>(&record).unwrap();
        }
    }
}

/// An index entry that does not describe the rows: no record or a wrong one, and no panic
#[test]
fn test_index_entries_that_point_anywhere() {
    let valid = db11(DATE).build();
    let ipv4_index = u32_at(&valid, 21) as usize - 1;
    let ipv6_index = u32_at(&valid, 25) as usize - 1;
    // The entries of 8.8.0.0/16 and of 2a00::/16
    let ipv4_entry = ipv4_index + 8 * 0x0808;
    let ipv6_entry = ipv6_index + 8 * 0x2a00;

    assert_eq!(
        (u32_at(&valid, ipv4_entry), u32_at(&valid, ipv4_entry + 4)),
        (2, 4)
    );
    assert_eq!(
        (u32_at(&valid, ipv6_entry), u32_at(&valid, ipv6_entry + 4)),
        (2, 4)
    );

    for (low, high, is_found) in [
        (2, 4, true),
        // More rows than needed
        (0, 5, true),
        (0, 6, true),
        (0, 7, true),
        (0, u32::MAX, true),
        (3, 3, true),
        (3, u32::MAX, true),
        // Not the row of the address
        (0, 2, false),
        (4, 5, false),
        (4, 2, false),
        (5, 5, false),
        (6, 6, false),
        (6, 7, false),
        (7, 7, false),
        (u32::MAX, 0, false),
        (u32::MAX, u32::MAX, false),
        (u32::MAX - 1, u32::MAX, false),
        (1 << 31, 1 << 31, false),
    ] {
        let mut file = valid.clone();

        for entry in [ipv4_entry, ipv6_entry] {
            set_u32(&mut file, entry, low);
            set_u32(&mut file, entry + 4, high);
        }

        let engine = engine_of(&file);
        let found = if is_found { DB11_MOUNTAIN_VIEW } else { "null" };

        assert_eq!(
            results(
                &engine,
                LookupType::Ip2Location,
                &["8.8.8.8", "2a00:1450::1", "1.0.0.1"]
            ),
            format!(
                r#"{{"8.8.8.8":{found},"2a00:1450::1":{found},"1.0.0.1":{}}}"#,
                r#"{"country_code":"AU","country_name":"Australia","region_name":"Queensland","city_name":"Brisbane","latitude":-27.5,"longitude":153.0,"zip_code":"4000","time_zone":"+10:00"}"#
            ),
            "{low}, {high}"
        );
    }
}

/// Rows that are not sorted cannot be searched. Whatever is found then, nothing panics.
#[test]
fn test_rows_that_are_not_sorted() {
    for indexed in [true, false] {
        let valid = BinFile {
            indexed,
            ..db11(DATE)
        }
        .build();
        let ipv4_rows = u32_at(&valid, 9) as usize - 1;
        let ipv6_rows = u32_at(&valid, 17) as usize - 1;

        for row in 0..7 {
            for address in [0, 1, 0x0808_0808, u32::MAX - 1, u32::MAX] {
                let mut file = valid.clone();
                set_u32(&mut file, ipv4_rows + 32 * row, address);
                file[ipv6_rows + 44 * row..][..16]
                    .copy_from_slice(&(u128::from(address) << 96).to_le_bytes());

                let engine = load(&file);

                for (ip, _) in BOUNDARIES {
                    if let Some(record) = record(&engine, ip) {
                        serde_json::from_str::<Value>(&record).unwrap();
                    }
                }
            }
        }
    }
}

/// Damaged files: whatever bytes are changed, the file loads or fails with an error, and
/// lookups in a file that loads write valid JSON
#[test]
fn test_damaged_files_never_panic() {
    let ips: Vec<IpAddr> = BOUNDARIES
        .iter()
        .map(|(ip, _)| *ip)
        .chain([
            "::ffff:8.8.8.8",
            "2002:808:808::",
            "2001::f7f7:f7f7",
            "255.255.255.255",
        ])
        .chain(["ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"])
        .map(|ip| ip.parse().unwrap())
        .collect();
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut random = move |below: usize| {
        // xorshift64
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let (mut loaded, mut refused, mut found) = (0, 0, 0);

    for (file, rounds) in [
        (without_index(db11(DATE)), 6000),
        (without_index(without_ipv6(db11(DATE))), 2000),
        (without_index(px2(DATE)), 2000),
        (db1(), 2000),
        (db11(DATE), 300),
        // Rows that are wider than their package
        (without_index(with_appended_columns(db11(DATE), 3)), 2000),
        (without_index(with_appended_columns(px2(DATE), 1)), 1000),
    ] {
        let valid = file.build();
        // Without the indexes, of which nearly every byte belongs to an entry that is not read
        let data_start = u32_at(&valid, 9) as usize - 1;

        for round in 0..rounds {
            let mut file = valid.clone();

            // Mostly in the header, where a byte decides the most
            for _ in 0..=random(3) {
                let offset = match round % 4 {
                    0 | 1 => random(35),
                    2 => data_start + random(valid.len() - data_start),
                    _ => random(valid.len()),
                };

                file[offset] = match random(4) {
                    0 => 0,
                    1 => 0xff,
                    2 => file[offset] ^ (1_u8 << random(8)),
                    _ => random(256) as u8,
                };
            }

            // Sometimes cut off as well
            if round % 16 == 15 {
                file.truncate(random(valid.len() + 1));
            }

            let engine = match Ip2LocationEngine::load(file) {
                Ok(engine) => Engine::Ip2Location(engine),
                Err(error) => {
                    assert!(
                        error
                            .to_string()
                            .starts_with("Invalid IP2Location BIN file: "),
                        "{error}"
                    );
                    refused += 1;
                    continue;
                }
            };
            loaded += 1;

            assert!(engine.build_epoch() >= 946_684_800);

            for lookup_type in [
                LookupType::Raw,
                LookupType::Ip2Location,
                LookupType::Ip2Proxy,
            ] {
                let mut out = Vec::new();
                engine.write_results(lookup_type, &ips, &mut out);
                let results: Value = serde_json::from_slice(&out).unwrap();

                found += results
                    .as_object()
                    .unwrap()
                    .values()
                    .filter(|record| !record.is_null())
                    .count();
            }

            // The special addresses too
            if let Engine::Ip2Location(reader) = &engine {
                for ip in &ips {
                    let mut out = Vec::new();

                    if reader.write_record(*ip, &mut out) {
                        serde_json::from_slice::<Value>(&out).unwrap();
                    }
                }
            }
        }
    }

    // Both happen, so both are tested
    assert!(loaded > 1000, "{loaded}");
    assert!(refused > 1000, "{refused}");
    assert!(found > 1000, "{found}");
}
