mod common;

use actix_web::http::{StatusCode, header};
use actix_web::{App, test, web::Data};
use atlas_rs::database::Database;
use atlas_rs::engine::LookupType;
use atlas_rs::metrics::Metrics;
use atlas_rs::services::lookup::{ErrorCode, LookupSettings};
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

/// Answers `uris` with a lookup service that counts into fresh metrics, then scrapes them
async fn metrics_after(uris: &[String]) -> HashMap<String, f64> {
    let source = common::source_without_credentials(common::CITY_VARIANT);
    let database: Data<Database> = atlas_rs::init_db("tests-data/", source, false)
        .await
        .unwrap();
    let metrics = Arc::new(Metrics::default());

    let lookups = test::init_service(
        App::new()
            .app_data(database.clone())
            .app_data(Data::new(LookupSettings {
                cache_max_age: 0,
                metrics: Some(metrics.clone()),
            }))
            .service(atlas_rs::services::lookup::handle),
    )
    .await;

    for uri in uris {
        let req = test::TestRequest::get().uri(uri).to_request();
        test::call_service(&lookups, req).await;
    }

    let scrapes = test::init_service(
        App::new()
            .app_data(database)
            .app_data(Data::from(metrics))
            .service(atlas_rs::services::metrics::handle),
    )
    .await;

    let req = test::TestRequest::get().uri("/metrics").to_request();
    let resp = test::call_service(&scrapes, req).await;

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/plain; version=0.0.4; charset=utf-8"
    );

    let body = String::from_utf8(test::read_body(resp).await.to_vec()).unwrap();

    common::metric_samples(&body)
}

fn by_lookup_type(name: &str, lookup_type: LookupType) -> String {
    format!("{name}{{lookup_type=\"{}\"}}", lookup_type.as_str())
}

#[actix_web::test]
async fn test_metrics_count_lookups_by_lookup_type_raw_included() {
    let samples = metrics_after(&[
        // Duplicates and special addresses count as addresses
        "/geoip/lookup/city/214.78.120.1,214.78.120.1,10.0.0.1".to_string(),
        "/geoip/lookup/raw/214.78.120.1".to_string(),
        "/geoip/lookup/raw/1.1.1.1,2001:218::1".to_string(),
        "/geoip/lookup/asn/214.78.120.1".to_string(),
    ])
    .await;

    for (lookup_type, requests, addresses) in [
        (LookupType::City, 1, 3),
        (LookupType::Raw, 2, 3),
        (LookupType::Asn, 1, 1),
        (LookupType::Country, 0, 0),
        (LookupType::Ip2Location, 0, 0),
    ] {
        let sample = |name: &str| samples[&by_lookup_type(name, lookup_type)];

        assert_eq!(sample("atlas_lookup_requests_total"), requests as f64);
        assert_eq!(sample("atlas_lookup_addresses_total"), addresses as f64);
        assert_eq!(
            sample("atlas_lookup_duration_seconds_count"),
            requests as f64
        );

        let inf_bucket = format!(
            "atlas_lookup_duration_seconds_bucket{{lookup_type=\"{}\",le=\"+Inf\"}}",
            lookup_type.as_str()
        );
        assert_eq!(samples[&inf_bucket], requests as f64);

        let sum = sample("atlas_lookup_duration_seconds_sum");
        assert_eq!(sum > 0.0, requests > 0, "{lookup_type:?}: {sum}");
    }

    for code in ErrorCode::ALL {
        let series = format!("atlas_lookup_errors_total{{code=\"{}\"}}", code.as_str());

        assert_eq!(samples[&series], 0.0);
    }
}

#[actix_web::test]
async fn test_metrics_count_errors_by_code() {
    let too_many = vec!["1.1.1.1"; 51].join(",");
    let samples = metrics_after(&[
        "/geoip/lookup/city/not-an-ip".to_string(),
        "/geoip/lookup/raw/1.1.1.1,".to_string(),
        format!("/geoip/lookup/city/{too_many}"),
        "/geoip/lookup/cities/1.1.1.1".to_string(),
        "/geoip/lookup/RAW/1.1.1.1".to_string(),
        "/geoip/lookup/raw/1.1.1.1".to_string(),
    ])
    .await;

    for (code, count) in [
        (ErrorCode::InvalidIp, 2.0),
        (ErrorCode::TooManyIps, 1.0),
        (ErrorCode::InvalidLookupType, 2.0),
    ] {
        let series = format!("atlas_lookup_errors_total{{code=\"{}\"}}", code.as_str());

        assert_eq!(samples[&series], count, "{series}");
    }

    // Only the one lookup that was answered with 200
    let requests: f64 = LookupType::ALL
        .iter()
        .map(|&lookup_type| samples[&by_lookup_type("atlas_lookup_requests_total", lookup_type)])
        .sum();

    assert_eq!(requests, 1.0);
    assert_eq!(
        samples[&by_lookup_type("atlas_lookup_requests_total", LookupType::Raw)],
        1.0
    );
}

