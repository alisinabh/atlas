mod common;

use atlas_rs::BoxError;
use atlas_rs::config::{Config, Ip2LocationConfig};
use atlas_rs::database::Database;
use atlas_rs::db_refresher::{UpdatableDB, start_db_update_daemon};
use atlas_rs::engine::LookupType;
use atlas_rs::source::{Fetched, Ip2LocationSource, MAX_DATABASE_BYTES, Source};
use common::{
    CITY_BUILD_EPOCH, CITY_VARIANT, IP2LOCATION_TOKEN as TOKEN, bin, city_mmdb, dir_names,
    ip2location_archive, ip2location_config, mmdb_built_at, zip_archive,
};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CODE: &str = "DB11LITEMMDB";
/// `CODE` and the build date of `city_mmdb()`
const VERSION_DIR: &str = "DB11LITEMMDB_20240108";
const DB_FILE: &str = "DB11LITEMMDB.mmdb";
/// Holds the time at which the server was last asked, next to the database
const CHECK_FILE: &str = "last-check";
/// A name as the archive may give it, it is not the one the database is stored under
const ARCHIVE_DB_NAME: &str = "IP2LOCATION-LITE-DB11.MMDB";
const DAY_SECS: u64 = 24 * 60 * 60;
const DAY: Duration = Duration::from_secs(DAY_SECS);

/// The build date of the BIN files of these tests, 2024-03-15, and midnight UTC of that day
const BIN_DATE: (u8, u8, u8) = (24, 3, 15);
const BIN_BUILD_EPOCH: u64 = 1_710_460_800;

/// Answers the download of the package `code` with `response`, to the test token only
async fn server_for(
    code: &str,
    response: impl wiremock::Respond + 'static,
    expected_calls: u64,
) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/download"))
        .and(query_param("token", TOKEN))
        .and(query_param("file", code))
        .respond_with(response)
        .expect(expected_calls)
        .mount(&server)
        .await;
    server
}

async fn server_with(
    response: impl wiremock::Respond + 'static,
    expected_calls: u64,
) -> MockServer {
    server_for(CODE, response, expected_calls).await
}

fn archive_response(archive: Vec<u8>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(archive, "application/zip")
}

/// The archive of a package whose database is `city_mmdb()`
fn city_archive() -> Vec<u8> {
    ip2location_archive(ARCHIVE_DB_NAME, &city_mmdb())
}

fn source(server: &MockServer) -> Source {
    common::ip2location_source(CODE, &server.uri())
}

fn source_of(config: Ip2LocationConfig) -> Source {
    Source::Ip2Location(Ip2LocationSource::new(config))
}

