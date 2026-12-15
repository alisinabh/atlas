mod common;

use atlas_rs::BoxError;
use atlas_rs::engine::{Engine, LookupType, MAX_RECORD_BYTES};
use atlas_rs::network_utils::SpecialIPCheck;
use common::mmdb_value::{
    array, boolean, bytes, double, float, int32, map, pointer, string, uint16, uint32, uint64,
    uint128,
};
use common::{CITY_VARIANT, mmdb_of_two_records, test_data_dir};
use serde_json::{Value, json};
use std::net::IpAddr;
use std::path::PathBuf;

const DECODER_VARIANT: &str = "MaxMind-DB-test-decoder";

/// The record of every address that is in the decoder database and not a special one
const DECODER_RECORD: &str = r#"{"array":[1,2,3],"boolean":true,"bytes":[0,0,0,42],"double":42.123456,"float":1.1,"int32":-268435456,"map":{"mapX":{"arrayX":[7,8,9],"utf8_stringX":"hello"}},"uint128":1329227995784915872903807060280344576,"uint16":100,"uint32":268435456,"uint64":1152921504606846976,"utf8_string":"unicode! ☯ - ♫"}"#;

/// In the lower and in the upper half of the addresses, for `mmdb_of_two_records`
const LOW_IP: &str = "1.0.0.1";
const HIGH_IP: &str = "200.0.0.1";

const LOOKUP_TYPES: [(&str, LookupType); 11] = [
    ("anonymous_ip", LookupType::AnonymousIp),
    ("asn", LookupType::Asn),
    ("city", LookupType::City),
    ("connection_type", LookupType::ConnectionType),
    ("country", LookupType::Country),
    ("density_income", LookupType::DensityIncome),
    ("enterprise", LookupType::Enterprise),
    ("ip2location", LookupType::Ip2Location),
    ("ip2proxy", LookupType::Ip2Proxy),
    ("isp", LookupType::Isp),
    ("raw", LookupType::Raw),
];

fn test_db_path(variant: &str) -> PathBuf {
    test_data_dir()
        .join(format!("{variant}_1"))
        .join(format!("{variant}.mmdb"))
}

fn city_engine() -> Engine {
    Engine::open(&test_db_path(CITY_VARIANT)).unwrap()
}

fn engine_of(mmdb: &[u8]) -> Engine {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("test.mmdb");
    std::fs::write(&path, mmdb).unwrap();

    Engine::open(&path).unwrap()
}

/// The `raw` result of an address whose record is the MMDB data `record`
fn raw_result(record: &[u8]) -> String {
    result_of(LookupType::Raw, record)
}

/// The result of an address whose record is the MMDB data `record`
fn result_of(lookup_type: LookupType, record: &[u8]) -> String {
    let results = results(
        &engine_of(&mmdb_of_two_records(record, &[])),
        lookup_type,
        &[LOW_IP],
    );

    results
        .strip_prefix(&format!("{{\"{LOW_IP}\":"))
        .and_then(|results| results.strip_suffix('}'))
        .unwrap()
        .to_string()
}

/// The `results` object as it is written, for addresses as they are requested
fn results(engine: &Engine, lookup_type: LookupType, ips: &[&str]) -> String {
    let ips: Vec<IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
    let mut out = Vec::new();
    engine.write_results(lookup_type, &ips, &mut out);

    String::from_utf8(out).unwrap()
}

#[test]
fn test_lookup_type_from_str() {
    for (name, lookup_type) in LOOKUP_TYPES {
        assert_eq!(name.parse(), Ok(lookup_type), "{name}");
    }

    for name in [
        "",
        "City",
        "city ",
        "cities",
        "Raw",
        "raw ",
        "IP2Location",
        "ip2location ",
        "ip2",
        "ip2proxies",
        "bin",
    ] {
        assert!(name.parse::<LookupType>().is_err(), "{name:?}");
    }

    let error: BoxError = "cities".parse::<LookupType>().unwrap_err().into();

    assert_eq!(error.to_string(), "invalid lookup_type");
}

