mod common;

use atlas_rs::download_utils::{
    AlreadyDownloaded, download_with_basic_auth, extract_db, sanitize_archive_filename,
    validate_download_url,
};
use common::{ACCOUNT_ID, CITY_VARIANT, LICENSE_KEY};
use tempfile::TempDir;
use wiremock::matchers::{basic_auth, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DIR_NAME: &str = "GeoIP2-City-Test_2";
const ALLOW_HTTP_VAR: &str = "MAXMIND_DB_DOWNLOAD_ALLOW_HTTP";

async fn download(server: &MockServer, dir: &TempDir) -> Result<String, atlas_rs::BoxError> {
    download_with_basic_auth(
        &format!("{}/db", server.uri()),
        false,
        ALLOW_HTTP_VAR,
        dir.path(),
        Some(dir.path()),
        ACCOUNT_ID,
        Some(LICENSE_KEY),
    )
    .await
}

async fn server_with(response: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/db"))
        .respond_with(response)
        .mount(&server)
        .await;
    server
}

#[test]
fn test_sanitize_archive_filename() {
    assert_eq!(
        sanitize_archive_filename("GeoLite2-City_20240101.tar.gz").unwrap(),
        "GeoLite2-City_20240101.tar.gz"
    );

    for name in [
        "../GeoLite2-City.tar.gz",
        "../../etc/passwd.tar.gz",
        "/etc/GeoLite2-City.tar.gz",
        "sub/GeoLite2-City.tar.gz",
        "..",
        ".tar.gz",
        ".hidden.tar.gz",
        "GeoLite2-City.zip",
        "",
    ] {
        assert!(sanitize_archive_filename(name).is_err(), "{name:?}");
    }
}

#[test]
fn test_validate_download_url() {
    assert!(validate_download_url("https://download.maxmind.com/x", false, ALLOW_HTTP_VAR).is_ok());
    assert!(validate_download_url("http://localhost:1234/x", false, ALLOW_HTTP_VAR).is_ok());
    assert!(validate_download_url("http://127.0.0.1:1234/x", false, ALLOW_HTTP_VAR).is_ok());
    assert!(validate_download_url("http://[::1]:1234/x", false, ALLOW_HTTP_VAR).is_ok());

    assert!(validate_download_url("http://download.maxmind.com/x", false, ALLOW_HTTP_VAR).is_err());
    assert!(validate_download_url("http://localhost.evil.com/x", false, ALLOW_HTTP_VAR).is_err());
    assert!(validate_download_url("ftp://download.maxmind.com/x", false, ALLOW_HTTP_VAR).is_err());
    assert!(validate_download_url("nonsense", false, ALLOW_HTTP_VAR).is_err());
}

#[test]
fn test_validate_download_url_names_the_given_variable() {
    for var in [ALLOW_HTTP_VAR, "OTHER_ALLOW_HTTP"] {
        let err = validate_download_url("http://download.maxmind.com/x", false, var).unwrap_err();

        assert_eq!(
            err.to_string(),
            format!("insecure URL scheme \"http\", use https or set {var}=true")
        );
    }
}

#[test]
fn test_validate_download_url_allow_http() {
    assert!(validate_download_url("http://mirror.internal:8080/x", true, ALLOW_HTTP_VAR).is_ok());
    assert!(validate_download_url("https://download.maxmind.com/x", true, ALLOW_HTTP_VAR).is_ok());

    // Only plain http is unlocked, not other schemes
    assert!(validate_download_url("ftp://mirror.internal/x", true, ALLOW_HTTP_VAR).is_err());
    assert!(validate_download_url("nonsense", true, ALLOW_HTTP_VAR).is_err());
}

#[tokio::test]
async fn test_download_with_basic_auth() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/db"))
        .and(basic_auth(ACCOUNT_ID, LICENSE_KEY))
        .respond_with(common::archive_response(DIR_NAME, b"archive".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();

    let filename = download(&server, &dir).await.unwrap();

    assert_eq!(filename, format!("{DIR_NAME}.tar.gz"));
    assert_eq!(
        std::fs::read(dir.path().join(&filename)).unwrap(),
        b"archive"
    );
}

#[tokio::test]
async fn test_download_quoted_filename() {
    let server = server_with(
        ResponseTemplate::new(200)
            .insert_header(
                "content-disposition",
                format!("attachment; filename=\"{DIR_NAME}.tar.gz\"").as_str(),
            )
            .set_body_bytes(b"archive".to_vec()),
    )
    .await;
    let dir = TempDir::new().unwrap();

    assert_eq!(
        download(&server, &dir).await.unwrap(),
        format!("{DIR_NAME}.tar.gz")
    );
}

#[tokio::test]
async fn test_download_bad_status() {
    let server = server_with(ResponseTemplate::new(401)).await;
    let dir = TempDir::new().unwrap();

    let err = download(&server, &dir).await.unwrap_err();

    assert!(err.to_string().contains("401"), "{err}");
    assert!(common::dir_names(dir.path()).is_empty());
}

#[tokio::test]
async fn test_download_missing_content_disposition() {
    let server = server_with(ResponseTemplate::new(200).set_body_bytes(b"x".to_vec())).await;
    let dir = TempDir::new().unwrap();

    assert!(download(&server, &dir).await.is_err());
    assert!(common::dir_names(dir.path()).is_empty());
}

#[tokio::test]
async fn test_download_rejects_path_traversal() {
    let server = server_with(
        ResponseTemplate::new(200)
            .insert_header(
                "content-disposition",
                "attachment; filename=../escape.tar.gz",
            )
            .set_body_bytes(b"x".to_vec()),
    )
    .await;
    let root = TempDir::new().unwrap();
    let dir = root.path().join("db");
    std::fs::create_dir(&dir).unwrap();

    let result = download_with_basic_auth(
        &format!("{}/db", server.uri()),
        false,
        ALLOW_HTTP_VAR,
        &dir,
        Some(&dir),
        "a",
        Some("b"),
    )
    .await;

    assert!(result.is_err());
    assert_eq!(common::dir_names(root.path()), vec!["db"]);
    assert!(common::dir_names(&dir).is_empty());
}

#[tokio::test]
async fn test_download_rejects_insecure_url() {
    let dir = TempDir::new().unwrap();
    let result = download_with_basic_auth(
        "http://download.example.com/db",
        false,
        ALLOW_HTTP_VAR,
        dir.path(),
        Some(dir.path()),
        "a",
        Some("b"),
    )
    .await;

    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP"),
        "{err}"
    );
}

#[tokio::test]
async fn test_download_already_downloaded() {
    let server = server_with(common::archive_response(DIR_NAME, b"archive".to_vec())).await;
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(DIR_NAME)).unwrap();

    let err = download(&server, &dir).await.unwrap_err();

    assert!(err.downcast_ref::<AlreadyDownloaded>().is_some(), "{err}");
    assert_eq!(common::dir_names(dir.path()), vec![DIR_NAME]);
}