fn path_str(dir: &TempDir) -> &str {
    dir.path().to_str().unwrap()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A `DB_PATH` that holds the database of `code`, built `age_secs` ago
fn installed(code: &str, age_secs: u64) -> TempDir {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(format!("{code}_20000101"));
    let build_epoch = u32::try_from(now() - age_secs).unwrap();

    std::fs::create_dir(&version_dir).unwrap();
    std::fs::write(
        version_dir.join(format!("{code}.mmdb")),
        mmdb_built_at(&city_mmdb(), build_epoch),
    )
    .unwrap();

    dir
}

fn san_diego_lookup(db: &Database) -> Option<String> {
    let mut results = Vec::new();
    db.current().engine.write_results(
        LookupType::City,
        &["214.78.120.1".parse().unwrap()],
        &mut results,
    );
    let results: serde_json::Value = serde_json::from_slice(&results).unwrap();

    results["214.78.120.1"]["city"]["names"]["en"]
        .as_str()
        .map(str::to_string)
}

/// The message of an error. Neither it nor an error nested in it may give the token away,
/// printed either way. No `reqwest` error is among them: it names URLs.
fn message(error: &BoxError) -> String {
    let mut nested: Option<&(dyn std::error::Error + 'static)> = Some(error.as_ref());

    while let Some(error) = nested {
        assert!(!error.is::<reqwest::Error>(), "{error:?}");
        for text in [
            error.to_string(),
            format!("{error:?}"),
            format!("{error:#?}"),
        ] {
            assert!(!text.contains(TOKEN), "{text}");
        }
        nested = error.source();
    }

    error.to_string()
}

/// Lets `duration` pass on the clock that the time between two fetch attempts is measured on.
/// The clock runs on afterwards: a paused one would end the timeouts of a request at once.
async fn skip(duration: Duration) {
    tokio::time::pause();
    tokio::time::advance(duration).await;
    tokio::time::resume();
}

/// Fetches from `source` into a staging directory below a directory of installed versions, the
/// way the lifecycle lays them out
async fn fetch(source: &Source) -> (Result<Option<Fetched>, BoxError>, TempDir) {
    let versions = TempDir::new().unwrap();
    let staging = versions.path().join(".staging");
    std::fs::create_dir(&staging).unwrap();

    let fetched = source.fetch(&staging, Some(versions.path())).await;

    (fetched, versions)
}

/// The message of the error that fetching `CODE` ends with when the server answers `response`.
/// Nothing may be staged as a version then.
async fn fetch_error(response: ResponseTemplate) -> String {
    let server = server_with(response, 1).await;
    let (fetched, versions) = fetch(&source(&server)).await;

    let message = message(&fetched.unwrap_err());

    assert_eq!(dir_names(versions.path()), vec![".staging"], "{message}");
    for name in dir_names(&versions.path().join(".staging")) {
        assert!(!name.starts_with(CODE), "{name}: {message}");
    }

    message
}

#[test]
fn test_names_and_paths() {
    for (code, name, db_file, min_age_days) in [
        ("DB11LITEMMDB", "DB11LITEMMDB", "DB11LITEMMDB.mmdb", 13),
        ("DB1LITEMMDB", "DB1LITEMMDB", "DB1LITEMMDB.mmdb", 13),
        ("DBASNLITEMMDB", "DBASNLITEMMDB", "DBASNLITEMMDB.mmdb", 13),
        // A code is upper case, however it is written
        ("db9litemmdb", "DB9LITEMMDB", "DB9LITEMMDB.mmdb", 13),
        ("Db11LiteMmdb", "DB11LITEMMDB", "DB11LITEMMDB.mmdb", 13),
        // IP2Proxy LITE is refreshed daily, and commercial packages have their own schedules
        ("PX11LITEMMDB", "PX11LITEMMDB", "PX11LITEMMDB.mmdb", 0),
        ("DB26MMDB", "DB26MMDB", "DB26MMDB.mmdb", 0),
        // A BIN package is stored as a `.bin` file
        ("DB11LITEBIN", "DB11LITEBIN", "DB11LITEBIN.bin", 13),
        (
            "DB11LITEBINIPV6",
            "DB11LITEBINIPV6",
            "DB11LITEBINIPV6.bin",
            13,
        ),
        ("px11litebin", "PX11LITEBIN", "PX11LITEBIN.bin", 0),
        ("DB26BIN", "DB26BIN", "DB26BIN.bin", 0),
    ] {
        let source = source_of(Ip2LocationConfig {
            code: code.to_string(),
            ..Ip2LocationConfig::default()
        });

        assert_eq!(source.name(), name);
        assert_eq!(
            source.db_file(Path::new("/db/version")),
            Path::new("/db/version").join(db_file)
        );
        assert_eq!(source.min_age_secs(), min_age_days * DAY_SECS, "{code}");
        assert_eq!(source.min_fetch_interval_secs(), DAY_SECS, "{code}");
    }

    // The update interval is all that holds a MaxMind update back
    let maxmind = common::source(CITY_VARIANT, "http://127.0.0.1:1");

    assert_eq!(maxmind.min_age_secs(), 0);
    assert_eq!(maxmind.min_fetch_interval_secs(), 0);
}

#[test]
fn test_debug_redacts_the_token() {
    let source = source_of(Ip2LocationConfig {
        token: Some("super-secret".to_string()),
        ..Ip2LocationConfig::default()
    });

    let debug = format!("{source:?}");

    assert!(debug.contains(CODE), "{debug}");
    assert!(!debug.contains("super-secret"), "{debug}");
}

#[tokio::test]
async fn test_database_debug_redacts_the_token() {
    let dir = installed(CODE, 0);
    let source = source_of(Ip2LocationConfig {
        token: Some("super-secret".to_string()),
        ..ip2location_config(CODE, "http://127.0.0.1:1")
    });

    let db = Database::init(source, path_str(&dir), false).await.unwrap();
    let debug = format!("{db:?}");

    assert!(debug.contains(CODE), "{debug}");
    assert!(!debug.contains("super-secret"), "{debug}");
    assert!(!debug.contains("token="), "{debug}");
}

/// From the environment to the request: the code names the source and fills the URL together
/// with the token
#[tokio::test]
async fn test_source_from_config() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/mirror/DB1LITEMMDB.zip"))
        .and(query_param("key", TOKEN))
        .respond_with(archive_response(city_archive()))
        .expect(1)
        .mount(&server)
        .await;
    let url = format!("{}/mirror/{{CODE}}.zip?key={{TOKEN}}", server.uri());
    let config = Config::from_lookup(|key| match key {
        "DB_PROVIDER" => Some("ip2location".to_string()),
        "IP2LOCATION_DB_CODE" => Some("DB1LITEMMDB".to_string()),
        "IP2LOCATION_DB_DOWNLOAD_URL" => Some(url.clone()),
        "IP2LOCATION_TOKEN" => Some(TOKEN.to_string()),
        _ => None,
    })
    .unwrap();

    let source = Source::from(config.provider);

    assert_eq!(source.name(), "DB1LITEMMDB");

    let (fetched, _versions) = fetch(&source).await;

    assert_eq!(
        fetched.unwrap().unwrap().version_dir,
        "DB1LITEMMDB_20240108"
    );
}

/// A token is one query value whatever it holds
#[tokio::test]
async fn test_fetch_encodes_the_token() {
    const ODD_TOKEN: &str = "a b&file=DB26/c?d#e%f+g\u{e9}";

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/download"))
        .and(query_param("token", ODD_TOKEN))
        .and(query_param("file", CODE))
        .respond_with(archive_response(city_archive()))
        .expect(1)
        .mount(&server)
        .await;
    let source = source_of(Ip2LocationConfig {
        token: Some(ODD_TOKEN.to_string()),
        ..ip2location_config(CODE, &server.uri())
    });

    let (fetched, _versions) = fetch(&source).await;

    assert_eq!(fetched.unwrap().unwrap().version_dir, VERSION_DIR);
}

#[tokio::test]
async fn test_fetch_leaves_the_version_dir_in_staging() {
    let server = server_with(archive_response(city_archive()), 1).await;
    let source = source(&server);

    let (fetched, versions) = fetch(&source).await;
    let fetched = fetched.unwrap().unwrap();
    let staging = versions.path().join(".staging");

    assert_eq!(fetched.version_dir, VERSION_DIR);
    assert_eq!(fetched.db_file, staging.join(VERSION_DIR).join(DB_FILE));
    assert_eq!(fetched.db_file, source.db_file(&staging.join(VERSION_DIR)));
    assert_eq!(std::fs::read(&fetched.db_file).unwrap(), city_mmdb());
    // The archive and the other files in it are gone, and installing is not up to the source
    assert_eq!(dir_names(&staging), vec![VERSION_DIR]);
    assert_eq!(
        dir_names(&staging.join(VERSION_DIR)),
        vec![DB_FILE, CHECK_FILE]
    );
    assert_eq!(dir_names(versions.path()), vec![".staging"]);
}

/// The database is found by its extension, wherever it is in the archive
#[tokio::test]
async fn test_fetch_finds_the_database_file() {
    for db_name in [
        "x.mmdb",
        "X.MMDB",
        "x.Mmdb",
        "./x.mmdb",
        "IP2LOCATION-LITE-DB11/IP2LOCATION-LITE-DB11.MMDB",
        "a/b/c/x.y.mmdb",
        "name with spaces.mmdb",
    ] {
        let archive = zip_archive(&[
            ("mmdb", b"not a database"),
            ("x.mmdb.txt", b"not a database"),
            ("mmdb/readme.txt", b"not a database"),
            (db_name, &city_mmdb()),
            ("x.csv", b"not a database"),
        ]);
        let server = server_with(archive_response(archive), 1).await;

        let (fetched, _versions) = fetch(&source(&server)).await;
        let fetched = fetched.unwrap().unwrap();

        assert_eq!(fetched.version_dir, VERSION_DIR, "{db_name}");
        assert_eq!(std::fs::read(&fetched.db_file).unwrap(), city_mmdb());
    }
}

#[tokio::test]
async fn test_init_installs_and_serves_the_database() {
    let dir = TempDir::new().unwrap();
    let server = server_with(archive_response(city_archive()), 1).await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(db.name(), CODE);
    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    assert_eq!(db.current().build_epoch(), u64::from(CITY_BUILD_EPOCH));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert_eq!(
        dir_names(&dir.path().join(VERSION_DIR)),
        vec![DB_FILE, CHECK_FILE]
    );
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// The layout in `DB_PATH` is what a restart finds
#[tokio::test]
async fn test_init_loads_an_installed_database_without_a_request() {
    let dir = TempDir::new().unwrap();
    let server = server_with(archive_response(city_archive()), 1).await;

    for _ in 0..2 {
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// Failures are answered with status 200 and a text in place of the archive
#[tokio::test]
async fn test_fetch_reports_what_the_server_answered() {
    let long_page = format!(
        "<!DOCTYPE html>\n<html>\n  <head><title>503</title></head>\n  <body>{}</body></html>",
        "Service Unavailable. ".repeat(100)
    );

    for (body, answer) in [
        ("NO PERMISSION", "NO PERMISSION"),
        ("NO PERMISSION\r\n", "NO PERMISSION"),
        (
            "THIS FILE CAN ONLY BE DOWNLOADED 5 TIMES PER 24 HOURS.",
            "THIS FILE CAN ONLY BE DOWNLOADED 5 TIMES PER 24 HOURS.",
        ),
        (
            "<html>\n\t<body>\n\t\t<h1>Bad\u{7} Gateway</h1>\u{1b}[2J\n\t</body>\n</html>\n",
            "<html> <body> <h1>Bad Gateway</h1> [2J </body> </html>",
        ),
        ("", "nothing"),
        ("PK", "PK"),
        ("PK\u{5}\u{6}", "PK"),
    ] {
        let response = ResponseTemplate::new(200).set_body_raw(body, "text/html");

        assert_eq!(
            fetch_error(response).await,
            format!("The download server sent no archive, it answered: {answer}")
        );
    }

    let message =
        fetch_error(ResponseTemplate::new(200).set_body_raw(long_page, "text/html")).await;

    assert!(
        message.starts_with(
            "The download server sent no archive, it answered: \
             <!DOCTYPE html> <html> <head><title>503</title></head> <body>Service Unavailable. "
        ),
        "{message}"
    );
    assert!(message.len() < 300, "{message}");
}

/// A server that echoes the request does not get the token into the log
#[tokio::test]
async fn test_fetch_redacts_an_echoed_token() {
    let body = format!("<p>Not found: /download?token={TOKEN}&amp;file={CODE}</p>");

    assert_eq!(
        fetch_error(ResponseTemplate::new(200).set_body_string(body)).await,
        "The download server sent no archive, it answered: \
         <p>Not found: /download?token=<redacted>&amp;file=DB11LITEMMDB</p>"
    );
}

#[tokio::test]
async fn test_fetch_reports_a_bad_status() {
    for (status, message) in [
        (403, "Bad download response status code: 403 Forbidden"),
        // The answer of IP2Location to a package code that it does not know, such as DB9LITEMMDB
        (
            404,
            "Bad download response status code: 404 Not Found. The download server does not \
             know the package DB11LITEMMDB, check IP2LOCATION_DB_CODE",
        ),
        (
            500,
            "Bad download response status code: 500 Internal Server Error",
        ),
    ] {
        // Not even an archive is taken from such a response
        let response = ResponseTemplate::new(status).set_body_bytes(city_archive());

        assert_eq!(fetch_error(response).await, message);
    }
}

/// The storage host that the download is redirected to does not know the package codes: its
/// 404 is reported as it is
#[tokio::test]
async fn test_fetch_reports_a_404_of_the_storage_host_without_a_hint() {
    let server = server_with(
        ResponseTemplate::new(302).insert_header("location", "/storage/DB11.ZIP"),
        1,
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/storage/DB11.ZIP"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;

    let (fetched, _versions) = fetch(&source(&server)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "Bad download response status code: 404 Not Found"
    );
}

/// The download is redirected to a storage host, which is not told the token
#[tokio::test]
async fn test_fetch_follows_a_redirect() {
    let server = server_with(
        ResponseTemplate::new(302).insert_header("location", "/storage/DB11.ZIP?signature=abc"),
        1,
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/storage/DB11.ZIP"))
        .and(query_param("signature", "abc"))
        .respond_with(archive_response(city_archive()))
        .expect(1)
        .mount(&server)
        .await;

    let (fetched, _versions) = fetch(&source(&server)).await;

    assert_eq!(fetched.unwrap().unwrap().version_dir, VERSION_DIR);

    let requests = server.received_requests().await.unwrap();
    let storage_request = &requests[1];

    assert_eq!(storage_request.url.path(), "/storage/DB11.ZIP");
    assert!(!storage_request.url.as_str().contains(TOKEN));
    for (name, value) in &storage_request.headers {
        assert!(
            !value.to_str().unwrap().contains(TOKEN),
            "{name}: {value:?}"
        );
    }
    assert!(storage_request.headers.get("referer").is_none());
}

/// `reqwest` names the URL in its errors, also in the ones nested in them, and the URL holds the
/// token
#[tokio::test]
async fn test_fetch_errors_do_not_name_the_url() {
    // Redirected to itself until `reqwest` gives up
    let server = MockServer::start().await;
    let location = format!("/download?token={TOKEN}&file={CODE}");
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", location.as_str()))
        .mount(&server)
        .await;

    let (fetched, _versions) = fetch(&source(&server)).await;

    assert_eq!(message(&fetched.unwrap_err()), "error following redirect");

    // Redirected to a URL that cannot be requested, with the token in it
    for location in [
        format!("ftp://127.0.0.1:1/download?token={TOKEN}"),
        format!("http://[::1/download?token={TOKEN}"),
        format!("//{TOKEN}:x@:1/"),
    ] {
        let server = server_with(
            ResponseTemplate::new(302).insert_header("location", location.as_str()),
            1,
        )
        .await;

        let (fetched, _versions) = fetch(&source(&server)).await;
        let redirect_error = message(&fetched.unwrap_err());

        assert!(!redirect_error.is_empty());
    }

    // Nothing listens there
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let source = common::ip2location_source(CODE, &format!("http://127.0.0.1:{closed_port}"));

    let (fetched, _versions) = fetch(&source).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "error sending request: could not connect"
    );
}

/// The connect and the read timeout bound single steps, this one the whole download
#[tokio::test]
async fn test_fetch_limits_the_time_of_a_download() {
    let server = server_with(
        archive_response(city_archive()).set_delay(Duration::from_secs(30)),
        1,
    )
    .await;
    let source = Ip2LocationSource::new(ip2location_config(CODE, &server.uri()))
        .with_download_timeout(Duration::from_millis(200));
    let started = std::time::Instant::now();

    let (fetched, _versions) = fetch(&Source::Ip2Location(source)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "error sending request: timed out"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// Also once the placeholders are filled in, the URL must be one that the token may be sent to
#[tokio::test]
async fn test_fetch_rejects_an_insecure_url() {
    let source = common::ip2location_source(CODE, "http://download.example.com");

    let (fetched, _versions) = fetch(&source).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "insecure URL scheme \"http\", use https"
    );
}

#[tokio::test]
async fn test_fetch_rejects_an_archive_without_a_database_file() {
    for entries in [
        vec![("README_LITE.TXT", &b"readme"[..])],
        vec![("IP2LOCATION-LITE-DB11.CSV", &b"csv"[..])],
        vec![("x.mmdb.txt", &b"text"[..]), ("mmdb", &b"text"[..])],
        vec![("x.mmdb/readme.txt", &b"text"[..])],
    ] {
        let message = fetch_error(archive_response(zip_archive(&entries))).await;

        assert_eq!(message, "Failed to extract archive: no database file found");
    }
}

/// Only a regular file is a database, whatever a directory or a symbolic link is called
#[tokio::test]
async fn test_fetch_skips_entries_that_are_not_files() {
    let options = zip::write::SimpleFileOptions::default();
    let archive_with = |add_database: bool| {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer.add_directory("a.mmdb", options).unwrap();
        writer.add_directory("dir/b.MMDB/", options).unwrap();
        writer
            .add_symlink("c.mmdb", "/etc/passwd", options)
            .unwrap();
        writer.add_symlink("d.bin", "c.mmdb", options).unwrap();
        if add_database {
            writer.start_file("e.mmdb", options).unwrap();
            writer.write_all(&city_mmdb()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    };

    assert_eq!(
        fetch_error(archive_response(archive_with(false))).await,
        "Failed to extract archive: no database file found"
    );

    // They are not in the way of the one file either
    let server = server_with(archive_response(archive_with(true)), 1).await;

    let (fetched, _versions) = fetch(&source(&server)).await;
    let fetched = fetched.unwrap().unwrap();

    assert_eq!(std::fs::read(&fetched.db_file).unwrap(), city_mmdb());
    assert!(!fetched.db_file.is_symlink());
}

/// Which of them is the database is not for Atlas to guess
#[tokio::test]
async fn test_fetch_rejects_an_archive_with_two_database_files() {
    let mmdb = city_mmdb();

    for entries in [
        vec![("a.mmdb", &mmdb[..]), ("b.mmdb", &mmdb[..])],
        vec![("a.mmdb", &mmdb[..]), ("dir/a.mmdb", &mmdb[..])],
        vec![("a.MMDB", &mmdb[..]), ("a.BIN", &b"bin"[..])],
        vec![("../a.mmdb", &mmdb[..]), ("a.mmdb", &mmdb[..])],
    ] {
        let message = fetch_error(archive_response(zip_archive(&entries))).await;

        assert_eq!(
            message,
            "Failed to extract archive: more than one database file found"
        );
    }
}

/// The database is never written to the path that the archive gives, and an archive with such a
/// path is refused all the same
#[tokio::test]
async fn test_fetch_rejects_an_unsafe_entry_path() {
    let outside = TempDir::new().unwrap();
    let absolute = format!("{}/x.mmdb", outside.path().display());

    for db_name in [
        "../x.mmdb",
        "../../x.mmdb",
        "a/../../x.mmdb",
        "a/../x.mmdb",
        "/x.mmdb",
        &absolute,
        "..\\x.mmdb",
        "x\0.mmdb",
    ] {
        let archive = ip2location_archive(db_name, &city_mmdb());

        assert_eq!(
            fetch_error(archive_response(archive)).await,
            "Refusing to extract a database file with an unsafe path",
            "{db_name:?}"
        );
        assert!(dir_names(outside.path()).is_empty());
    }
}

/// The code says which format the package has, and with it the name the database is loaded from
#[tokio::test]
async fn test_fetch_rejects_a_database_file_of_another_format() {
    let archive = ip2location_archive("IP2LOCATION-LITE-DB11.BIN", &city_mmdb());

    assert_eq!(
        fetch_error(archive_response(archive)).await,
        "Failed to extract archive: its database file is a .BIN file, expected a .mmdb file"
    );
}

/// There is no engine for CSV files. Such a package is refused before it is downloaded,
/// because every start would download it again and downloads are limited per account.
#[tokio::test]
async fn test_csv_packages_are_refused_before_the_download() {
    for code in [
        "DB11LITE",
        "db11litecsv",
        "PX11LITE",
        "DB11LITEIPV6",
        "DB26",
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(archive_response(ip2location_archive(
                "x.BIN",
                &bin::db11(BIN_DATE).build(),
            )))
            .expect(0)
            .mount(&server)
            .await;
        let expected = format!(
            "Invalid IP2LOCATION_DB_CODE value: {:?}, \
             only MMDB and BIN packages can be served, such as DB11LITEMMDB or DB11LITEBIN",
            code.to_ascii_uppercase()
        );

        let (fetched, versions) = fetch(&common::ip2location_source(code, &server.uri())).await;

        assert_eq!(message(&fetched.unwrap_err()), expected);
        assert!(dir_names(&versions.path().join(".staging")).is_empty());

        let dir = TempDir::new().unwrap();
        let err = Database::init(
            common::ip2location_source(code, &server.uri()),
            path_str(&dir),
            false,
        )
        .await
        .unwrap_err();

        assert_eq!(message(&err), expected);
        assert!(dir_names(dir.path()).is_empty());
    }
}

/// A file system may not tell `db11litemmdb_20240108` from `DB11LITEMMDB_20240108`, while the
/// lifecycle does. So a code is only ever used in upper case, and it does not matter how it is
/// written from one start to the next.
#[tokio::test]
async fn test_the_code_is_used_in_upper_case() {
    let dir = TempDir::new().unwrap();
    let server = server_with(archive_response(city_archive()), 1).await;

    for code in ["db11litemmdb", "DB11LITEMMDB", "Db11LiteMmdb"] {
        let source = common::ip2location_source(code, &server.uri());

        assert_eq!(source.name(), CODE);

        let db = Database::init(source, path_str(&dir), false).await.unwrap();

        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
        assert_eq!(
            dir_names(&dir.path().join(VERSION_DIR)),
            vec![DB_FILE, CHECK_FILE]
        );
    }
}

/// A database from the future would sort above every real version and never be updated
#[tokio::test]
async fn test_fetch_rejects_a_build_time_in_the_future() {
    for (ahead_secs, is_accepted) in [
        (0, true),
        // Clocks differ
        (DAY_SECS / 2, true),
        (2 * DAY_SECS, false),
        (365 * DAY_SECS, false),
    ] {
        let build_epoch = u32::try_from(now() + ahead_secs).unwrap();
        let archive = ip2location_archive("x.mmdb", &mmdb_built_at(&city_mmdb(), build_epoch));
        let server = server_with(archive_response(archive), 1).await;

        let (fetched, versions) = fetch(&source(&server)).await;

        if is_accepted {
            assert!(fetched.unwrap().is_some(), "{ahead_secs}");
        } else {
            assert_eq!(
                message(&fetched.unwrap_err()),
                format!(
                    "Refusing a database that claims to be built in the future, at {build_epoch}"
                )
            );
            assert_eq!(
                dir_names(&versions.path().join(".staging")),
                vec!["extracted"]
            );
        }
    }
}

/// The bytes of the one entry of `archive` at `offset` of its header in front of the data and at
/// `central_offset` of its header in the directory
fn set_in_headers(archive: &mut [u8], offset: usize, central_offset: usize, value: &[u8]) {
    let central_header = archive
        .windows(4)
        .rposition(|window| window == b"PK\x01\x02")
        .unwrap();

    for field in [offset, central_header + central_offset] {
        archive[field..field + value.len()].copy_from_slice(value);
    }
}

/// What cannot be read is reported like every other archive that cannot be used
#[tokio::test]
async fn test_fetch_rejects_an_entry_it_cannot_read() {
    let single = zip_archive(&[("x.mmdb", &city_mmdb())]);

    // The first bit of the flags says that the entry is encrypted
    let mut encrypted = single.clone();
    set_in_headers(&mut encrypted, 6, 8, &1u16.to_le_bytes());

    assert_eq!(
        fetch_error(archive_response(encrypted)).await,
        "Failed to extract archive: unsupported Zip archive: Password required to decrypt file"
    );

    // Compression method 12 is bzip2, only deflate is built in
    let mut bzip2 = single.clone();
    set_in_headers(&mut bzip2, 8, 10, &12u16.to_le_bytes());

    let message = fetch_error(archive_response(bzip2)).await;

    assert!(
        message.starts_with("Failed to extract archive: ") && message.contains("ompression"),
        "{message}"
    );
}

/// `zip` reads the last entry of a name, so an archive could show one file and deliver another.
/// An archive with two entries of one name is not taken, whichever entries they are.
#[tokio::test]
async fn test_fetch_rejects_duplicate_entry_names() {
    let mmdb = city_mmdb();

    for (entries, from, to) in [
        (
            vec![("a.mmdb", &mmdb[..]), ("b.mmdb", &b"garbage"[..])],
            "b.mmdb",
            "a.mmdb",
        ),
        (
            vec![("b.mmdb", &b"garbage"[..]), ("a.mmdb", &mmdb[..])],
            "b.mmdb",
            "a.mmdb",
        ),
        (
            vec![("a.mmdb", &mmdb[..]), ("b.txt.", &b"readme"[..])],
            "b.txt.",
            "a.mmdb",
        ),
        (
            vec![
                ("a.mmdb", &mmdb[..]),
                ("1.txt", &b"readme"[..]),
                ("2.txt", &b"license"[..]),
            ],
            "2.txt",
            "1.txt",
        ),
    ] {
        let mut archive = zip_archive(&entries);
        let mut renamed_headers = 0;

        // In front of the data and in the directory
        for at in 0..archive.len() - from.len() {
            if archive[at..].starts_with(from.as_bytes()) {
                archive[at..at + to.len()].copy_from_slice(to.as_bytes());
                renamed_headers += 1;
            }
        }
        assert_eq!(renamed_headers, 2);

        assert_eq!(
            fetch_error(archive_response(archive)).await,
            "Failed to extract archive: two of its entries have the same name"
        );
    }
}

fn limited_source(server: &MockServer, max_database_bytes: u64) -> Source {
    let source = Ip2LocationSource::new(ip2location_config(CODE, &server.uri()));

    Source::Ip2Location(source.with_max_database_bytes(max_database_bytes))
}

/// A small archive can hold a file that fills the volume
#[tokio::test]
async fn test_fetch_limits_the_extracted_size() {
    const LIMIT: u64 = 4096;

    let archive = zip_archive(&[("x.mmdb", &vec![0; 1024 * 1024])]);
    assert!((archive.len() as u64) < LIMIT);

    let server = server_with(archive_response(archive), 1).await;

    let (fetched, versions) = fetch(&limited_source(&server, LIMIT)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "Refusing to extract a database file of more than 4096 bytes"
    );
    assert_eq!(
        dir_names(&versions.path().join(".staging")),
        vec!["download.zip", "extracted"]
    );
    assert!(dir_names(&versions.path().join(".staging/extracted")).is_empty());
}

/// The limit is on the size itself: a database of exactly that size is taken
#[tokio::test]
async fn test_fetch_size_limit_is_inclusive() {
    let size = city_mmdb().len() as u64;

    for (limit, fits) in [(size, true), (size - 1, false)] {
        let server = server_with(archive_response(city_archive()), 1).await;

        let (fetched, _versions) = fetch(&limited_source(&server, limit)).await;

        assert_eq!(fetched.is_ok(), fits, "{limit}");
    }
}

/// The size in the header of an entry is what the archive claims. The database is not taken for
/// smaller than it is.
#[tokio::test]
async fn test_fetch_does_not_trust_the_declared_size() {
    const LIMIT: u64 = 4096;

    let mut archive = zip_archive(&[("x.mmdb", &vec![0; 1024 * 1024])]);
    assert_eq!(archive[22..26], 1_048_576u32.to_le_bytes());

    // The uncompressed size
    set_in_headers(&mut archive, 22, 24, &16u32.to_le_bytes());

    let server = server_with(archive_response(archive), 1).await;

    let (fetched, versions) = fetch(&limited_source(&server, LIMIT)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "Failed to extract archive: File is larger than its declared uncompressed size"
    );

    let extracted = versions.path().join(".staging/extracted/DB11LITEMMDB.mmdb");

    assert!(std::fs::metadata(extracted).unwrap().len() <= LIMIT);
}

/// Counted while the archive arrives: in what is read to tell an archive from a message, and in
/// what follows
#[tokio::test]
async fn test_fetch_limits_the_archive_size() {
    for limit in [4096, 512 * 1024] {
        // Noise (xorshift) does not compress, so the archive is larger than its limit
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let noise: Vec<u8> = (0..2 * limit)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        let archive = zip_archive(&[("x.mmdb", &noise)]);
        assert!(archive.len() as u64 > limit);

        let server = server_with(archive_response(archive), 1).await;

        let (fetched, versions) = fetch(&limited_source(&server, limit)).await;

        assert_eq!(
            message(&fetched.unwrap_err()),
            format!("Refusing to download an archive of more than {limit} bytes")
        );

        let saved = versions.path().join(".staging/download.zip");

        assert!(std::fs::metadata(saved).unwrap().len() <= limit);
    }
}

#[test]
fn test_the_size_limit_fits_a_commercial_package() {
    const GIB: u64 = 1024 * 1024 * 1024;

    assert!((8 * GIB..=64 * GIB).contains(&MAX_DATABASE_BYTES));
}

#[tokio::test]
async fn test_fetch_rejects_a_corrupt_archive() {
    let archive = city_archive();
    let single = zip_archive(&[("x.mmdb", &city_mmdb())]);

    // The end of an archive holds its directory
    for truncated in [
        &archive[..archive.len() - 1],
        &archive[..archive.len() / 2],
        &archive[..64],
        b"PK\x03\x04",
        b"PK\x03\x04 and then something else",
    ] {
        let message = fetch_error(archive_response(truncated.to_vec())).await;

        assert!(
            message.starts_with("Failed to read archive: invalid Zip archive: "),
            "{message}"
        );
    }

    // The data of the database is damaged, its directory entry is not
    let mut damaged = single.clone();
    let data = 30 + "x.mmdb".len();
    for byte in &mut damaged[data + 200..data + 300] {
        *byte = !*byte;
    }

    let message = fetch_error(archive_response(damaged)).await;

    assert!(
        message.starts_with("Failed to extract archive: "),
        "{message}"
    );

    // The data is intact and not what its checksum says
    let mut other_checksum = single.clone();
    set_in_headers(&mut other_checksum, 14, 16, &[0xde, 0xad, 0xbe, 0xef]);

    assert_eq!(
        fetch_error(archive_response(other_checksum)).await,
        "Failed to extract archive: Invalid checksum"
    );

    // The archive is fine, the database in it is not one
    let server = server_with(
        archive_response(ip2location_archive("x.mmdb", b"garbage")),
        1,
    )
    .await;

    let (fetched, _versions) = fetch(&source(&server)).await;
    let err = fetched.unwrap_err();

    assert!(err.is::<maxminddb::MaxMindDbError>(), "{err:?}");
}

/// A source can be built without `Config`, which checks the code
#[tokio::test]
async fn test_fetch_rejects_an_invalid_code() {
    let outside = TempDir::new().unwrap();

    for code in ["../x", "a/b", "", ".", "..", "DB11 LITE"] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(archive_response(city_archive()))
            .expect(0)
            .mount(&server)
            .await;
        let staging = outside.path().join("db").join(".staging");
        std::fs::create_dir_all(&staging).unwrap();

        let err = common::ip2location_source(code, &server.uri())
            .fetch(&staging, None)
            .await
            .unwrap_err();

        assert_eq!(
            message(&err),
            format!(
                "Invalid IP2LOCATION_DB_CODE value: {:?}, \
                 a package code has letters and digits only",
                code.to_ascii_uppercase()
            )
        );
        assert!(dir_names(&staging).is_empty());
        assert_eq!(dir_names(outside.path()), vec!["db"]);
    }
}

#[tokio::test]
async fn test_fetch_of_an_installed_version() {
    let server = server_with(archive_response(city_archive()), 2).await;
    let source = source(&server);
    let versions = TempDir::new().unwrap();
    let staging = versions.path().join(".staging");
    std::fs::create_dir(&staging).unwrap();
    std::fs::create_dir(versions.path().join(VERSION_DIR)).unwrap();

    let fetched = source.fetch(&staging, Some(versions.path())).await.unwrap();

    // The download is discarded. The installed version is only told that the server was asked.
    assert!(fetched.is_none());
    assert!(dir_names(&staging).is_empty());
    assert_eq!(
        dir_names(&versions.path().join(VERSION_DIR)),
        vec![CHECK_FILE]
    );

    // Without the installed versions there is nothing to compare with
    let fetched = source.fetch(&staging, None).await.unwrap().unwrap();

    assert_eq!(fetched.version_dir, VERSION_DIR);
    assert!(fetched.db_file.is_file());
}

/// The version is only known once the archive is downloaded, so every check downloads it
#[tokio::test]
async fn test_update_of_an_unchanged_version_is_a_noop() {
    let dir = TempDir::new().unwrap();
    let server = server_with(archive_response(city_archive()), 3).await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let installed = db.current();
    std::fs::write(dir.path().join(VERSION_DIR).join("marker"), b"kept").unwrap();

    for _ in 0..2 {
        skip(DAY).await;
        db.update_db(0).await.unwrap();

        // Not swapped, not installed a second time, and nothing is left of the download
        assert!(std::sync::Arc::ptr_eq(&db.current(), &installed));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
        assert_eq!(
            dir_names(&dir.path().join(VERSION_DIR)),
            vec![DB_FILE, CHECK_FILE, "marker"]
        );
    }

    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

#[tokio::test]
async fn test_update_installs_a_newer_build() {
    const NEWER_BUILD_EPOCH: u32 = CITY_BUILD_EPOCH + 30 * 24 * 60 * 60;
    const NEWER_DIR: &str = "DB11LITEMMDB_20240207";

    for remove_old_versions in [false, true] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/download"))
            .respond_with(archive_response(city_archive()))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/download"))
            .respond_with(archive_response(ip2location_archive(
                ARCHIVE_DB_NAME,
                &mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH),
            )))
            .expect(1)
            .mount(&server)
            .await;

        let db = Database::init(source(&server), path_str(&dir), remove_old_versions)
            .await
            .unwrap();

        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));

        skip(DAY).await;
        db.update_db(0).await.unwrap();

        assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
        assert_eq!(db.current().build_epoch(), u64::from(NEWER_BUILD_EPOCH));
        assert_eq!(dir_names(dir.path()), vec![NEWER_DIR]);
        assert_eq!(
            dir_names(&dir.path().join(NEWER_DIR)),
            vec![DB_FILE, CHECK_FILE]
        );
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// A failed update keeps the database, and nothing of the download
#[tokio::test]
async fn test_update_keeps_the_database_when_the_download_fails() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let before = dir_names(dir.path());
    let server = server_with(
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        2,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    for _ in 0..2 {
        let err = db.update_db(0).await.unwrap_err();

        assert_eq!(
            message(&err),
            "The download server sent no archive, it answered: NO PERMISSION"
        );
        assert_eq!(dir_names(dir.path()), before);
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));

        skip(DAY).await;
    }
}

/// Every check is a download of the whole archive, and downloads are limited per account. So an
/// update asks the server once a day at most, however short the update interval is.
#[tokio::test]
async fn test_update_fetches_once_a_day_at_most() {
    const HOUR: Duration = Duration::from_secs(60 * 60);

    // Old enough for a successor to be out, and the server still has the same build
    let dir = TempDir::new().unwrap();
    let server = server_with(archive_response(city_archive()), 3).await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let requests = async || server.received_requests().await.unwrap().len();

    // What startup downloaded is not downloaded again by the first update
    assert_eq!(requests().await, 1);

    for hour in 1..=48 {
        skip(HOUR).await;
        db.update_db(60 * 60).await.unwrap();

        assert_eq!(requests().await, 1 + hour / 24, "{hour}");
    }

    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
}

/// A database whose directory does not say when the server was last asked, as one that was put
/// there by hand, is checked by the first update
#[tokio::test]
async fn test_update_fetches_once_a_day_at_most_after_a_restart() {
    const HOUR: Duration = Duration::from_secs(60 * 60);

    let dir = installed(CODE, 14 * DAY_SECS);
    let newer = mmdb_built_at(&city_mmdb(), CITY_BUILD_EPOCH);
    let server = server_with(archive_response(ip2location_archive("x.mmdb", &newer)), 1).await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    for _ in 0..23 {
        db.update_db(60 * 60).await.unwrap();
        skip(HOUR).await;
    }

    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// The time that the `last-check` file of a version directory holds
fn check_time(version_dir: &Path) -> Option<u64> {
    std::fs::read_to_string(version_dir.join(CHECK_FILE))
        .ok()?
        .strip_prefix("checked-at: ")?
        .strip_suffix('\n')?
        .parse()
        .ok()
}

fn set_check_time(version_dir: &Path, checked_at: u64) {
    std::fs::write(
        version_dir.join(CHECK_FILE),
        format!("checked-at: {checked_at}\n"),
    )
    .unwrap();
}

/// The version directory of `installed(CODE, ...)`
const INSTALLED_DIR: &str = "DB11LITEMMDB_20000101";

/// A restart is no reason to download the archive again: the time of the last check is stored
/// with the database, and the day between two checks is counted from it
#[tokio::test]
async fn test_restart_does_not_ask_the_server_again_within_a_day() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let server = server_with(archive_response(city_archive()), 1).await;
    let started = now();

    // A fresh install stores the time of its download
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    drop(db);

    let checked_at = check_time(&version_dir).unwrap();

    assert!((started..=now()).contains(&checked_at), "{checked_at}");

    for remove_old_versions in [false, true, false] {
        let db = Database::init(source(&server), path_str(&dir), remove_old_versions)
            .await
            .unwrap();

        for _ in 0..2 {
            db.update_db(0).await.unwrap();
        }

        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        // Nothing was asked, so the time is the one of the download
        assert_eq!(check_time(&version_dir), Some(checked_at));
        assert_eq!(dir_names(&version_dir), vec![DB_FILE, CHECK_FILE]);
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// The rest of the day is waited for after a restart, and not a whole day
#[tokio::test]
async fn test_restart_asks_the_server_once_the_day_is_over() {
    const HOUR: Duration = Duration::from_secs(60 * 60);

    let dir = installed(CODE, 30 * DAY_SECS);
    let server = server_with(archive_response(city_archive()), 1).await;
    let requests = async || server.received_requests().await.unwrap().len();

    // Asked 22 hours ago, by a process that is gone
    set_check_time(&dir.path().join(INSTALLED_DIR), now() - 22 * 60 * 60);
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    db.update_db(0).await.unwrap();
    skip(HOUR).await;
    db.update_db(0).await.unwrap();

    assert_eq!(requests().await, 0);

    skip(HOUR).await;
    let asked = now();
    db.update_db(0).await.unwrap();

    // The newer build is installed, and it says when the server was asked for it
    assert_eq!(requests().await, 1);
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert!(check_time(&dir.path().join(VERSION_DIR)).unwrap() >= asked);
    drop(db);

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap();

    assert_eq!(requests().await, 1);
}

/// A day ago or more is no reason to wait, whatever the clock of the last process was
#[tokio::test]
async fn test_restart_asks_the_server_after_a_day() {
    for age_secs in [DAY_SECS, DAY_SECS + 1, 400 * DAY_SECS] {
        let dir = installed(CODE, 30 * DAY_SECS);
        let server = server_with(archive_response(city_archive()), 1).await;

        set_check_time(&dir.path().join(INSTALLED_DIR), now() - age_secs);
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    }
}

/// A missing file is what every database that was installed before has. A file that was not
/// written here, or a time ahead of the clock, says nothing either: such a time would hold the
/// updates back for as long as it is ahead. The server is asked, and the file is put right.
#[tokio::test]
async fn test_restart_asks_the_server_without_a_usable_check_time() {
    let future = format!("checked-at: {}\n", now() + 60 * 60);
    let far_future = format!("checked-at: {}\n", u64::MAX);

    for content in [
        None,
        Some(""),
        Some("garbage"),
        Some("checked-at: yesterday\n"),
        Some("checked-at: 12\n\n"),
        Some("etag: \"abc\"\n"),
        Some(future.as_str()),
        Some(far_future.as_str()),
    ] {
        let dir = installed(CODE, 30 * DAY_SECS);
        let version_dir = dir.path().join(INSTALLED_DIR);
        let server = server_with(
            ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
            1,
        )
        .await;

        if let Some(content) = content {
            std::fs::write(version_dir.join(CHECK_FILE), content).unwrap();
        }

        let started = now();
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        let err = db.update_db(0).await.unwrap_err();

        assert_eq!(
            message(&err),
            "The download server sent no archive, it answered: NO PERMISSION",
            "{content:?}"
        );

        let checked_at = check_time(&version_dir).unwrap();

        assert!(
            (started..=now()).contains(&checked_at),
            "{content:?}: {checked_at}"
        );
        assert_eq!(dir_names(&version_dir), vec![DB_FILE, CHECK_FILE]);
        drop(db);

        // A check that failed counts like any other: the server was asked
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// The time is stored before the request is sent. A download that ends the process, by using up
/// its memory for one, would otherwise be repeated by every restart.
#[tokio::test]
async fn test_check_time_is_stored_before_the_server_is_asked() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/download"))
        .respond_with({
            let (seen, version_dir) = (seen.clone(), version_dir.clone());

            move |_: &wiremock::Request| {
                *seen.lock().unwrap() = Some(check_time(&version_dir));
                ResponseTemplate::new(500)
            }
        })
        .expect(1)
        .mount(&server)
        .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(check_time(&version_dir), None);

    let started = now();
    db.update_db(0).await.unwrap_err();

    let seen = seen.lock().unwrap().unwrap().unwrap();

    assert!((started..=now()).contains(&seen), "{seen}");
    assert_eq!(check_time(&version_dir), Some(seen));
}

/// An attempt that does not get as far as a request is none that the account is charged for.
/// It is not stored, so a restart with the token asks the server at once.
#[tokio::test]
async fn test_attempt_without_a_request_stores_no_check_time() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let server = server_with(archive_response(city_archive()), 1).await;

    let db = Database::init(source_with_token(&server, None), path_str(&dir), false)
        .await
        .unwrap();
    let err = db.update_db(0).await.unwrap_err();

    assert_eq!(err.to_string(), "IP2LOCATION_TOKEN env var not set");
    assert_eq!(dir_names(&version_dir), vec![DB_FILE]);
    drop(db);

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
}

/// A time that cannot be stored is reported and nothing else: the update goes on, and so does
/// the next one after a restart
#[tokio::test]
async fn test_update_goes_on_when_the_check_time_cannot_be_stored() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let server = server_with(
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        2,
    )
    .await;

    // A directory is in the place of the file
    std::fs::create_dir(version_dir.join(CHECK_FILE)).unwrap();

    for _ in 0..2 {
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        let err = db.update_db(0).await.unwrap_err();

        assert_eq!(
            message(&err),
            "The download server sent no archive, it answered: NO PERMISSION"
        );
        // Within this process the day is still kept
        db.update_db(0).await.unwrap();

        assert_eq!(dir_names(&version_dir), vec![DB_FILE, CHECK_FILE]);
        assert!(version_dir.join(CHECK_FILE).is_dir());
    }
}

/// Nothing can be written into the version directory at all
#[cfg(unix)]
#[tokio::test]
async fn test_update_goes_on_in_a_read_only_version_dir() {
    use std::os::unix::fs::PermissionsExt;

    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let server = server_with(archive_response(city_archive()), 1).await;
    let set_mode = |mode| {
        std::fs::set_permissions(&version_dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    set_mode(0o555);

    // Root writes into any directory, so there is nothing to see as root
    let is_writable = std::fs::write(version_dir.join("probe"), b"").is_ok();
    if is_writable {
        std::fs::remove_file(version_dir.join("probe")).unwrap();
        eprintln!("SKIPPED: the directory is writable in spite of its mode, is this root?");
    }

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap();

    if !is_writable {
        assert_eq!(dir_names(&version_dir), vec![DB_FILE]);
    }

    // The newer build is installed all the same
    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));

    // What is left of the old version can be removed with the directory of the test
    if version_dir.exists() {
        set_mode(0o755);
    }
}

/// A link in the place of the file is not followed, wherever it leads: the server is asked, and
/// the link is replaced by the file
#[cfg(unix)]
#[tokio::test]
async fn test_restart_ignores_a_link_in_the_place_of_the_check_time() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let outside = TempDir::new().unwrap();
    let target = outside.path().join("target");
    let fresh = format!("checked-at: {}\n", now());
    let server = server_with(
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        1,
    )
    .await;

    std::fs::write(&target, &fresh).unwrap();
    std::os::unix::fs::symlink(&target, version_dir.join(CHECK_FILE)).unwrap();

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap_err();

    assert_eq!(std::fs::read_to_string(&target).unwrap(), fresh);
    assert!(
        version_dir
            .join(CHECK_FILE)
            .symlink_metadata()
            .unwrap()
            .is_file()
    );
    assert!(check_time(&version_dir).is_some());
    assert_eq!(dir_names(outside.path()), vec!["target"]);
}

/// The file is written next to its place first. A link there is not written through: it may
/// lead to any file that the process can write.
#[cfg(unix)]
#[tokio::test]
async fn test_check_time_is_not_written_through_a_link() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let outside = TempDir::new().unwrap();
    let target = outside.path().join("target");
    let server = server_with(
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        1,
    )
    .await;

    std::fs::write(&target, b"not to be touched").unwrap();
    std::os::unix::fs::symlink(&target, version_dir.join(".last-check.tmp")).unwrap();

    let started = now();
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap_err();

    assert_eq!(std::fs::read(&target).unwrap(), b"not to be touched");
    assert_eq!(dir_names(outside.path()), vec!["target"]);
    assert_eq!(dir_names(&version_dir), vec![DB_FILE, CHECK_FILE]);
    assert!(check_time(&version_dir).unwrap() >= started);
}

/// A database that does not load is replaced at startup, whenever the server was last asked:
/// there is nothing to serve
#[tokio::test]
async fn test_init_replaces_a_broken_database_within_a_day_of_the_last_check() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join(VERSION_DIR);
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(DB_FILE), b"garbage").unwrap();
    set_check_time(&broken, now());
    let server = server_with(archive_response(city_archive()), 1).await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert_eq!(dir_names(&broken), vec![DB_FILE, CHECK_FILE]);

    // The download of the replacement is the last check from now on
    db.update_db(0).await.unwrap();
}

/// The time is for the version that a restart loads, which is the newest one of the directory
#[tokio::test]
async fn test_check_time_is_stored_in_the_newest_version() {
    const OLDER_DIR: &str = "DB11LITEMMDB_19990101";

    let dir = installed(CODE, 30 * DAY_SECS);
    let older = dir.path().join(OLDER_DIR);
    std::fs::create_dir(&older).unwrap();
    std::fs::copy(
        dir.path().join(INSTALLED_DIR).join(DB_FILE),
        older.join(DB_FILE),
    )
    .unwrap();
    let server = server_with(
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        1,
    )
    .await;

    for _ in 0..2 {
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        assert_eq!(db.current().base_path, dir.path().join(INSTALLED_DIR));

        // The second process finds the time of the first one, and does not ask
        let _ = db.update_db(0).await;

        assert_eq!(dir_names(&older), vec![DB_FILE]);
        assert_eq!(
            dir_names(&dir.path().join(INSTALLED_DIR)),
            vec![DB_FILE, CHECK_FILE]
        );
    }
}

/// A port of this host that nothing listens on
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A server that cannot be connected to was not asked. The account is not charged for a
/// request that was never sent, so neither the running process nor a restart waits a day: the
/// time of the last check is the one before the attempt.
#[tokio::test]
async fn test_a_failed_connection_is_no_check() {
    let unreachable = format!("http://127.0.0.1:{}", closed_port());
    let two_days_ago = now() - 2 * DAY_SECS;

    for checked_before in [None, Some(two_days_ago)] {
        let dir = installed(CODE, 30 * DAY_SECS);
        let version_dir = dir.path().join(INSTALLED_DIR);

        if let Some(checked_before) = checked_before {
            set_check_time(&version_dir, checked_before);
        }

        let db = Database::init(
            common::ip2location_source(CODE, &unreachable),
            path_str(&dir),
            false,
        )
        .await
        .unwrap();

        // The retry of the updater, five minutes later, tries to connect again
        for _ in 0..3 {
            let err = db.update_db(0).await.unwrap_err();

            assert_eq!(message(&err), "error sending request: could not connect");
            assert_eq!(check_time(&version_dir), checked_before);
            assert_eq!(
                dir_names(&version_dir).contains(&CHECK_FILE.to_string()),
                checked_before.is_some()
            );
        }
        drop(db);

        // A restart with a server that answers asks it at once
        let server = server_with(archive_response(city_archive()), 1).await;
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    }
}

/// The server answered with a redirect, so it was asked: a storage host that cannot be
/// connected to does not take that back
#[tokio::test]
async fn test_a_failed_connection_to_the_storage_host_is_a_check() {
    let dir = installed(CODE, 30 * DAY_SECS);
    let version_dir = dir.path().join(INSTALLED_DIR);
    let location = format!("http://127.0.0.1:{}/storage/DB11.ZIP", closed_port());
    let server = server_with(
        ResponseTemplate::new(302).insert_header("location", location.as_str()),
        1,
    )
    .await;
    let started = now();

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let err = db.update_db(0).await.unwrap_err();

    assert_eq!(message(&err), "error sending request: could not connect");
    assert!(check_time(&version_dir).unwrap() >= started);

    // Held back, in this process and after a restart
    assert!(db.update_db(0).await.unwrap().is_some());
    drop(db);

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert!(db.update_db(0).await.unwrap().is_some());
}

/// Waits until `server` has received `requests` requests, for a few seconds at most
async fn received(server: &MockServer, requests: usize) -> bool {
    for _ in 0..500 {
        if server.received_requests().await.unwrap().len() >= requests {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    false
}

/// Time for the updater to get to its next sleep
async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// An update that is held back after a restart is made when the day is over. The updater does
/// not sleep for a whole update interval first: that was a check after 47 hours.
#[tokio::test]
async fn test_updater_checks_when_the_day_is_over_after_a_restart() {
    const MINUTE: Duration = Duration::from_secs(60);

    let dir = installed(CODE, 30 * DAY_SECS);
    let server = server_with(archive_response(city_archive()), 1).await;
    let requests = async || server.received_requests().await.unwrap().len();

    // Asked 23 hours ago, by a process that is gone
    set_check_time(&dir.path().join(INSTALLED_DIR), now() - 23 * 60 * 60);
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let db = actix_web::web::Data::new(db);
    let updater = tokio::spawn(start_db_update_daemon(db.clone(), DAY_SECS, None));

    settle().await;
    assert_eq!(requests().await, 0);

    skip(58 * MINUTE).await;
    settle().await;
    assert_eq!(requests().await, 0);

    // The 24 hours are over
    skip(3 * MINUTE).await;
    assert!(received(&server, 1).await);

    for _ in 0..500 {
        if db.current().base_path == dir.path().join(VERSION_DIR) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));

    // The next check is an update interval after this one
    settle().await;
    skip(DAY - 5 * MINUTE).await;
    settle().await;
    assert_eq!(requests().await, 1);

    updater.abort();
}

/// An update that was made is followed by the next one an update interval later, as it always
/// was, and not when the server may be asked again
#[tokio::test]
async fn test_updater_keeps_the_update_interval_after_a_check() {
    const HOUR: Duration = Duration::from_secs(60 * 60);

    let dir = installed(CODE, 30 * DAY_SECS);
    let server = server_with(archive_response(city_archive()), 2).await;
    let requests = async || server.received_requests().await.unwrap().len();

    // No time of a check: the first update asks the server
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let db = actix_web::web::Data::new(db);
    let updater = tokio::spawn(start_db_update_daemon(db.clone(), 2 * DAY_SECS, None));

    assert!(received(&server, 1).await);
    for _ in 0..500 {
        if db.current().base_path == dir.path().join(VERSION_DIR) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    settle().await;

    // The server may be asked again after 24 hours, the update is due after 48
    skip(47 * HOUR).await;
    settle().await;
    assert_eq!(requests().await, 1);

    skip(2 * HOUR).await;
    assert!(received(&server, 2).await);

    settle().await;
    updater.abort();
}

/// The updater tries again five minutes after a failure. An archive that cannot be installed
/// would be downloaded 288 times a day.
#[tokio::test]
async fn test_update_does_not_retry_a_failed_download_within_a_day() {
    const RETRY: Duration = Duration::from_secs(5 * 60);

    for response in [
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        ResponseTemplate::new(500),
        // Downloaded in full, and then of no use
        archive_response(ip2location_archive("x.mmdb", b"garbage")),
    ] {
        let dir = installed(CODE, 30 * DAY_SECS);
        let before = dir_names(dir.path());
        let server = server_with(response, 2).await;
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        db.update_db(0).await.unwrap_err();

        // 24 hours of retries, the last of them a moment before the day is over
        for _ in 0..287 {
            skip(RETRY).await;
            db.update_db(0).await.unwrap();
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        skip(RETRY).await;
        db.update_db(0).await.unwrap_err();

        assert_eq!(dir_names(dir.path()), before);
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// MaxMind tells an installed version from the name of the archive, before it downloads it. Its
/// updates are not held back, and a failed one is tried again as it always was.
#[tokio::test]
async fn test_maxmind_updates_are_not_held_back() {
    let dir = common::temp_db_dir(CITY_VARIANT);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .expect(5)
        .mount(&server)
        .await;
    let db = Database::init(
        common::source(CITY_VARIANT, &server.uri()),
        path_str(&dir),
        false,
    )
    .await
    .unwrap();

    for _ in 0..5 {
        db.update_db(0).await.unwrap_err();
    }
}

/// The version of a broken database may be the latest one. It is downloaded all the same.
#[tokio::test]
async fn test_init_replaces_a_broken_database() {
    for broken_dir in [
        VERSION_DIR,
        "DB11LITEMMDB_20231201",
        "DB11LITEMMDB_20991231",
    ] {
        let dir = TempDir::new().unwrap();
        let broken = dir.path().join(broken_dir);
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(broken.join(DB_FILE), b"garbage").unwrap();
        std::fs::write(broken.join("leftover"), b"of the broken one").unwrap();
        let server = server_with(archive_response(city_archive()), 1).await;

        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR], "{broken_dir}");
        assert_eq!(
            dir_names(&dir.path().join(VERSION_DIR)),
            vec![DB_FILE, CHECK_FILE]
        );
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

#[tokio::test]
async fn test_init_keeps_a_broken_database_when_the_download_fails() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join(VERSION_DIR);
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(DB_FILE), b"garbage").unwrap();
    let server = server_with(
        ResponseTemplate::new(200).set_body_string("NO PERMISSION"),
        1,
    )
    .await;

    let err = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap_err();

    assert!(
        message(&err).ends_with(
            "Fetching a replacement failed too: \
             The download server sent no archive, it answered: NO PERMISSION"
        ),
        "{err}"
    );
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert_eq!(std::fs::read(broken.join(DB_FILE)).unwrap(), b"garbage");
}

/// LITE packages come out on the 1st and the 15th and downloads are counted, so a database of less
/// than 13 days is not checked, whatever the update interval is
#[tokio::test]
async fn test_update_waits_for_the_minimum_age() {
    for (code, age_days, is_fetched) in [
        ("DB11LITEMMDB", 0, false),
        ("DB11LITEMMDB", 12, false),
        ("DB11LITEMMDB", 14, true),
        ("DB1LITEMMDB", 1, false),
        ("DBASNLITEMMDB", 1, false),
        // IP2Proxy LITE is refreshed daily, and a commercial package on its own schedule
        ("PX11LITEMMDB", 0, true),
        ("PX11LITEMMDB", 1, true),
        ("DB11MMDB", 1, true),
    ] {
        let dir = installed(code, age_days * DAY_SECS);
        let installed_dir = dir.path().join(format!("{code}_20000101"));
        let newer = mmdb_built_at(&city_mmdb(), u32::try_from(now()).unwrap());
        let server = server_for(
            code,
            archive_response(ip2location_archive("x.mmdb", &newer)),
            u64::from(is_fetched),
        )
        .await;
        let db = Database::init(
            common::ip2location_source(code, &server.uri()),
            path_str(&dir),
            false,
        )
        .await
        .unwrap();

        db.update_db(0).await.unwrap();

        assert_eq!(
            db.current().base_path != installed_dir,
            is_fetched,
            "{code} {age_days}"
        );
        assert_eq!(dir_names(dir.path()).len(), 1);
    }
}

/// The update interval holds an update back as it does for every source
#[tokio::test]
async fn test_update_waits_for_the_update_interval() {
    for code in ["DB11LITEMMDB", "PX11LITEMMDB"] {
        let dir = installed(code, 20 * DAY_SECS);
        let server = server_for(code, archive_response(city_archive()), 0).await;
        let db = Database::init(
            common::ip2location_source(code, &server.uri()),
            path_str(&dir),
            false,
        )
        .await
        .unwrap();

        db.update_db(21 * DAY_SECS).await.unwrap();
    }
}

fn source_with_token(server: &MockServer, token: Option<&str>) -> Source {
    source_of(Ip2LocationConfig {
        token: token.map(str::to_string),
        ..ip2location_config(CODE, &server.uri())
    })
}

/// Like the MaxMind credentials, the token is only needed for a download
#[tokio::test]
async fn test_init_without_a_token() {
    for token in [None, Some("")] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(archive_response(city_archive()))
            .expect(0)
            .mount(&server)
            .await;

        let empty = TempDir::new().unwrap();
        let err = Database::init(source_with_token(&server, token), path_str(&empty), false)
            .await
            .unwrap_err();

        assert_eq!(err.to_string(), "IP2LOCATION_TOKEN env var not set");
        assert!(dir_names(empty.path()).is_empty());

        let dir = installed(CODE, 30 * DAY_SECS);
        let db = Database::init(source_with_token(&server, token), path_str(&dir), false)
            .await
            .unwrap();

        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));

        // Served, but never updated
        let err = db.update_db(0).await.unwrap_err();

        assert_eq!(err.to_string(), "IP2LOCATION_TOKEN env var not set");
        assert_eq!(dir_names(dir.path()), vec!["DB11LITEMMDB_20000101"]);
    }
}

/// The version directories of another package, or of a MaxMind database, are not this one's
#[tokio::test]
async fn test_lifecycle_leaves_other_databases_untouched() {
    let dir = TempDir::new().unwrap();
    for name in [
        "DB1LITEMMDB_20240101",
        "DB11LITEMMDBX_20240101",
        "GeoLite2-City_20240101",
        "unrelated",
    ] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(dir.path().join(name).join("data"), b"old").unwrap();
    }
    std::fs::create_dir(dir.path().join("DB11LITEMMDB_20230101")).unwrap();
    let server = server_with(archive_response(city_archive()), 1).await;

    let db = Database::init(source(&server), path_str(&dir), true)
        .await
        .unwrap();

    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    assert_eq!(
        dir_names(dir.path()),
        vec![
            "DB11LITEMMDBX_20240101",
            VERSION_DIR,
            "DB1LITEMMDB_20240101",
            "GeoLite2-City_20240101",
            "unrelated",
        ]
    );
}