/// Metrics keep a slot per lookup type at `lookup_type as usize`, labelled with `as_str`
#[test]
fn test_lookup_type_all_and_as_str() {
    assert_eq!(LookupType::ALL.len(), LOOKUP_TYPES.len());

    for (index, (name, lookup_type)) in LOOKUP_TYPES.into_iter().enumerate() {
        assert_eq!(LookupType::ALL[index], lookup_type, "{name}");
        assert_eq!(lookup_type as usize, index, "{name}");
        assert_eq!(lookup_type.as_str(), name);
    }
}

#[test]
fn test_open_fails_without_a_usable_file() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("broken.mmdb");

    assert!(Engine::open(&path).is_err());

    std::fs::write(&path, b"garbage").unwrap();

    assert!(Engine::open(&path).is_err());
}

/// The extension decides which engine reads a file, so a valid database under another name is
/// refused too
#[test]
fn test_open_rejects_an_unknown_extension() {
    let dir = tempfile::TempDir::new().unwrap();

    for name in [
        "city.csv",
        "city.mmdb.gz",
        "city",
        ".mmdb",
        ".bin",
        "city.bin.zip",
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, common::city_mmdb()).unwrap();

        let err = Engine::open(&path).unwrap_err().to_string();

        assert!(err.contains("Unsupported database file"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");
        assert!(
            err.ends_with("its extension is neither .mmdb nor .bin"),
            "{err}"
        );
    }

    // Not even read
    let missing = dir.path().join("missing.csv");
    let err = Engine::open(&missing).unwrap_err().to_string();
    assert!(err.contains("Unsupported database file"), "{err}");

    // A BIN file has an engine of its own, which does not read an MMDB file
    let path = dir.path().join("city.bin");
    std::fs::write(&path, common::city_mmdb()).unwrap();
    let err = Engine::open(&path).unwrap_err().to_string();

    assert!(err.starts_with("Invalid IP2Location BIN file: "), "{err}");
}

#[test]
fn test_open_ignores_the_case_of_the_extension() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("city.MMDB");
    std::fs::write(&path, common::city_mmdb()).unwrap();

    assert!(Engine::open(&path).unwrap().build_epoch() > 0);
}

#[test]
fn test_build_epoch() {
    assert!(city_engine().build_epoch() > 0);
}

#[test]
fn test_no_addresses() {
    assert_eq!(results(&city_engine(), LookupType::City, &[]), "{}");
}

#[test]
fn test_record_is_written_as_json() {
    let results = results(&city_engine(), LookupType::City, &["214.78.120.1"]);

    assert!(results.starts_with("{\"214.78.120.1\":{"), "{results}");

    let results: Value = serde_json::from_str(&results).unwrap();

    assert_eq!(results.as_object().unwrap().len(), 1);
    assert_eq!(results["214.78.120.1"]["city"]["names"]["en"], "San Diego");
}

#[test]
fn test_special_and_unknown_addresses_are_null() {
    let results = results(
        &city_engine(),
        LookupType::City,
        &[
            "10.0.0.1",
            "1.1.1.1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "100::1",
        ],
    );

    assert_eq!(
        results,
        r#"{"10.0.0.1":null,"1.1.1.1":null,"::ffff:127.0.0.1":null,"fe80::1":null,"100::1":null}"#
    );
}

#[test]
fn test_duplicates_are_written_once() {
    let engine = city_engine();

    assert_eq!(
        results(
            &engine,
            LookupType::City,
            &["1.1.1.1", "10.0.0.1", "1.1.1.1", "10.0.0.1", "1.1.1.1"],
        ),
        r#"{"1.1.1.1":null,"10.0.0.1":null}"#
    );

    let results = results(
        &engine,
        LookupType::City,
        &["214.78.120.1", "1.1.1.1", "214.78.120.1"],
    );

    assert_eq!(results.matches("\"214.78.120.1\":").count(), 1, "{results}");
    assert!(results.ends_with(",\"1.1.1.1\":null}"), "{results}");
}

#[test]
fn test_empty_record_is_null() {
    let engine = city_engine();
    let ips = ["214.78.120.1", "89.160.20.112"];

    // Both are in the database, but their records have none of the fields of these types
    for lookup_type in [
        LookupType::AnonymousIp,
        LookupType::Asn,
        LookupType::ConnectionType,
        LookupType::DensityIncome,
        LookupType::Isp,
    ] {
        assert_eq!(
            results(&engine, lookup_type, &ips),
            r#"{"214.78.120.1":null,"89.160.20.112":null}"#,
            "{lookup_type:?}"
        );
    }

    let results: Value =
        serde_json::from_str(&results(&engine, LookupType::Country, &ips)).unwrap();

    assert_eq!(results["214.78.120.1"]["country"]["iso_code"], "US");
    assert_eq!(results["89.160.20.112"]["country"]["iso_code"], "SE");
}