#[tokio::test]
async fn test_download_without_extracted_dir_ignores_existing() {
    let server = server_with(common::archive_response(DIR_NAME, b"archive".to_vec())).await;
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(DIR_NAME)).unwrap();

    let filename = download_with_basic_auth(
        &format!("{}/db", server.uri()),
        false,
        ALLOW_HTTP_VAR,
        dir.path(),
        None,
        ACCOUNT_ID,
        Some(LICENSE_KEY),
    )
    .await
    .unwrap();

    assert_eq!(filename, format!("{DIR_NAME}.tar.gz"));
}

#[tokio::test]
async fn test_extract_db() {
    let dir = TempDir::new().unwrap();
    let archive = format!("{DIR_NAME}.tar.gz");
    std::fs::write(
        dir.path().join(&archive),
        common::make_archive(DIR_NAME, CITY_VARIANT, b"mmdb-bytes"),
    )
    .unwrap();

    extract_db(dir.path(), &archive).await.unwrap();

    // Only the .mmdb file is extracted and the archive is removed
    assert_eq!(common::dir_names(dir.path()), vec![DIR_NAME]);
    assert_eq!(
        common::dir_names(&dir.path().join(DIR_NAME)),
        vec![format!("{CITY_VARIANT}.mmdb")]
    );
}

#[tokio::test]
async fn test_extract_db_with_dot_slash_prefix() {
    let dir = TempDir::new().unwrap();
    let archive = format!("{DIR_NAME}.tar.gz");
    std::fs::write(
        dir.path().join(&archive),
        common::raw_archive(&[(&format!("./{DIR_NAME}/{CITY_VARIANT}.mmdb"), b"mmdb-bytes")]),
    )
    .unwrap();

    extract_db(dir.path(), &archive).await.unwrap();

    assert_eq!(
        std::fs::read(
            dir.path()
                .join(DIR_NAME)
                .join(format!("{CITY_VARIANT}.mmdb"))
        )
        .unwrap(),
        b"mmdb-bytes"
    );
}

#[tokio::test]
async fn test_extract_db_corrupt_archive() {
    let dir = TempDir::new().unwrap();
    let archive = format!("{DIR_NAME}.tar.gz");
    std::fs::write(dir.path().join(&archive), b"not a tarball").unwrap();

    assert!(extract_db(dir.path(), &archive).await.is_err());
}

#[tokio::test]
async fn test_extract_db_rejects_path_traversal() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let archive = format!("{DIR_NAME}.tar.gz");
    std::fs::write(
        target.join(&archive),
        common::raw_archive(&[("../escaped.mmdb", b"evil")]),
    )
    .unwrap();

    let err = extract_db(&target, &archive).await.unwrap_err();

    assert!(err.to_string().contains("unsafe path"), "{err}");
    assert!(!dir.path().join("escaped.mmdb").exists());
}

#[tokio::test]
async fn test_extract_db_rejects_absolute_path() {
    let dir = TempDir::new().unwrap();
    let archive = format!("{DIR_NAME}.tar.gz");
    let outside = dir.path().join("absolute.mmdb");
    std::fs::write(
        dir.path().join(&archive),
        common::raw_archive(&[(outside.to_str().unwrap(), b"evil")]),
    )
    .unwrap();

    assert!(extract_db(dir.path(), &archive).await.is_err());
    assert!(!outside.exists());
}

#[tokio::test]
async fn test_extract_db_without_mmdb_fails() {
    let dir = TempDir::new().unwrap();
    let archive = format!("{DIR_NAME}.tar.gz");
    std::fs::write(
        dir.path().join(&archive),
        common::raw_archive(&[(&format!("{DIR_NAME}/LICENSE.txt"), b"license")]),
    )
    .unwrap();

    let err = extract_db(dir.path(), &archive).await.unwrap_err();

    assert!(err.to_string().contains("no .mmdb file"), "{err}");
}