/// The result of one address for a lookup type, as it is written
fn lookup(db: &Database, lookup_type: LookupType, ip: &str) -> String {
    let mut results = Vec::new();
    db.current()
        .engine
        .write_results(lookup_type, &[ip.parse().unwrap()], &mut results);
    let results = String::from_utf8(results).unwrap();

    results
        .strip_prefix(&format!("{{\"{ip}\":"))
        .and_then(|results| results.strip_suffix('}'))
        .unwrap()
        .to_string()
}

/// A BIN package: the version directory is named after the build date in the header of the
/// file, and the file after the code, with the extension that selects the engine
#[tokio::test]
async fn test_init_installs_and_serves_a_bin_package() {
    for (code, db_name, file, lookup_type, record) in [
        (
            "DB11LITEBIN",
            "IP2LOCATION-LITE-DB11.BIN",
            bin::db11(BIN_DATE),
            LookupType::Ip2Location,
            bin::DB11_MOUNTAIN_VIEW,
        ),
        (
            "db11litebinipv6",
            "IP2LOCATION-LITE-DB11.IPV6.BIN",
            bin::db11(BIN_DATE),
            LookupType::Ip2Location,
            bin::DB11_MOUNTAIN_VIEW,
        ),
        (
            "PX2LITEBIN",
            "sub/IP2PROXY-LITE-PX2.bin",
            bin::px2(BIN_DATE),
            LookupType::Ip2Proxy,
            bin::PX2_VPN,
        ),
    ] {
        let code = code.to_ascii_uppercase();
        let version_dir = format!("{code}_20240315");
        let db_file = format!("{code}.bin");
        let dir = TempDir::new().unwrap();
        let archive = ip2location_archive(db_name, &file.build());
        // One request: the second start finds the database
        let server = server_for(&code, archive_response(archive), 1).await;

        for _ in 0..2 {
            let db = Database::init(
                common::ip2location_source(&code, &server.uri()),
                path_str(&dir),
                false,
            )
            .await
            .unwrap();

            assert_eq!(db.name(), code);
            assert_eq!(db.current().base_path, dir.path().join(&version_dir));
            assert_eq!(db.current().build_epoch(), BIN_BUILD_EPOCH);
            assert_eq!(dir_names(dir.path()), vec![version_dir.clone()]);
            assert_eq!(
                dir_names(&dir.path().join(&version_dir)),
                vec![db_file.as_str(), CHECK_FILE]
            );
            assert_eq!(
                std::fs::read(dir.path().join(&version_dir).join(&db_file)).unwrap(),
                file.build()
            );

            for ip in ["8.8.8.8", "2a00:1450::1"] {
                assert_eq!(lookup(&db, lookup_type, ip), record, "{code}");
                assert_eq!(lookup(&db, LookupType::Raw, ip), record, "{code}");
                assert_eq!(lookup(&db, LookupType::City, ip), "null", "{code}");
            }
        }
    }
}