#[test]
fn test_ipv6_keys_are_written_in_canonical_form() {
    let results = results(
        &city_engine(),
        LookupType::City,
        &[
            "2001:0218:0000:0000:0000:0000:0000:0001",
            "::FFFF:214.78.120.1",
            "2001:218::1",
            "::ffff:d64e:7801",
            "::ffff:10.0.0.1",
            "FE80:0::1",
        ],
    );

    assert!(results.starts_with("{\"2001:218::1\":{"), "{results}");
    assert!(
        results.ends_with(",\"::ffff:10.0.0.1\":null,\"fe80::1\":null}"),
        "{results}"
    );

    let results: Value = serde_json::from_str(&results).unwrap();

    assert_eq!(results.as_object().unwrap().len(), 4);
    assert_eq!(results["2001:218::1"]["country"]["iso_code"], "JP");
    assert_eq!(
        results["::ffff:214.78.120.1"]["city"]["names"]["en"],
        "San Diego"
    );
}

/// The typed record is the stored one without the fields that `geoip2::City` does not have
#[test]
fn test_raw_returns_the_records_of_a_city_database() {
    let engine = city_engine();
    let reader = maxminddb::Reader::open_readfile(test_db_path(CITY_VARIANT)).unwrap();
    let mut compared = 0;
    let mut differing = Vec::new();

    for network in reader.networks(Default::default()).unwrap() {
        let ip = network.unwrap().network().unwrap().network();

        if ip.is_special_ip() {
            continue;
        }

        let ip = ip.to_string();
        let raw = results(&engine, LookupType::Raw, &[&ip]);

        assert!(raw.starts_with(&format!("{{\"{ip}\":{{")), "{raw}");

        if raw != results(&engine, LookupType::City, &[&ip]) {
            differing.push(ip);
        }

        compared += 1;
    }

    assert_eq!(compared, 248);
    assert_eq!(differing, ["67.43.156.0"]);

    // `traits` of this one has a field that is stored and that the typed record leaves out
    let ip = differing[0].as_str();
    let mut raw: Value = serde_json::from_str(&results(&engine, LookupType::Raw, &[ip])).unwrap();
    let city: Value = serde_json::from_str(&results(&engine, LookupType::City, &[ip])).unwrap();
    let traits = raw[ip].as_object_mut().unwrap().remove("traits");

    assert_eq!(traits, Some(json!({"is_anonymous_proxy": true})));
    assert_eq!(city[ip].get("traits"), None);
    assert_eq!(raw, city);
}

