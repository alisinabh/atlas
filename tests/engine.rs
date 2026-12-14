mod common;

use atlas_rs::BoxError;
use atlas_rs::engine::{Engine, LookupType};
use common::{CITY_VARIANT, test_data_dir};
use serde_json::Value;
use std::net::IpAddr;

const LOOKUP_TYPES: [(&str, LookupType); 8] = [
    ("anonymous_ip", LookupType::AnonymousIp),
    ("asn", LookupType::Asn),
    ("city", LookupType::City),
    ("connection_type", LookupType::ConnectionType),
    ("country", LookupType::Country),
    ("density_income", LookupType::DensityIncome),
    ("enterprise", LookupType::Enterprise),
    ("isp", LookupType::Isp),
];

fn city_engine() -> Engine {
    let path = test_data_dir()
        .join(format!("{CITY_VARIANT}_1"))
        .join(format!("{CITY_VARIANT}.mmdb"));

    Engine::open(&path).unwrap()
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

    for name in ["", "City", "city ", "cities", "raw"] {
        assert!(name.parse::<LookupType>().is_err(), "{name:?}");
    }

    let error: BoxError = "raw".parse::<LookupType>().unwrap_err().into();

    assert_eq!(error.to_string(), "invalid lookup_type");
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

    for name in ["city.bin", "city.mmdb.gz", "city", ".mmdb"] {
        let path = dir.path().join(name);
        std::fs::write(&path, common::city_mmdb()).unwrap();

        let err = Engine::open(&path).unwrap_err().to_string();

        assert!(err.contains("Unsupported database file"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");
    }

    // Not even read
    let missing = dir.path().join("missing.bin");
    let err = Engine::open(&missing).unwrap_err().to_string();
    assert!(err.contains("Unsupported database file"), "{err}");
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