#[tokio::test]
async fn test_update_installs_a_newer_build_of_a_bin_package() {
    const BIN_CODE: &str = "DB11LITEBIN";
    const OLDER_DIR: &str = "DB11LITEBIN_20240315";
    const NEWER_DIR: &str = "DB11LITEBIN_20240401";
    const NEWER_BUILD_EPOCH: u64 = 1_711_929_600;

    for remove_old_versions in [false, true] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let response = |date: (u8, u8, u8)| {
            archive_response(ip2location_archive(
                "IP2LOCATION-LITE-DB11.BIN",
                &bin::db11(date).build(),
            ))
        };
        Mock::given(method("GET"))
            .and(path("/download"))
            .and(query_param("file", BIN_CODE))
            .respond_with(response(BIN_DATE))
            .up_to_n_times(2)
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/download"))
            .and(query_param("file", BIN_CODE))
            .respond_with(response((24, 4, 1)))
            .expect(1)
            .mount(&server)
            .await;

        let db = Database::init(
            common::ip2location_source(BIN_CODE, &server.uri()),
            path_str(&dir),
            remove_old_versions,
        )
        .await
        .unwrap();
        let installed = db.current();

        assert_eq!(installed.base_path, dir.path().join(OLDER_DIR));

        // The same build once more: nothing changes
        skip(DAY).await;
        db.update_db(0).await.unwrap();

        assert!(std::sync::Arc::ptr_eq(&db.current(), &installed));
        assert_eq!(dir_names(dir.path()), vec![OLDER_DIR]);

        skip(DAY).await;
        db.update_db(0).await.unwrap();

        assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
        assert_eq!(db.current().build_epoch(), NEWER_BUILD_EPOCH);
        assert_eq!(dir_names(dir.path()), vec![NEWER_DIR]);
        assert_eq!(
            dir_names(&dir.path().join(NEWER_DIR)),
            vec!["DB11LITEBIN.bin", CHECK_FILE]
        );
        assert_eq!(
            lookup(&db, LookupType::Ip2Location, "8.8.8.8"),
            bin::DB11_MOUNTAIN_VIEW
        );
    }
}