#[test]
fn test_raw_writes_every_data_type() {
    let engine = Engine::open(&test_db_path(DECODER_VARIANT)).unwrap();

    assert_eq!(
        results(&engine, LookupType::Raw, &["1.1.1.1"]),
        format!(r#"{{"1.1.1.1":{DECODER_RECORD}}}"#)
    );

    // The record has none of the fields of a typed lookup
    for (name, lookup_type) in LOOKUP_TYPES {
        if lookup_type != LookupType::Raw {
            assert_eq!(
                results(&engine, lookup_type, &["1.1.1.1"]),
                r#"{"1.1.1.1":null}"#,
                "{name}"
            );
        }
    }
}

#[test]
fn test_raw_special_unknown_and_duplicate_addresses() {
    let engine = Engine::open(&test_db_path(DECODER_VARIANT)).unwrap();

    // 0.0.0.0 and 255.255.255.255 have a record, but special addresses are never looked up
    assert_eq!(
        results(
            &engine,
            LookupType::Raw,
            &[
                "1000::1234:1",
                "0.0.0.0",
                "9.9.9.9",
                "4.5.6.7",
                "255.255.255.255",
                "1000::1234:1",
                "::ffff:4.5.6.7",
                "10.0.0.1",
                "4.5.6.7",
                "2001:218::1",
            ],
        ),
        format!(
            r#"{{"1000::1234:1":{DECODER_RECORD},"0.0.0.0":null,"9.9.9.9":null,"4.5.6.7":{DECODER_RECORD},"255.255.255.255":null,"::ffff:4.5.6.7":{DECODER_RECORD},"10.0.0.1":null,"2001:218::1":null}}"#
        )
    );

    assert_eq!(results(&engine, LookupType::Raw, &[]), "{}");
    assert_eq!(
        results(&city_engine(), LookupType::Raw, &["1.1.1.1", "10.0.0.1"]),
        r#"{"1.1.1.1":null,"10.0.0.1":null}"#
    );
}

#[test]
fn test_raw_empty_record_is_null() {
    let path = test_db_path("GeoIP2-Anonymous-IP-Test");
    let engine = Engine::open(&path).unwrap();
    let reader = maxminddb::Reader::open_readfile(&path).unwrap();
    let ip = "1.0.0.1";

    // In the database, with a record that is an empty map
    assert_eq!(
        reader
            .lookup(ip.parse().unwrap())
            .unwrap()
            .decode::<Value>()
            .unwrap(),
        Some(json!({}))
    );
    assert_eq!(
        results(&engine, LookupType::Raw, &[ip, "81.2.69.1"]),
        r#"{"1.0.0.1":null,"81.2.69.1":{"is_anonymous":true,"is_anonymous_vpn":true,"is_hosting_provider":true,"is_public_proxy":true,"is_residential_proxy":true,"is_tor_exit_node":true}}"#
    );

    assert_eq!(raw_result(&map(0)), "null");

    // Only a record that is an empty map counts as empty
    assert_eq!(raw_result(&array(0)), "[]");
    assert_eq!(raw_result(&string("")), r#""""#);
    assert_eq!(
        raw_result(&[map(1), string("a"), map(0)].concat()),
        r#"{"a":{}}"#
    );
}

#[test]
fn test_raw_keeps_the_stored_order_of_the_keys() {
    let record = [
        map(4),
        string("b"),
        uint16(1),
        string("a"),
        map(2),
        string("z"),
        uint16(2),
        string("y"),
        uint16(3),
        string("c"),
        uint16(4),
        // A key that is stored twice is written twice
        string("b"),
        uint16(5),
    ]
    .concat();

    assert_eq!(
        raw_result(&record),
        r#"{"b":1,"a":{"z":2,"y":3},"c":4,"b":5}"#
    );
}

#[test]
fn test_raw_writes_a_record_that_is_not_a_map() {
    for (record, expected) in [
        (string("a \"string\"\n"), r#""a \"string\"\n""#),
        (uint32(7), "7"),
        (int32(-7), "-7"),
        (uint64(u64::MAX), "18446744073709551615"),
        (
            uint128(u128::MAX),
            "340282366920938463463374607431768211455",
        ),
        (double(-0.5), "-0.5"),
        (double(f64::NAN), "null"),
        (float(0.1), "0.1"),
        (float(f32::NEG_INFINITY), "null"),
        (boolean(false), "false"),
        (bytes(&[1, 2, 255]), "[1,2,255]"),
        (
            [array(3), uint16(1), string("two"), array(1), map(0)].concat(),
            r#"[1,"two",[{}]]"#,
        ),
    ] {
        assert_eq!(raw_result(&record), expected);
    }
}

#[test]
fn test_raw_follows_pointers() {
    // The map takes the first byte, the key `a` the next two, and then comes the string `shared`
    let record = [
        map(3),
        string("a"),
        string("shared"),
        // A key and its value
        pointer(3),
        pointer(3),
        string("c"),
        array(2),
        pointer(1),
        pointer(3),
    ]
    .concat();

    assert_eq!(
        raw_result(&record),
        r#"{"a":"shared","shared":"shared","c":["a","shared"]}"#
    );
}

/// A record that cannot be decoded to its end is `null`, whatever was written of it, and the
/// other records of the request are not affected
#[test]
fn test_raw_record_that_fails_in_the_middle_is_null() {
    let good = [map(1), string("good"), boolean(true)].concat();
    // A map of two entries, of which the second one is to come
    let start = [map(2), string("a"), array(2), uint16(1), uint16(2)].concat();
    let record = |rest: &[u8]| mmdb_of_two_records(&good, &[start.as_slice(), rest].concat());
    let ips = [LOW_IP, HIGH_IP, "2.0.0.2", "200.0.0.2"];

    assert_eq!(
        results(
            &engine_of(&record(&[string("b"), uint16(3)].concat())),
            LookupType::Raw,
            &ips
        ),
        r#"{"1.0.0.1":{"good":true},"200.0.0.1":{"a":[1,2],"b":3},"2.0.0.2":{"good":true},"200.0.0.2":{"a":[1,2],"b":3}}"#
    );

    for (name, rest) in [
        ("the data section ends", vec![]),
        ("a string that is longer than the data section", vec![0x5c]),
        (
            "a string that is not UTF-8",
            [string("b"), vec![0x42, 0xff, 0xfe]].concat(),
        ),
        (
            "a key that is not a string",
            [uint16(7), uint16(8)].concat(),
        ),
        ("a key that is a map", [map(0), uint16(8)].concat()),
        (
            "a type that does not exist",
            [string("b"), vec![0x00, 0x06]].concat(),
        ),
        (
            "a boolean of two bytes",
            [string("b"), vec![0x02, 0x07]].concat(),
        ),
        (
            "a float of three bytes",
            [string("b"), vec![0x03, 0x08, 0, 0, 0]].concat(),
        ),
        (
            "a pointer out of the data section",
            [string("b"), pointer(2047)].concat(),
        ),
    ] {
        let engine = engine_of(&record(&rest));
        let expected = r#"{"1.0.0.1":{"good":true},"200.0.0.1":null,"2.0.0.2":{"good":true},"200.0.0.2":null}"#;

        // The second request runs on the thread of the one that failed
        for _ in 0..2 {
            assert_eq!(results(&engine, LookupType::Raw, &ips), expected, "{name}");
        }

        assert_eq!(
            results(&engine, LookupType::Raw, &[HIGH_IP]),
            r#"{"200.0.0.1":null}"#,
            "{name}"
        );
        assert_eq!(
            results(&city_engine(), LookupType::Raw, &["214.78.120.1"]),
            results(&city_engine(), LookupType::City, &["214.78.120.1"]),
            "{name}"
        );
    }
}

/// A real database with one damaged byte: the last value of its record is no longer UTF-8
#[test]
fn test_raw_record_of_a_damaged_database_is_null() {
    const STRING: &[u8] = "unicode! ☯ - ♫".as_bytes();

    let mut mmdb = std::fs::read(test_db_path(DECODER_VARIANT)).unwrap();
    let string = mmdb
        .windows(STRING.len())
        .position(|window| window == STRING)
        .unwrap();
    let ips = ["1.1.1.1", "9.9.9.9", "4.5.6.7"];

    assert_eq!(
        results(&engine_of(&mmdb), LookupType::Raw, &ips),
        format!(r#"{{"1.1.1.1":{DECODER_RECORD},"9.9.9.9":null,"4.5.6.7":{DECODER_RECORD}}}"#)
    );

    mmdb[string + STRING.len() - 1] = 0xff;
    let damaged = engine_of(&mmdb);

    for _ in 0..2 {
        assert_eq!(
            results(&damaged, LookupType::Raw, &ips),
            r#"{"1.1.1.1":null,"9.9.9.9":null,"4.5.6.7":null}"#
        );
    }
}

/// The decoder allows 512 levels of maps, arrays and pointers
#[test]
fn test_raw_nesting_is_bounded_by_the_decoder() {
    fn nested(levels: usize, level: impl Fn(usize) -> Vec<u8>) -> Vec<u8> {
        let mut record: Vec<u8> = (0..levels).flat_map(level).collect();
        record.extend(uint16(7));
        record
    }

    let arrays = |levels| nested(levels, |_| array(1));
    let maps = |levels| nested(levels, |_| [map(1), string("k")].concat());
    // Each pointer refers to the next one
    let pointers = |levels| nested(levels, |level| pointer(2 * (level + 1)));

    // An unoptimized build takes about 3 MB of stack for 512 levels, more than the 2 MiB of a
    // test thread. The release build takes less than 128 KiB.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            assert_eq!(
                raw_result(&arrays(512)),
                format!("{}7{}", "[".repeat(512), "]".repeat(512))
            );
            assert_eq!(
                raw_result(&maps(512)),
                format!("{}7{}", r#"{"k":"#.repeat(512), "}".repeat(512))
            );
            assert_eq!(raw_result(&pointers(512)), "7");

            assert_eq!(raw_result(&arrays(513)), "null");
            assert_eq!(raw_result(&maps(513)), "null");
            assert_eq!(raw_result(&pointers(513)), "null");
            // A pointer to itself
            assert_eq!(raw_result(&pointer(0)), "null");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The decoder allows 65 536 values in a record, however often pointers repeat them
#[test]
fn test_raw_pointer_fan_out_is_bounded_by_the_decoder() {
    // An array of `width` pointers to an array of `width` pointers to an array of two numbers
    let fan_out = |width: usize| {
        let outer = [array(width), pointer(3 + 2 * width).repeat(width)].concat();
        let inner = [array(width), pointer(2 * outer.len()).repeat(width)].concat();

        [outer, inner, array(2), uint16(1), uint16(2)].concat()
    };

    let written = raw_result(&fan_out(100));
    let inner = format!("[{}]", vec!["[1,2]"; 100].join(","));

    assert_eq!(written, format!("[{}]", vec![inner; 100].join(",")));

    // 2 * 200 * 200 values
    assert_eq!(raw_result(&fan_out(200)), "null");
}

/// The MMDB data of a City record whose JSON has `len` bytes
fn city_record_of(len: usize) -> Vec<u8> {
    const JSON: &str = r#"{"city":{"names":{"en":""}}}"#;

    city_record_named(&"a".repeat(len - JSON.len()))
}

fn city_record_named(name: &str) -> Vec<u8> {
    [
        map(1),
        string("city"),
        map(1),
        string("names"),
        map(1),
        string("en"),
        string(name),
    ]
    .concat()
}

/// A record of more than `MAX_RECORD_BYTES` of JSON is `null` for every lookup type, and the
/// other records of the request are not affected
#[test]
fn test_record_over_the_size_limit_is_null() {
    // A string, written with its two quotes
    assert_size_limit(LookupType::Raw, |len| string(&"a".repeat(len - 2)));
    assert_size_limit(LookupType::City, city_record_of);
}

/// `record_of` gives the MMDB data of a record whose JSON has as many bytes as it is asked for
fn assert_size_limit(lookup_type: LookupType, record_of: fn(usize) -> Vec<u8>) {
    let small = record_of(100);
    let neighbour = result_of(lookup_type, &small);

    assert_eq!(neighbour.len(), 100, "{lookup_type:?}");

    let at_the_limit = result_of(lookup_type, &record_of(MAX_RECORD_BYTES));

    assert_eq!(at_the_limit.len(), MAX_RECORD_BYTES, "{lookup_type:?}");
    assert_eq!(at_the_limit[..10], neighbour[..10], "{lookup_type:?}");

    let over_the_limit = record_of(MAX_RECORD_BYTES + 1);
    let ips = [LOW_IP, HIGH_IP, "2.0.0.2", "200.0.0.2"];

    assert_eq!(
        results(
            &engine_of(&mmdb_of_two_records(&over_the_limit, &small)),
            lookup_type,
            &ips
        ),
        format!(
            r#"{{"1.0.0.1":null,"200.0.0.1":{neighbour},"2.0.0.2":null,"200.0.0.2":{neighbour}}}"#
        ),
        "{lookup_type:?}"
    );
    assert_eq!(
        results(
            &engine_of(&mmdb_of_two_records(&small, &over_the_limit)),
            lookup_type,
            &ips
        ),
        format!(
            r#"{{"1.0.0.1":{neighbour},"200.0.0.1":null,"2.0.0.2":{neighbour},"200.0.0.2":null}}"#
        ),
        "{lookup_type:?}"
    );
}

/// A database whose records are huge cannot make the body of a response huge
#[test]
fn test_body_of_a_request_for_oversized_records_stays_small() {
    // A control character is written as six bytes, so each record has 384 kB of JSON
    let name = "\u{1}".repeat(64 * 1024);
    let ips: Vec<IpAddr> = (1..=50)
        .map(|host| format!("1.0.0.{host}").parse().unwrap())
        .collect();

    for (lookup_type, record) in [
        (LookupType::Raw, string(&name)),
        (LookupType::City, city_record_named(&name)),
    ] {
        let engine = engine_of(&mmdb_of_two_records(&record, &[]));
        let body = atlas_rs::services::lookup::response_body(&engine, lookup_type, &ips);

        assert!(body.len() < 1024, "{lookup_type:?}: {}", body.len());

        let body: Value = serde_json::from_slice(&body).unwrap();
        let results = body["results"].as_object().unwrap();

        assert_eq!(results.len(), 50, "{lookup_type:?}");
        assert!(results.values().all(Value::is_null), "{lookup_type:?}");
    }
}

#[test]
fn test_raw_key_must_be_a_string_that_is_stored_as_one() {
    let entry = |key: Vec<u8>| [map(1), key, uint16(1)].concat();

    assert_eq!(raw_result(&entry(string("k"))), r#"{"k":1}"#);

    // Two bytes that are not UTF-8, and a byte string
    assert_eq!(raw_result(&entry(vec![0x42, 0xff, 0xfe])), "null");
    assert_eq!(raw_result(&entry(bytes(b"k"))), "null");

    // The map and its entry take six bytes. Behind them: a pointer to the string that follows it.
    let behind = [pointer(8), string("k")].concat();

    assert_eq!(
        raw_result(&[entry(pointer(8)), behind.clone()].concat()),
        r#"{"k":1}"#
    );
    // A pointer to that pointer is no key
    assert_eq!(raw_result(&[entry(pointer(6)), behind].concat()), "null");

    // As a value it is followed: the map, its key and the pointer take five bytes
    let record = [map(1), string("k"), pointer(5), pointer(7), string("v")].concat();

    assert_eq!(raw_result(&record), r#"{"k":"v"}"#);
}

/// The types 12 and 13 of the format are not for records: the first two bytes of each value
#[test]
fn test_raw_type_without_a_value_fails_the_record() {
    for value in [[0x00, 0x05], [0x00, 0x06]] {
        assert_eq!(raw_result(&value), "null");
        assert_eq!(
            raw_result(&[map(1), string("a"), value.to_vec()].concat()),
            "null"
        );
        assert_eq!(
            raw_result(&[array(2), uint16(1), value.to_vec()].concat()),
            "null"
        );
    }
}

/// An integer may be stored in fewer bytes than its type has, but not in more
#[test]
fn test_raw_writes_integers_of_any_stored_size() {
    for (record, expected) in [
        // int32
        (vec![0x00, 0x01], "0"),
        (vec![0x01, 0x01, 0xff], "255"),
        (vec![0x03, 0x01, 0xff, 0xff, 0xff], "16777215"),
        (int32(-1), "-1"),
        (int32(i32::MIN), "-2147483648"),
        (int32(i32::MAX), "2147483647"),
        (vec![0x05, 0x01, 0, 0, 0, 0, 1], "null"),
        // uint16
        (vec![0xa0], "0"),
        (vec![0xa1, 0x07], "7"),
        (uint16(u16::MAX), "65535"),
        (vec![0xa3, 0, 0, 7], "null"),
        // uint32
        (vec![0xc0], "0"),
        (vec![0xc1, 0x07], "7"),
        (uint32(u32::MAX), "4294967295"),
        (vec![0xc5, 0, 0, 0, 0, 7], "null"),
        // uint64
        (vec![0x00, 0x02], "0"),
        (vec![0x01, 0x02, 0x07], "7"),
        (vec![0x09, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 7], "null"),
        // uint128
        (vec![0x00, 0x03], "0"),
        (vec![0x01, 0x03, 0x07], "7"),
        ([vec![0x11, 0x03], vec![1; 17]].concat(), "null"),
    ] {
        assert_eq!(raw_result(&record), expected, "{record:?}");
    }

    // Negative zero keeps its sign
    assert_eq!(raw_result(&double(-0.0)), "-0.0");
    assert_eq!(raw_result(&float(-0.0)), "-0.0");
    assert_eq!(
        raw_result(&[array(2), double(0.0), float(-0.0)].concat()),
        "[0.0,-0.0]"
    );
}