#[actix_web::test]
async fn test_metrics_describe_the_database_and_have_a_fixed_set_of_series() {
    let samples = metrics_after(&[]).await;

    // Only a database of `DB_PROVIDER=url` has a server
    let info = r#"atlas_database_info{provider="maxmind",server="",name="GeoIP2-City-Test",format="mmdb"}"#;
    assert_eq!(samples[info], 1.0);
    assert_eq!(
        samples["atlas_database_build_timestamp_seconds"],
        f64::from(common::CITY_BUILD_EPOCH)
    );

    let build_info = format!(
        "atlas_build_info{{version=\"{}\"}}",
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(samples[&build_info], 1.0);

    // No updater runs here
    assert_eq!(samples["atlas_database_update_in_progress"], 0.0);
    assert_eq!(
        samples["atlas_database_update_started_timestamp_seconds"],
        0.0
    );

    for outcome in ["ok", "held_back", "failed"] {
        let label = format!("{{outcome=\"{outcome}\"}}");

        for series in [
            format!("atlas_database_update_runs_total{label}"),
            format!("atlas_database_update_duration_seconds_count{label}"),
            format!("atlas_database_update_duration_seconds_sum{label}"),
            format!(
                "atlas_database_update_duration_seconds_bucket{{outcome=\"{outcome}\",le=\"+Inf\"}}"
            ),
        ] {
            assert_eq!(samples[&series], 0.0, "{series}");
        }
    }

    // Five gauges, three error codes, per outcome a counter and a histogram of 16 buckets,
    // `+Inf`, a sum and a count, and per lookup type two counters and such a histogram
    let lookup_types = LookupType::ALL.len();
    let outcomes = 3;
    assert_eq!(
        samples.len(),
        5 + 3 + outcomes * (1 + 16 + 1 + 2) + lookup_types * (2 + 16 + 1 + 2)
    );
    assert_eq!(samples.len(), 299);

    // Every series of a lookup type is there before the first lookup of that type
    for lookup_type in LookupType::ALL {
        assert_eq!(
            samples[&by_lookup_type("atlas_lookup_requests_total", lookup_type)],
            0.0
        );
    }
}

/// The server of `DB_PROVIDER=url` is the host and the port of its URL, with the port of the
/// scheme where the URL leaves it out. The rest of the URL may be a token and is not shown.
#[actix_web::test]
async fn test_metrics_name_the_server_of_a_url_database() {
    const SECRETS: [&str; 4] = ["us3rname", "s3cretPass", "p4thT0ken", "qu3ryS3cret"];

    for (url, server) in [
        (
            "https://us3rname:s3cretPass@Download.Example.com/dl/p4thT0ken/db?key=qu3ryS3cret",
            "download.example.com:443",
        ),
        (
            "https://download.example.com:8443/dl/p4thT0ken/db?key=qu3ryS3cret",
            "download.example.com:8443",
        ),
        (
            "http://127.0.0.1/dl/p4thT0ken/db?key=qu3ryS3cret",
            "127.0.0.1:80",
        ),
        (
            "https://[::1]:9443/dl/p4thT0ken/db?key=qu3ryS3cret",
            "[::1]:9443",
        ),
    ] {
        // An installed database is loaded without asking the server
        let dir = TempDir::new().unwrap();
        let version_dir = dir.path().join("geo-db_20200101");
        std::fs::create_dir(&version_dir).unwrap();
        std::fs::write(version_dir.join("geo-db.mmdb"), common::city_mmdb()).unwrap();

        let source = common::url_source("geo-db", url);
        let database = Database::init(source, dir.path().to_str().unwrap(), true)
            .await
            .unwrap();

        let text = Metrics::default().render(&database);
        let samples = common::metric_samples(&text);

        let info = format!(
            "atlas_database_info{{provider=\"url\",server=\"{server}\",name=\"geo-db\",format=\"mmdb\"}}"
        );
        assert_eq!(samples.get(&info), Some(&1.0), "{url}\n{text}");

        for secret in SECRETS {
            assert!(!text.contains(secret), "{secret} in\n{text}");
        }
    }
}