/// The header of a BIN file is checked before the file is installed
#[tokio::test]
async fn test_fetch_rejects_a_bin_file_that_does_not_load() {
    let valid = bin::db11(BIN_DATE).build();
    let mut unknown_type = valid.clone();
    unknown_type[0] = 99;

    for (code, file, reason) in [
        (
            "DB11LITEBIN",
            &valid[..valid.len() - 1],
            format!(
                "it has {} bytes of the {} that its header declares",
                valid.len() - 1,
                valid.len()
            ),
        ),
        (
            "DB11LITEBIN",
            &valid[..40],
            "it is shorter than its header".to_string(),
        ),
        // A package whose type the reader has no columns for. The file of the ASN package is
        // not one: it has the type 26 and loads.
        (
            "DBASNLITEBIN",
            &unknown_type[..],
            "unsupported package type 99 of the product IP2Location, only the types 1 to 26 \
             (DB1 to DB26) are known"
                .to_string(),
        ),
        (
            "DB11LITEBIN",
            &city_mmdb()[..],
            "it has no product code: files that were built before 2021 have none and are not \
             supported"
                .to_string(),
        ),
    ] {
        let archive = ip2location_archive("IP2LOCATION-LITE-DB11.BIN", file);
        let server = server_for(code, archive_response(archive), 2).await;
        let source = common::ip2location_source(code, &server.uri());

        let (fetched, versions) = fetch(&source).await;

        assert_eq!(
            message(&fetched.unwrap_err()),
            format!("Invalid IP2Location BIN file: {reason}")
        );
        assert_eq!(dir_names(versions.path()), vec![".staging"]);

        let dir = TempDir::new().unwrap();
        let err = Database::init(source, path_str(&dir), false)
            .await
            .unwrap_err();

        assert_eq!(
            message(&err),
            format!("Invalid IP2Location BIN file: {reason}")
        );
        assert!(dir_names(dir.path()).is_empty());
    }
}

