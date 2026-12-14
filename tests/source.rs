mod common;

use atlas_rs::config::{Config, MaxmindConfig, ProviderConfig};
use atlas_rs::source::{MaxmindSource, Source};
use common::{
    ACCOUNT_ID, CITY_VARIANT, LICENSE_KEY, city_mmdb, dir_names, make_archive, maxmind_config,
};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{basic_auth, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NEW_DIR: &str = "GeoIP2-City-Test_2";

/// Serves the archive of `NEW_DIR` at MaxMind's path, to the test credentials only
async fn archive_server(expected_calls: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/geoip/databases/{CITY_VARIANT}/download")))
        .and(basic_auth(ACCOUNT_ID, LICENSE_KEY))
        .respond_with(common::archive_response(
            NEW_DIR,
            make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb()),
        ))
        .expect(expected_calls)
        .mount(&server)
        .await;
    server
}

/// A staging directory and a directory of installed versions
fn staging_and_versions() -> (TempDir, TempDir) {
    (TempDir::new().unwrap(), TempDir::new().unwrap())
}

#[test]
fn test_maxmind_names_and_paths() {
    let source = Source::from(ProviderConfig::Maxmind(MaxmindConfig {
        variant: "GeoLite2-ASN".to_string(),
        ..MaxmindConfig::default()
    }));

    assert_eq!(source.name(), "GeoLite2-ASN");
    assert_eq!(
        source.db_file(Path::new("/db/GeoLite2-ASN_20240430")),
        Path::new("/db/GeoLite2-ASN_20240430/GeoLite2-ASN.mmdb")
    );
}

#[test]
fn test_debug_redacts_license_key() {
    let source = Source::Maxmind(MaxmindSource::new(MaxmindConfig {
        license_key: Some("super-secret".to_string()),
        ..MaxmindConfig::default()
    }));

    let debug = format!("{source:?}");

    assert!(debug.contains("GeoLite2-City"), "{debug}");
    assert!(!debug.contains("super-secret"), "{debug}");
}

/// From the environment to the request: the variant names the source and fills the URL, and the
/// credentials are sent
#[tokio::test]
async fn test_source_from_config() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/mirror/GeoIP2-City-Test.tar.gz"))
        .and(basic_auth(ACCOUNT_ID, LICENSE_KEY))
        .respond_with(common::archive_response(
            NEW_DIR,
            make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb()),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let url = format!("{}/mirror/{{VARIANT}}.tar.gz", server.uri());
    let config = Config::from_lookup(|key| match key {
        "DB_PROVIDER" => Some("maxmind".to_string()),
        "MAXMIND_DB_VARIANT" => Some(CITY_VARIANT.to_string()),
        "MAXMIND_DB_DOWNLOAD_URL" => Some(url.clone()),
        "MAXMIND_ACCOUNT_ID" => Some(ACCOUNT_ID.to_string()),
        "MAXMIND_LICENSE_KEY" => Some(LICENSE_KEY.to_string()),
        _ => None,
    })
    .unwrap();
    let (staging, versions) = staging_and_versions();

    let source = Source::from(config.provider);

    assert_eq!(source.name(), CITY_VARIANT);

    let fetched = source
        .fetch(staging.path(), Some(versions.path()))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(fetched.version_dir, NEW_DIR);
    assert_eq!(
        fetched.db_file,
        source.db_file(&staging.path().join(NEW_DIR))
    );
}

#[tokio::test]
async fn test_fetch_leaves_the_version_dir_in_staging() {
    let server = archive_server(1).await;
    let (staging, versions) = staging_and_versions();
    let source = common::source(CITY_VARIANT, &server.uri());

    let fetched = source
        .fetch(staging.path(), Some(versions.path()))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(fetched.version_dir, NEW_DIR);
    assert_eq!(
        fetched.db_file,
        staging
            .path()
            .join(NEW_DIR)
            .join(format!("{CITY_VARIANT}.mmdb"))
    );
    assert_eq!(std::fs::read(&fetched.db_file).unwrap(), city_mmdb());
    // The archive is gone, and installing is not up to the source
    assert_eq!(dir_names(staging.path()), vec![NEW_DIR]);
    assert!(dir_names(versions.path()).is_empty());
}

#[tokio::test]
async fn test_fetch_already_downloaded() {
    let server = archive_server(2).await;
    let (staging, versions) = staging_and_versions();
    std::fs::create_dir(versions.path().join(NEW_DIR)).unwrap();
    let source = common::source(CITY_VARIANT, &server.uri());

    let fetched = source
        .fetch(staging.path(), Some(versions.path()))
        .await
        .unwrap();

    assert!(fetched.is_none());
    assert!(dir_names(staging.path()).is_empty());

    // Without the installed versions there is nothing to compare with
    let fetched = source.fetch(staging.path(), None).await.unwrap().unwrap();

    assert_eq!(fetched.version_dir, NEW_DIR);
    assert!(fetched.db_file.is_file());
}

#[tokio::test]
async fn test_fetch_without_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let (staging, versions) = staging_and_versions();

    for (account_id, license_key, message) in [
        (None, None, "MAXMIND_ACCOUNT_ID env var not set"),
        (None, Some("key"), "MAXMIND_ACCOUNT_ID env var not set"),
        (Some("42"), None, "MAXMIND_LICENSE_KEY env var not set"),
    ] {
        let source = Source::Maxmind(MaxmindSource::new(MaxmindConfig {
            account_id: account_id.map(str::to_string),
            license_key: license_key.map(str::to_string),
            ..maxmind_config(CITY_VARIANT, &server.uri())
        }));

        let err = source
            .fetch(staging.path(), Some(versions.path()))
            .await
            .unwrap_err();

        assert_eq!(err.to_string(), message);
        assert!(dir_names(staging.path()).is_empty());
    }
}

#[tokio::test]
async fn test_fetch_rejects_insecure_url() {
    let (staging, versions) = staging_and_versions();
    let source = common::source(CITY_VARIANT, "http://download.example.com");

    let err = source
        .fetch(staging.path(), Some(versions.path()))
        .await
        .unwrap_err();

    assert_eq!(
        err.to_string(),
        "insecure URL scheme \"http\", use https or set MAXMIND_DB_DOWNLOAD_ALLOW_HTTP=true"
    );
}