/// The code says which format the package has: a BIN package whose archive holds an MMDB file
#[tokio::test]
async fn test_fetch_rejects_an_mmdb_file_in_a_bin_package() {
    let archive = ip2location_archive("IP2LOCATION-LITE-DB11.MMDB", &city_mmdb());
    let server = server_for("DB11LITEBIN", archive_response(archive), 1).await;

    let (fetched, _versions) =
        fetch(&common::ip2location_source("DB11LITEBIN", &server.uri())).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "Failed to extract archive: its database file is a .MMDB file, expected a .bin file"
    );
}

/// The build date of a BIN file is in its header. One that is ahead of the clock is refused,
/// like the build time of an MMDB file.
#[tokio::test]
async fn test_fetch_rejects_a_bin_file_from_the_future() {
    let archive = ip2location_archive("x.BIN", &bin::db11((99, 1, 1)).build());
    let server = server_for("DB11LITEBIN", archive_response(archive), 1).await;

    let (fetched, versions) =
        fetch(&common::ip2location_source("DB11LITEBIN", &server.uri())).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "Refusing a database that claims to be built in the future, at 4070908800"
    );
    assert_eq!(dir_names(versions.path()), vec![".staging"]);
}

/// Holds the validators of the download next to the database
const VALIDATORS_FILE: &str = "http-validators";
const DOWNLOAD_PATH: &str = "/download";
const STORAGE_PATH: &str = "/packages/DB11.ZIP";
/// The signature of the storage URL. Whoever has the URL can download the package.
const SIGNATURE: &str = "s1gnedByTheServer";

const ETAG: &str = "\"9a0364b9e99bb480dd25e1f0284c8555\"";
const LAST_MODIFIED: &str = "Mon, 14 Dec 2026 23:53:00 GMT";
const NEWER_ETAG: &str = "\"5d41402abc4b2a76b9719d911017c592\"";
const NEWER_LAST_MODIFIED: &str = "Fri, 01 Jan 2027 00:10:00 GMT";
const BOTH: Validators = (Some(ETAG), Some(LAST_MODIFIED));
const NEWER: Validators = (Some(NEWER_ETAG), Some(NEWER_LAST_MODIFIED));
const NONE: Validators = (None, None);

/// An `ETag` and a `Last-Modified` value
type Validators = (Option<&'static str>, Option<&'static str>);

/// An archive on a host that answers conditional requests, as IP2Location's storage does. It can
/// be replaced while the server runs.
#[derive(Clone)]
struct Stored(std::sync::Arc<std::sync::Mutex<(Vec<u8>, Validators)>>);

impl Stored {
    fn new(archive: Vec<u8>, validators: Validators) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new((
            archive, validators,
        ))))
    }

    fn replace(&self, archive: Vec<u8>, validators: Validators) {
        *self.0.lock().unwrap() = (archive, validators);
    }
}

impl wiremock::Respond for Stored {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let (archive, (etag, last_modified)) = self.0.lock().unwrap().clone();
        let (if_none_match, if_modified_since) = conditions(request);

        // The second header only counts without the first one
        let is_unchanged = match if_none_match {
            Some(if_none_match) => Some(if_none_match.as_str()) == etag,
            None => if_modified_since.is_some() && if_modified_since.as_deref() == last_modified,
        };
        let mut response = if is_unchanged {
            ResponseTemplate::new(304)
        } else {
            archive_response(archive)
        };

        if let Some(etag) = etag {
            response = response.insert_header("etag", etag);
        }
        if let Some(last_modified) = last_modified {
            response = response.insert_header("last-modified", last_modified);
        }

        response
    }
}

/// The `If-None-Match` and the `If-Modified-Since` header of a request
fn conditions(request: &wiremock::Request) -> (Option<String>, Option<String>) {
    let header = |name: &str| {
        request
            .headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_string())
    };

    (header("if-none-match"), header("if-modified-since"))
}

/// What a request with `validators` asks with
fn asked_with((etag, last_modified): Validators) -> (Option<String>, Option<String>) {
    (etag.map(str::to_string), last_modified.map(str::to_string))
}

/// IP2Location's two hosts: the download server, which redirects whoever has a token, and the
/// storage host with the archives
struct Service {
    download: MockServer,
    storage: MockServer,
}

impl Service {
    async fn start(storage_response: impl wiremock::Respond + 'static) -> Self {
        let storage = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(STORAGE_PATH))
            .and(query_param("X-Amz-Signature", SIGNATURE))
            .respond_with(storage_response)
            .mount(&storage)
            .await;

        let location = format!(
            "{}{STORAGE_PATH}?X-Amz-Signature={SIGNATURE}",
            storage.uri()
        );
        let download = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(DOWNLOAD_PATH))
            .and(query_param("file", CODE))
            .respond_with(ResponseTemplate::new(302).insert_header("location", location.as_str()))
            .mount(&download)
            .await;

        Self { download, storage }
    }

    fn source(&self) -> Source {
        source(&self.download)
    }

    /// What the storage host was asked with, one entry for each request. The download server
    /// got as many requests, and the storage host did not learn the token from any.
    async fn asked(&self) -> Vec<(Option<String>, Option<String>)> {
        let requests = self.storage.received_requests().await.unwrap();
        let redirected = self.download.received_requests().await.unwrap();

        assert_eq!(requests.len(), redirected.len());
        for request in &requests {
            assert!(!format!("{request:?}").contains(TOKEN), "{request:?}");
        }

        requests.iter().map(conditions).collect()
    }
}

/// What is stored of the validators, without the line that tells the URL
fn stored_validators(version_dir: &Path) -> String {
    let text = std::fs::read_to_string(version_dir.join(VALIDATORS_FILE)).unwrap();
    let (url, validators) = text.split_once('\n').unwrap();
    let fingerprint = url.strip_prefix("url: ").unwrap();

    assert_eq!(fingerprint.len(), 16, "{text}");
    assert!(fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()));

    validators.to_string()
}

fn as_stored((etag, last_modified): Validators) -> String {
    let etag = etag.map(|etag| format!("etag: {etag}\n"));
    let last_modified = last_modified.map(|date| format!("last-modified: {date}\n"));

    etag.unwrap_or_default() + &last_modified.unwrap_or_default()
}

/// Neither the token nor the signed URL of the storage host is in a file or in the name of one
fn assert_no_secret_below(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();

        if path.is_dir() {
            assert_no_secret_below(&path);
            continue;
        }

        let content = std::fs::read(&path).unwrap();
        for secret in [TOKEN, SIGNATURE, STORAGE_PATH] {
            assert!(!path.to_str().unwrap().contains(secret));
            assert!(
                !content
                    .windows(secret.len())
                    .any(|window| window == secret.as_bytes()),
                "{secret} in {}",
                path.display()
            );
        }
    }
}

const NEWER_BUILD_EPOCH: u32 = CITY_BUILD_EPOCH + 30 * 24 * 60 * 60;
const NEWER_DIR: &str = "DB11LITEMMDB_20240207";

fn newer_archive() -> Vec<u8> {
    ip2location_archive(
        ARCHIVE_DB_NAME,
        &mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH),
    )
}

async fn init(source: Source, dir: &TempDir) -> Database {
    Database::init(source, path_str(dir), false).await.unwrap()
}

/// What the storage host sent to identify the archive is stored with the database, and sent back
/// to it with the next check. Its 304 ends the check: nothing is downloaded or installed, and
/// the check was the one of the day.
#[tokio::test]
async fn test_update_does_not_download_an_unchanged_archive() {
    for validators in [BOTH, (Some(ETAG), None), (None, Some(LAST_MODIFIED))] {
        let dir = TempDir::new().unwrap();
        let version_dir = dir.path().join(VERSION_DIR);
        let service = Service::start(Stored::new(city_archive(), validators)).await;

        let db = init(service.source(), &dir).await;
        let installed_db = db.current();

        assert_eq!(service.asked().await, vec![asked_with(NONE)]);
        assert_eq!(
            dir_names(&version_dir),
            vec![DB_FILE, VALIDATORS_FILE, CHECK_FILE]
        );
        assert_eq!(stored_validators(&version_dir), as_stored(validators));
        assert_no_secret_below(dir.path());

        let stored = std::fs::read(version_dir.join(VALIDATORS_FILE)).unwrap();
        set_check_time(&version_dir, 1);

        for checks in 1..=2 {
            skip(DAY).await;
            let started = now();

            // No newer version, and nothing to wait for: the updater sleeps its interval
            assert_eq!(db.update_db(0).await.unwrap(), None);

            let asked = service.asked().await;

            assert_eq!(asked.len(), 1 + checks);
            assert_eq!(asked[checks], asked_with(validators));
            assert!(std::sync::Arc::ptr_eq(&db.current(), &installed_db));
            assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
            assert_eq!(
                dir_names(&version_dir),
                vec![DB_FILE, VALIDATORS_FILE, CHECK_FILE]
            );
            assert_eq!(
                std::fs::read(version_dir.join(VALIDATORS_FILE)).unwrap(),
                stored
            );
            assert!(check_time(&version_dir).unwrap() >= started);

            // Held back for the rest of the day
            assert!(db.update_db(0).await.unwrap().is_some());
        }
        drop(db);

        // Also by a restart within the day
        let db = init(service.source(), &dir).await;

        assert!(db.update_db(0).await.unwrap().is_some());
        assert_eq!(service.asked().await.len(), 3);
        drop(db);

        // And a restart after it asks with what was stored, whatever it removes
        set_check_time(&version_dir, now() - DAY_SECS);
        let db = Database::init(service.source(), path_str(&dir), true)
            .await
            .unwrap();

        assert_eq!(db.update_db(0).await.unwrap(), None);
        assert_eq!(service.asked().await[3], asked_with(validators));
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

#[tokio::test]
async fn test_update_installs_a_changed_archive() {
    let dir = TempDir::new().unwrap();
    let archive = Stored::new(city_archive(), BOTH);
    let service = Service::start(archive.clone()).await;
    let db = init(service.source(), &dir).await;

    archive.replace(newer_archive(), NEWER);
    skip(DAY).await;
    db.update_db(0).await.unwrap();

    let newer_dir = dir.path().join(NEWER_DIR);

    assert_eq!(db.current().base_path, newer_dir);
    assert_eq!(dir_names(dir.path()), vec![NEWER_DIR]);
    assert_eq!(stored_validators(&newer_dir), as_stored(NEWER));

    skip(DAY).await;
    assert_eq!(db.update_db(0).await.unwrap(), None);

    assert_eq!(
        service.asked().await,
        vec![asked_with(NONE), asked_with(BOTH), asked_with(NEWER)]
    );
    assert_eq!(db.current().base_path, newer_dir);
}

/// Nothing is known of the archive then, so every check downloads it
#[tokio::test]
async fn test_update_downloads_from_a_server_without_validators() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let service = Service::start(Stored::new(city_archive(), NONE)).await;
    let db = init(service.source(), &dir).await;

    for _ in 0..2 {
        skip(DAY).await;
        assert_eq!(db.update_db(0).await.unwrap(), None);
        assert_eq!(dir_names(&version_dir), vec![DB_FILE, CHECK_FILE]);
    }

    assert_eq!(service.asked().await, vec![asked_with(NONE); 3]);
}

/// A database that was installed before validators were stored has none, and a file that was not
/// written here is not used. The archive is downloaded once, and the file is put right.
#[tokio::test]
async fn test_stored_validators_that_cannot_be_used_are_ignored() {
    for content in [
        None,
        Some(""),
        Some("garbage"),
        Some("etag: \"9a0364b9e99bb480dd25e1f0284c8555\"\n"),
        Some("url: 0123456789abcdef\netag: \"9a0364b9e99bb480dd25e1f0284c8555\"\n"),
    ] {
        let dir = TempDir::new().unwrap();
        let version_dir = dir.path().join(VERSION_DIR);
        let service = Service::start(Stored::new(city_archive(), BOTH)).await;
        let db = init(service.source(), &dir).await;
        let file = version_dir.join(VALIDATORS_FILE);

        match content {
            Some(content) => std::fs::write(&file, content).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }

        for _ in 0..2 {
            skip(DAY).await;
            assert_eq!(db.update_db(0).await.unwrap(), None, "{content:?}");
            assert_eq!(stored_validators(&version_dir), as_stored(BOTH));
        }

        assert_eq!(
            service.asked().await,
            vec![asked_with(NONE), asked_with(NONE), asked_with(BOTH)],
            "{content:?}"
        );
    }
}

/// A link in the place of the file is neither read nor written through, also if it leads to
/// validators that could be used
#[cfg(unix)]
#[tokio::test]
async fn test_stored_validators_behind_a_link_are_ignored() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let outside = TempDir::new().unwrap();
    let target = outside.path().join("target");
    let service = Service::start(Stored::new(city_archive(), BOTH)).await;
    let db = init(service.source(), &dir).await;
    let file = version_dir.join(VALIDATORS_FILE);
    let usable = std::fs::read(&file).unwrap();

    std::fs::rename(&file, &target).unwrap();
    std::os::unix::fs::symlink(&target, &file).unwrap();

    skip(DAY).await;
    assert_eq!(db.update_db(0).await.unwrap(), None);

    assert_eq!(service.asked().await, vec![asked_with(NONE); 2]);
    assert!(file.symlink_metadata().unwrap().is_file());
    assert_eq!(std::fs::read(&file).unwrap(), usable);
    assert_eq!(std::fs::read(&target).unwrap(), usable);
    assert_eq!(dir_names(outside.path()), vec!["target"]);
}

/// Validators say nothing about the archive behind another URL. The token is no part of what
/// tells the URLs apart.
#[tokio::test]
async fn test_stored_validators_are_for_one_url_and_any_token() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let service = Service::start(Stored::new(city_archive(), BOTH)).await;
    let other_template = format!(
        "{}/download?file={{CODE}}&token={{TOKEN}}",
        service.download.uri()
    );
    let other_token = || Ip2LocationConfig {
        token: Some("an0therT0ken".to_string()),
        ..ip2location_config(CODE, &service.download.uri())
    };
    let other_url = || Ip2LocationConfig {
        url_template: other_template.clone(),
        ..ip2location_config(CODE, &service.download.uri())
    };

    drop(init(service.source(), &dir).await);
    let stored = std::fs::read(version_dir.join(VALIDATORS_FILE)).unwrap();

    let mut expected = vec![asked_with(NONE)];

    for (config, asked, keeps_file) in [
        (other_token(), BOTH, true),
        (other_url(), NONE, false),
        // What that download brought is stored for the other URL
        (other_url(), BOTH, false),
        (other_token(), NONE, true),
    ] {
        set_check_time(&version_dir, now() - DAY_SECS);
        let db = init(source_of(config), &dir).await;

        assert_eq!(db.update_db(0).await.unwrap(), None);

        expected.push(asked_with(asked));
        assert_eq!(service.asked().await, expected);
        assert_eq!(stored_validators(&version_dir), as_stored(BOTH));
        assert_eq!(
            std::fs::read(version_dir.join(VALIDATORS_FILE)).unwrap() == stored,
            keeps_file
        );
    }
}

/// A database that does not load is replaced, so the archive is needed whether it has changed or
/// not: a 304 would leave nothing to serve
#[tokio::test]
async fn test_init_replaces_a_broken_database_without_a_conditional_request() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let service = Service::start(Stored::new(city_archive(), BOTH)).await;
    drop(init(service.source(), &dir).await);

    std::fs::write(version_dir.join(DB_FILE), b"garbage").unwrap();
    let db = init(service.source(), &dir).await;

    assert_eq!(service.asked().await, vec![asked_with(NONE); 2]);
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    assert_eq!(stored_validators(&version_dir), as_stored(BOTH));

    skip(DAY).await;
    assert_eq!(db.update_db(0).await.unwrap(), None);
    assert_eq!(service.asked().await[2], asked_with(BOTH));
}

/// The archive can be packed again with the same database in it. Its new validators are stored
/// with the installed version, so it is downloaded once.
#[tokio::test]
async fn test_download_of_the_installed_database_stores_the_new_validators() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let archive = Stored::new(city_archive(), BOTH);
    let service = Service::start(archive.clone()).await;
    let db = init(service.source(), &dir).await;
    let installed_db = db.current();

    archive.replace(ip2location_archive("x.mmdb", &city_mmdb()), NEWER);

    for _ in 0..2 {
        skip(DAY).await;
        assert_eq!(db.update_db(0).await.unwrap(), None);

        assert_eq!(stored_validators(&version_dir), as_stored(NEWER));
        assert!(std::sync::Arc::ptr_eq(&db.current(), &installed_db));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    }

    assert_eq!(
        service.asked().await,
        vec![asked_with(NONE), asked_with(BOTH), asked_with(NEWER)]
    );
}

/// A 304 to a request that did not ask for one is no answer: there may be nothing to serve
#[tokio::test]
async fn test_a_304_that_was_not_asked_for_is_an_error() {
    const ERROR: &str = "Bad download response status code: 304 Not Modified";

    let service = Service::start(ResponseTemplate::new(304)).await;

    let empty = TempDir::new().unwrap();
    let err = Database::init(service.source(), path_str(&empty), false)
        .await
        .unwrap_err();

    assert_eq!(message(&err), ERROR);
    assert!(dir_names(empty.path()).is_empty());

    // A broken database, also if its validators are there
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    drop(
        init(
            source(&server_with(Stored::new(city_archive(), BOTH), 1).await),
            &dir,
        )
        .await,
    );
    std::fs::write(version_dir.join(DB_FILE), b"garbage").unwrap();
    let err = Database::init(service.source(), path_str(&dir), false)
        .await
        .unwrap_err();

    assert!(message(&err).ends_with(ERROR), "{err}");
    assert_eq!(
        dir_names(&version_dir),
        vec![DB_FILE, VALIDATORS_FILE, CHECK_FILE]
    );

    // An update of a version that nothing is stored with
    let dir = installed(CODE, 30 * DAY_SECS);
    let db = init(service.source(), &dir).await;

    assert_eq!(message(&db.update_db(0).await.unwrap_err()), ERROR);
    assert_eq!(dir_names(dir.path()), vec![INSTALLED_DIR]);
    assert_eq!(service.asked().await, vec![asked_with(NONE); 3]);
}

/// A mirror need not redirect. One of one's own that sends validators is asked with them too.
#[tokio::test]
async fn test_a_mirror_gets_conditional_requests() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/mirror/DB11LITEMMDB.zip"))
        .respond_with(Stored::new(city_archive(), BOTH))
        .expect(2)
        .mount(&server)
        .await;
    let url = format!("{}/mirror/{{CODE}}.zip", server.uri());
    let config = Config::from_lookup(|key| match key {
        "DB_PROVIDER" => Some("ip2location".to_string()),
        "IP2LOCATION_DB_DOWNLOAD_URL" => Some(url.clone()),
        "IP2LOCATION_TOKEN" => Some(TOKEN.to_string()),
        _ => None,
    })
    .unwrap();
    let dir = TempDir::new().unwrap();
    let db = init(Source::from(config.provider), &dir).await;

    skip(DAY).await;
    assert_eq!(db.update_db(0).await.unwrap(), None);

    let requests = server.received_requests().await.unwrap();

    assert_eq!(conditions(&requests[0]), asked_with(NONE));
    assert_eq!(conditions(&requests[1]), asked_with(BOTH));
}

/// What identifies the archive goes into a file and to the storage host. A server that puts the
/// token there does not get it into either, and an error names neither the token nor the signed
/// URL.
#[tokio::test]
async fn test_validators_do_not_hold_the_token() {
    const ECHOED: &str = "\"file-for-t0kenS3cret\"";
    assert!(ECHOED.contains(TOKEN));

    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let archive = Stored::new(city_archive(), (Some(ECHOED), Some(LAST_MODIFIED)));
    let service = Service::start(archive).await;
    let db = init(service.source(), &dir).await;

    assert_eq!(
        stored_validators(&version_dir),
        as_stored((None, Some(LAST_MODIFIED)))
    );
    assert_no_secret_below(dir.path());

    skip(DAY).await;
    assert_eq!(db.update_db(0).await.unwrap(), None);
    assert_eq!(
        service.asked().await[1],
        asked_with((None, Some(LAST_MODIFIED)))
    );

    let service = Service::start(ResponseTemplate::new(403)).await;
    set_check_time(&version_dir, now() - DAY_SECS);
    let db = init(service.source(), &dir).await;

    assert_eq!(
        message(&db.update_db(0).await.unwrap_err()),
        "Bad download response status code: 403 Forbidden"
    );
    assert_no_secret_below(dir.path());
}

/// A check that ends with a 304 is followed by the next one an update interval later
#[tokio::test]
async fn test_updater_keeps_the_update_interval_after_a_304() {
    const HOUR: Duration = Duration::from_secs(60 * 60);

    let dir = TempDir::new().unwrap();
    let service = Service::start(Stored::new(city_archive(), BOTH)).await;
    drop(init(service.source(), &dir).await);
    std::fs::remove_file(dir.path().join(VERSION_DIR).join(CHECK_FILE)).unwrap();

    let db = actix_web::web::Data::new(init(service.source(), &dir).await);
    let updater = tokio::spawn(start_db_update_daemon(db, 2 * DAY_SECS, None));

    assert!(received(&service.storage, 2).await);
    settle().await;

    // The server may be asked again after 24 hours, the update is due after 48
    skip(47 * HOUR).await;
    settle().await;
    assert_eq!(service.asked().await.len(), 2);

    skip(2 * HOUR).await;
    assert!(received(&service.storage, 3).await);
    updater.abort();

    assert_eq!(service.asked().await[1..], vec![asked_with(BOTH); 2]);
}

/// An archive that cannot be unpacked and a database that does not load are not installed, and
/// their validators are not stored: the next check asks with those of the installed version, and
/// gets the good archive also if it is sent with the validators of the bad one
#[tokio::test]
async fn test_a_useless_archive_stores_no_validators() {
    let truncated = {
        let archive = newer_archive();
        archive[..archive.len() / 2].to_vec()
    };
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let archive = Stored::new(city_archive(), BOTH);
    let service = Service::start(archive.clone()).await;
    let db = init(service.source(), &dir).await;
    let installed_db = db.current();

    for useless in [truncated, ip2location_archive(ARCHIVE_DB_NAME, b"garbage")] {
        archive.replace(useless, NEWER);
        skip(DAY).await;
        db.update_db(0).await.unwrap_err();

        assert!(std::sync::Arc::ptr_eq(&db.current(), &installed_db));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
        assert_eq!(stored_validators(&version_dir), as_stored(BOTH));
    }

    archive.replace(newer_archive(), NEWER);
    skip(DAY).await;
    assert_eq!(db.update_db(0).await.unwrap(), None);

    let newer_dir = dir.path().join(NEWER_DIR);

    assert_eq!(db.current().base_path, newer_dir);
    assert_eq!(stored_validators(&newer_dir), as_stored(NEWER));
    assert_eq!(
        service.asked().await,
        vec![
            asked_with(NONE),
            asked_with(BOTH),
            asked_with(BOTH),
            asked_with(BOTH)
        ]
    );
}

/// A version is its build date, so another database of the same date is not installed. Its
/// validators are not those of the installed one, which keeps its own.
#[tokio::test]
async fn test_another_database_of_the_same_build_date_keeps_the_validators() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(VERSION_DIR);
    let archive = Stored::new(city_archive(), BOTH);
    let service = Service::start(archive.clone()).await;
    let db = init(service.source(), &dir).await;
    let installed_db = db.current();

    archive.replace(
        ip2location_archive(
            ARCHIVE_DB_NAME,
            &mmdb_built_at(&city_mmdb(), CITY_BUILD_EPOCH + 60),
        ),
        NEWER,
    );

    for _ in 0..2 {
        skip(DAY).await;
        assert_eq!(db.update_db(0).await.unwrap(), None);

        assert!(std::sync::Arc::ptr_eq(&db.current(), &installed_db));
        assert_eq!(stored_validators(&version_dir), as_stored(BOTH));
    }

    assert_eq!(
        service.asked().await,
        vec![asked_with(NONE), asked_with(BOTH), asked_with(BOTH)]
    );
}

/// The server says which archive is current. An older one is installed with its validators, and
/// so is the newer one when it is back.
#[tokio::test]
async fn test_update_follows_a_rollback_and_the_return() {
    let dir = TempDir::new().unwrap();
    let archive = Stored::new(newer_archive(), NEWER);
    let service = Service::start(archive.clone()).await;
    let db = init(service.source(), &dir).await;

    assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));

    for (body, validators, name) in [
        (city_archive(), BOTH, VERSION_DIR),
        (newer_archive(), NEWER, NEWER_DIR),
    ] {
        archive.replace(body, validators);
        skip(DAY).await;
        assert_eq!(db.update_db(0).await.unwrap(), None);

        assert_eq!(db.current().base_path, dir.path().join(name));
        assert_eq!(dir_names(dir.path()), vec![name]);
        assert_eq!(
            stored_validators(&dir.path().join(name)),
            as_stored(validators)
        );
    }

    assert_eq!(
        service.asked().await,
        vec![asked_with(NONE), asked_with(NEWER), asked_with(BOTH)]
    );
}

/// A server that answers `If-None-Match: *` as the standard says: not modified, whatever it has
#[derive(Clone)]
struct MatchesAny(Stored);

impl wiremock::Respond for MatchesAny {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        if conditions(request).0.as_deref() == Some("*") {
            return ResponseTemplate::new(304);
        }

        self.0.respond(request)
    }
}

/// An `ETag` of `*` stands for any archive. It is not sent back, also if it is stored already:
/// the 304 to it would hide every update.
#[tokio::test]
async fn test_an_etag_for_any_archive_does_not_hide_an_update() {
    for (last_modified, newer_last_modified) in [
        (None, None),
        (Some(LAST_MODIFIED), Some(NEWER_LAST_MODIFIED)),
    ] {
        for is_stored in [false, true] {
            let dir = TempDir::new().unwrap();
            let version_dir = dir.path().join(VERSION_DIR);
            let file = version_dir.join(VALIDATORS_FILE);
            let any = (Some("*"), last_modified);
            let archive = Stored::new(city_archive(), if is_stored { BOTH } else { any });
            let service = Service::start(MatchesAny(archive.clone())).await;
            let db = init(service.source(), &dir).await;

            if is_stored {
                // As an earlier build of Atlas wrote it
                let text = std::fs::read_to_string(&file).unwrap();
                let url = text.lines().next().unwrap();
                std::fs::write(&file, format!("{url}\n{}", as_stored(any))).unwrap();
            } else if last_modified.is_some() {
                assert_eq!(
                    stored_validators(&version_dir),
                    as_stored((None, last_modified))
                );
            } else {
                assert!(!file.exists());
            }

            archive.replace(newer_archive(), (Some("*"), newer_last_modified));
            skip(DAY).await;
            assert_eq!(db.update_db(0).await.unwrap(), None);

            assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
            assert_eq!(
                service.asked().await,
                vec![asked_with(NONE), asked_with((None, last_modified))]
            );
        }
    }
}
