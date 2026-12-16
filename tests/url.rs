mod common;

use atlas_rs::BoxError;
use atlas_rs::config::Config;
use atlas_rs::database::Database;
use atlas_rs::db_refresher::{UpdatableDB, start_db_update_daemon};
use atlas_rs::engine::LookupType;
use atlas_rs::source::{Fetched, Source, UrlSource};
use common::{
    CITY_BUILD_EPOCH, bin, city_mmdb, dir_names, gzip, ip2location_archive, mmdb_built_at,
    tar_archive, url_config, zip_archive,
};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tar::EntryType;
use tempfile::TempDir;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const NAME: &str = "geo-db";
/// `NAME` and the build date of `city_mmdb()`
const VERSION_DIR: &str = "geo-db_20240108";
const MMDB_FILE: &str = "geo-db.mmdb";
const BIN_FILE: &str = "geo-db.bin";
const VALIDATORS_FILE: &str = "http-validators";
const VALIDATORS_TEMPORARY_FILE: &str = ".http-validators.tmp";

/// The URL has a token in its path and one in its query. Neither may be printed.
const PATH_TOKEN: &str = "p4thT0ken";
const QUERY_TOKEN: &str = "qu3ryS3cret";
const DOWNLOAD_PATH: &str = "/dl/p4thT0ken/database";

/// The build date of the BIN files of these tests, 2024-03-15, and midnight UTC of that day
const BIN_DATE: (u8, u8, u8) = (24, 3, 15);
const BIN_BUILD_EPOCH: u64 = 1_710_460_800;
const BIN_VERSION_DIR: &str = "geo-db_20240315";

const NEWER_BUILD_EPOCH: u32 = CITY_BUILD_EPOCH + 30 * 24 * 60 * 60;
const NEWER_DIR: &str = "geo-db_20240207";

const LAST_MODIFIED: &str = "Mon, 08 Jan 2024 15:36:04 GMT";
const DAY_SECS: u64 = 24 * 60 * 60;
const DAY: Duration = Duration::from_secs(DAY_SECS);
const HOUR: Duration = Duration::from_secs(60 * 60);
const MINUTE: Duration = Duration::from_secs(60);

fn url(server: &MockServer) -> String {
    format!("{}{DOWNLOAD_PATH}?key={QUERY_TOKEN}", server.uri())
}

fn source(server: &MockServer) -> Source {
    common::url_source(NAME, &url(server))
}

fn limited_source(server: &MockServer, max_database_bytes: u64) -> Source {
    let source = UrlSource::new(url_config(NAME, &url(server)));

    Source::Url(source.with_max_database_bytes(max_database_bytes))
}

/// Answers the download with `response`, to a request with both tokens only
async fn server_with(response: impl Respond + 'static, expected_calls: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(DOWNLOAD_PATH))
        .and(query_param("key", QUERY_TOKEN))
        .respond_with(response)
        .expect(expected_calls)
        .mount(&server)
        .await;
    server
}

/// The content type is not what says what a download is, and neither is the URL
fn file_response(body: Vec<u8>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body, "text/plain")
}

/// A file on a server that answers conditional requests, as a web server does for a static file.
/// The file can be replaced while the server runs.
#[derive(Clone)]
struct Published(Arc<Mutex<PublishedFile>>);

struct PublishedFile {
    body: Vec<u8>,
    etag: Option<&'static str>,
    last_modified: Option<&'static str>,
    /// Sends the file whatever the request asks for
    ignores_conditions: bool,
    /// How often the file was sent
    downloads: usize,
}

impl Published {
    fn new(body: Vec<u8>, etag: Option<&'static str>, last_modified: Option<&'static str>) -> Self {
        Self(Arc::new(Mutex::new(PublishedFile {
            body,
            etag,
            last_modified,
            ignores_conditions: false,
            downloads: 0,
        })))
    }

    fn ignoring_conditions(self) -> Self {
        self.0.lock().unwrap().ignores_conditions = true;
        self
    }

    fn replace(&self, body: Vec<u8>, etag: Option<&'static str>) {
        let mut file = self.0.lock().unwrap();
        file.body = body;
        file.etag = etag;
    }

    fn downloads(&self) -> usize {
        self.0.lock().unwrap().downloads
    }

    async fn serve(&self) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(DOWNLOAD_PATH))
            .and(query_param("key", QUERY_TOKEN))
            .respond_with(self.clone())
            .mount(&server)
            .await;
        server
    }
}

impl Respond for Published {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut file = self.0.lock().unwrap();
        let sent = |name: &str| {
            request
                .headers
                .get(name)
                .and_then(|value| value.to_str().ok())
        };

        // An entity tag is what decides if the request has one
        let is_unchanged = match sent("if-none-match") {
            Some(etag) => file.etag == Some(etag),
            None => file.last_modified.is_some() && file.last_modified == sent("if-modified-since"),
        };

        if is_unchanged && !file.ignores_conditions {
            return ResponseTemplate::new(304);
        }

        file.downloads += 1;

        let mut response = file_response(file.body.clone());
        if let Some(etag) = file.etag {
            response = response.insert_header("etag", etag);
        }
        if let Some(last_modified) = file.last_modified {
            response = response.insert_header("last-modified", last_modified);
        }
        response
    }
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

fn san_diego_lookup(db: &Database) -> Option<String> {
    let record: serde_json::Value =
        serde_json::from_str(&lookup(db, LookupType::City, "214.78.120.1")).unwrap();

    record["city"]["names"]["en"].as_str().map(str::to_string)
}

/// The message of an error. Neither it nor an error nested in it may give a token of the URL
/// away, printed either way. No `reqwest` error is among them: it names URLs.
fn message(error: &BoxError) -> String {
    let mut nested: Option<&(dyn std::error::Error + 'static)> = Some(error.as_ref());

    while let Some(error) = nested {
        assert!(!error.is::<reqwest::Error>(), "{error:?}");
        for text in [
            error.to_string(),
            format!("{error:?}"),
            format!("{error:#?}"),
        ] {
            assert!(!text.contains(PATH_TOKEN), "{text}");
            assert!(!text.contains(QUERY_TOKEN), "{text}");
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

/// The message of the error that a fetch ends with when the server answers with `body`. Nothing
/// may be staged as a version then.
async fn fetch_error(body: Vec<u8>) -> String {
    let server = server_with(file_response(body), 1).await;
    let (fetched, versions) = fetch(&source(&server)).await;

    let message = message(&fetched.unwrap_err());

    assert_eq!(dir_names(versions.path()), vec![".staging"], "{message}");
    for name in dir_names(&versions.path().join(".staging")) {
        assert!(!name.starts_with(NAME), "{name}: {message}");
    }

    message
}

fn bin_db() -> Vec<u8> {
    bin::db11(BIN_DATE).build()
}

/// Bytes that do not compress (xorshift), so a file of them is as large as it looks
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;

    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The fingerprint that validators are stored with: FNV-1a of 64 bits of the URL they are of
fn fingerprint(url: &str) -> String {
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });

    format!("{hash:016x}")
}

/// The validator file of a download from `server`
fn stored(server: &MockServer, validators: &str) -> String {
    format!("url: {}\n{validators}", fingerprint(&url(server)))
}

/// The conditional headers of the request number `index` that `server` received
async fn conditions(server: &MockServer, index: usize) -> (Option<String>, Option<String>) {
    let requests = server.received_requests().await.unwrap();
    let sent = |name: &str| {
        requests[index]
            .headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_string())
    };

    (sent("if-none-match"), sent("if-modified-since"))
}

async fn request_count(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// Waits until `server` has received `requests` requests, for a few seconds at most
async fn received(server: &MockServer, requests: usize) -> bool {
    for _ in 0..500 {
        if request_count(server).await >= requests {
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

#[test]
fn test_names_and_paths() {
    let dir = TempDir::new().unwrap();

    for name in ["geo-db", "Geo-DB", "GEO-DB"] {
        let source = common::url_source(name, "https://download.example.com/db.mmdb");

        // A name is lower case, however it is written
        assert_eq!(source.name(), NAME);
        // Whatever the download holds, nothing but the update interval holds a check back
        assert_eq!(source.min_age_secs(), 0);
        assert_eq!(source.min_fetch_interval_secs(), 0);
        // Nothing is there to look at: a directory that does not exist and an empty one
        assert_eq!(
            source.db_file(Path::new("/db/version")),
            Path::new("/db/version/geo-db.mmdb")
        );
        assert_eq!(source.db_file(dir.path()), dir.path().join(MMDB_FILE));
    }

    let source = common::url_source(NAME, "https://download.example.com/db.mmdb");

    // The format is the one of the file that is there
    std::fs::write(dir.path().join(BIN_FILE), b"bin").unwrap();
    assert_eq!(source.db_file(dir.path()), dir.path().join(BIN_FILE));

    std::fs::write(dir.path().join(MMDB_FILE), b"mmdb").unwrap();
    assert_eq!(source.db_file(dir.path()), dir.path().join(MMDB_FILE));

    // Only a file is a database file
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(BIN_FILE)).unwrap();
    assert_eq!(source.db_file(dir.path()), dir.path().join(MMDB_FILE));
}

#[test]
fn test_debug_does_not_print_the_url() {
    let source = Source::Url(UrlSource::new(url_config(
        NAME,
        "https://us3r:p4ssword@download.example.com:8443/p4thT0ken/db.mmdb?key=qu3ryS3cret#fr4g",
    )));

    let debug = format!("{source:?} {source:#?}");

    assert!(debug.contains(NAME), "{debug}");
    assert!(
        debug.contains("https://download.example.com:8443/<redacted>"),
        "{debug}"
    );
    for secret in [
        PATH_TOKEN,
        QUERY_TOKEN,
        "us3r",
        "p4ssword",
        "db.mmdb",
        "key",
        "fr4g",
    ] {
        assert!(!debug.contains(secret), "{secret}: {debug}");
    }
}

#[tokio::test]
async fn test_database_debug_does_not_print_the_url() {
    let dir = TempDir::new().unwrap();
    let server = server_with(file_response(city_mmdb()), 1).await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let debug = format!("{db:?}");

    assert!(debug.contains(NAME), "{debug}");
    assert!(!debug.contains(PATH_TOKEN), "{debug}");
    assert!(!debug.contains(QUERY_TOKEN), "{debug}");
    assert!(!debug.contains("key="), "{debug}");
}

/// From the environment to the request
#[tokio::test]
async fn test_source_from_config() {
    let server = server_with(file_response(gzip(&city_mmdb())), 1).await;
    let url = url(&server);
    let config = Config::from_lookup(|key| match key {
        "DB_PROVIDER" => Some("url".to_string()),
        "DB_NAME" => Some("Geo-DB".to_string()),
        "DB_DOWNLOAD_URL" => Some(url.clone()),
        _ => None,
    })
    .unwrap();

    let source = Source::from(config.provider);

    assert_eq!(source.name(), NAME);

    let (fetched, _versions) = fetch(&source).await;

    assert_eq!(fetched.unwrap().unwrap().version_dir, VERSION_DIR);
}

/// What a download is, is told from its content. Each kind is installed under the name and with
/// the extension that selects its engine, and found again by a second start.
#[tokio::test]
async fn test_init_installs_and_serves_every_kind_of_download() {
    use EntryType::Regular;

    let (mmdb, bin) = (city_mmdb(), bin_db());
    let (first_half, second_half) = mmdb.split_at(mmdb.len() / 2);
    let mmdb_tar = tar_archive(&[
        ("GeoLite2-City_20240108/README.txt", Regular, b"readme"),
        ("GeoLite2-City_20240108/GeoLite2-City.mmdb", Regular, &mmdb),
        ("GeoLite2-City_20240108/LICENSE.txt", Regular, b"license"),
    ]);
    let bin_tar = tar_archive(&[
        ("./LICENSE_LITE.TXT", Regular, b"license"),
        ("./IP2LOCATION-LITE-DB11.BIN", Regular, &bin),
    ]);

    for (kind, body, is_bin) in [
        ("an MMDB file", mmdb.clone(), false),
        ("a BIN file", bin.clone(), true),
        ("gzip of an MMDB file", gzip(&mmdb), false),
        ("gzip of a BIN file", gzip(&bin), true),
        (
            "gzip in two streams",
            [gzip(first_half), gzip(second_half)].concat(),
            false,
        ),
        ("tar.gz with an MMDB file", gzip(&mmdb_tar), false),
        ("tar.gz with a BIN file", gzip(&bin_tar), true),
        ("tar with an MMDB file", mmdb_tar.clone(), false),
        ("tar with a BIN file", bin_tar.clone(), true),
        (
            "ZIP with an MMDB file",
            ip2location_archive("dir/IP2LOCATION-LITE-DB11.MMDB", &mmdb),
            false,
        ),
        (
            "ZIP with a BIN file",
            ip2location_archive("IP2LOCATION-LITE-DB11.BIN", &bin),
            true,
        ),
    ] {
        let (version_dir, db_file, database, build_epoch) = if is_bin {
            (BIN_VERSION_DIR, BIN_FILE, &bin, BIN_BUILD_EPOCH)
        } else {
            (VERSION_DIR, MMDB_FILE, &mmdb, u64::from(CITY_BUILD_EPOCH))
        };
        let dir = TempDir::new().unwrap();
        // One request: the second start finds the database
        let server = server_with(file_response(body), 1).await;

        for _ in 0..2 {
            let db = Database::init(source(&server), path_str(&dir), false)
                .await
                .unwrap();

            assert_eq!(db.name(), NAME, "{kind}");
            assert_eq!(db.current().base_path, dir.path().join(version_dir));
            assert_eq!(db.current().build_epoch(), build_epoch, "{kind}");
            assert_eq!(dir_names(dir.path()), vec![version_dir], "{kind}");
            assert_eq!(dir_names(&dir.path().join(version_dir)), vec![db_file]);
            assert_eq!(
                &std::fs::read(dir.path().join(version_dir).join(db_file)).unwrap(),
                database,
                "{kind}"
            );

            if is_bin {
                for lookup_type in [LookupType::Ip2Location, LookupType::Raw] {
                    assert_eq!(
                        lookup(&db, lookup_type, "8.8.8.8"),
                        bin::DB11_MOUNTAIN_VIEW,
                        "{kind}"
                    );
                }
                assert_eq!(lookup(&db, LookupType::City, "8.8.8.8"), "null");
            } else {
                assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
                assert_eq!(
                    lookup(&db, LookupType::Raw, "214.78.120.1"),
                    lookup(&db, LookupType::City, "214.78.120.1"),
                    "{kind}"
                );
            }
        }
    }
}

#[tokio::test]
async fn test_fetch_leaves_the_version_dir_in_staging() {
    let server = server_with(
        file_response(gzip(&city_mmdb())).insert_header("etag", "\"v1\""),
        1,
    )
    .await;
    let source = source(&server);

    let (fetched, versions) = fetch(&source).await;
    let fetched = fetched.unwrap().unwrap();
    let staging = versions.path().join(".staging");

    assert_eq!(fetched.version_dir, VERSION_DIR);
    assert_eq!(fetched.db_file, staging.join(VERSION_DIR).join(MMDB_FILE));
    assert_eq!(fetched.db_file, source.db_file(&staging.join(VERSION_DIR)));
    assert_eq!(std::fs::read(&fetched.db_file).unwrap(), city_mmdb());
    // The download is gone, and installing is not up to the source
    assert_eq!(dir_names(&staging), vec![VERSION_DIR]);
    assert_eq!(
        dir_names(&staging.join(VERSION_DIR)),
        vec![MMDB_FILE, VALIDATORS_FILE]
    );
    assert_eq!(dir_names(versions.path()), vec![".staging"]);
}

/// A database file is found in an archive by its extension, wherever it is, and its content is
/// what says which format a file without a name has
#[tokio::test]
async fn test_fetch_finds_the_database_file() {
    let mmdb = city_mmdb();
    let long_name = format!("{}/x.mmdb", "directory".repeat(20));
    let mut long_named = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(mmdb.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    long_named
        .append_data(&mut header, &long_name, &mmdb[..])
        .unwrap();

    for body in [
        gzip(&tar_archive(&[
            ("mmdb", EntryType::Regular, b"not a database"),
            ("x.mmdb.txt", EntryType::Regular, b"not a database"),
            ("a/b/c/X.Y.MMDB", EntryType::Regular, &mmdb),
            ("mmdb/readme.txt", EntryType::Regular, b"not a database"),
        ])),
        gzip(&tar_archive(&[(
            "name with spaces.Mmdb",
            EntryType::Regular,
            &mmdb,
        )])),
        // A name of more than a hundred characters is an entry of its own in front of the file
        gzip(&long_named.into_inner().unwrap()),
        zip_archive(&[("x.csv", b"not a database"), ("./X.MMDB", &mmdb)]),
    ] {
        let server = server_with(file_response(body), 1).await;

        let (fetched, _versions) = fetch(&source(&server)).await;
        let fetched = fetched.unwrap().unwrap();

        assert_eq!(fetched.version_dir, VERSION_DIR);
        assert_eq!(fetched.db_file.file_name().unwrap(), MMDB_FILE);
        assert_eq!(std::fs::read(&fetched.db_file).unwrap(), mmdb);
    }
}

/// A server that fails often says so with status 200 and a text in place of the file
#[tokio::test]
async fn test_fetch_reports_what_the_server_answered() {
    let long_page = format!(
        "<!DOCTYPE html>\n<html>\n  <head><title>503</title></head>\n  <body>{}</body></html>",
        "Service Unavailable. ".repeat(100)
    );

    for (body, answer) in [
        ("NO PERMISSION", "NO PERMISSION"),
        (
            "<html>\n\t<body>\n\t\t<h1>Bad\u{7} Gateway</h1>\u{1b}[2J\n\t</body>\n</html>\n",
            "<html> <body> <h1>Bad Gateway</h1> [2J </body> </html>",
        ),
        (
            "{\"error\": \"monthly quota exceeded\"}",
            "{\"error\": \"monthly quota exceeded\"}",
        ),
        ("", "nothing"),
        ("PK", "PK"),
        ("\u{1f}", "nothing"),
    ] {
        assert_eq!(
            fetch_error(body.as_bytes().to_vec()).await,
            format!("The download server sent no database, it answered: {answer}")
        );
    }

    let message = fetch_error(long_page.into_bytes()).await;

    assert!(
        message.starts_with(
            "The download server sent no database, it answered: \
             <!DOCTYPE html> <html> <head><title>503</title></head> <body>Service Unavailable. "
        ),
        "{message}"
    );
    assert!(message.len() < 300, "{message}");
}

/// A download that is neither an archive nor text nor a database file
#[tokio::test]
async fn test_fetch_rejects_an_unknown_download() {
    const NEITHER: &str =
        "The download is neither an MMDB file nor an IP2Location BIN file, it starts with: ";

    for (body, start) in [
        (
            b"MZ\x90\x00\x03\x00executable".to_vec(),
            "MZ\u{fffd} executable",
        ),
        (b"\x00\x00\x00\x00".to_vec(), "nothing"),
        (b"%PDF-1.7\n\x00\x01\x1b[2J".to_vec(), "%PDF-1.7 [2J"),
        // What a gzip file holds is no more trusted than the file itself
        (gzip(b"NO PERMISSION"), "NO PERMISSION"),
        (gzip(b""), "nothing"),
        // An empty ZIP archive has another signature
        (b"PK\x05\x06\x00\x00\x00\x00".to_vec(), "PK"),
    ] {
        let message = fetch_error(body).await;

        assert!(message.starts_with(NEITHER), "{message}");
        assert!(message[NEITHER.len()..].starts_with(start), "{message}");
        assert!(message.len() < NEITHER.len() + 1000, "{message}");
    }

    // Packed twice. A gzip file is unpacked once, and what it holds is no archive.
    for (body, message) in [
        (
            gzip(&gzip(&city_mmdb())),
            "The download is a gzip file of another gzip file, which is not supported",
        ),
        (
            gzip(&zip_archive(&[("x.mmdb", &city_mmdb())])),
            "The download is a gzip file of a ZIP archive, which is not supported",
        ),
    ] {
        assert_eq!(fetch_error(body).await, message);
    }

    // An MMDB file is known by the marker at its end, a BIN file by its header. The engine
    // checks what is behind them.
    let mut cut_off = city_mmdb();
    cut_off.truncate(cut_off.len() - 20);
    let mut no_bin = bin_db();
    no_bin.truncate(100);

    for (body, is_mmdb) in [
        (cut_off.clone(), true),
        (gzip(&cut_off), true),
        (no_bin.clone(), false),
        (gzip(&no_bin), false),
    ] {
        let server = server_with(file_response(body), 1).await;

        let (fetched, versions) = fetch(&source(&server)).await;
        let err = fetched.unwrap_err();

        assert_eq!(err.is::<maxminddb::MaxMindDbError>(), is_mmdb, "{err:?}");
        assert_eq!(
            message(&err).starts_with("Invalid IP2Location BIN file: "),
            !is_mmdb,
            "{err}"
        );
        assert_eq!(dir_names(versions.path()), vec![".staging"]);
    }
}

/// A server that echoes the request does not get a token of the URL into the log, whether it
/// answers with text or with something else. The host is no secret.
#[tokio::test]
async fn test_fetch_redacts_an_echoed_url() {
    for (pack, start) in [
        (
            (|text: &[u8]| text.to_vec()) as fn(&[u8]) -> Vec<u8>,
            "The download server sent no database, it answered: ",
        ),
        (
            |text: &[u8]| [b"\0", text].concat(),
            "The download is neither an MMDB file nor an IP2Location BIN file, it starts with: ",
        ),
        (
            |text: &[u8]| gzip(text),
            "The download is neither an MMDB file nor an IP2Location BIN file, it starts with: ",
        ),
    ] {
        let server = MockServer::start().await;
        let uri = server.uri();
        let echo = format!(
            "<p>Not found: {DOWNLOAD_PATH}?key={QUERY_TOKEN}</p> <p>{PATH_TOKEN}</p> \
             <p>key {QUERY_TOKEN}</p> <p>{uri}</p> <p>{uri}{DOWNLOAD_PATH}?key={QUERY_TOKEN}</p>"
        );
        Mock::given(method("GET"))
            .respond_with(file_response(pack(echo.as_bytes())))
            .expect(1)
            .mount(&server)
            .await;

        let (fetched, _versions) = fetch(&source(&server)).await;

        assert_eq!(
            message(&fetched.unwrap_err()),
            format!(
                "{start}<p>Not found: <redacted></p> <p><redacted></p> <p>key <redacted></p> \
                 <p>{uri}</p> <p><redacted></p>"
            )
        );
    }
}

/// A server does not have to echo the URL as it was sent: less than a part of it, in other
/// case, or encoded in another way. A part of less than four characters is not looked for.
#[tokio::test]
async fn test_fetch_redacts_what_a_server_makes_of_the_url() {
    for (echo, answer) in [
        ("Unknown key S3CRETT0KEN123", "Unknown key <redacted>"),
        ("Unknown key s3crett0ken123.", "Unknown key <redacted>."),
        ("No file /DL/S3crett0ken123.MMDB.GZ", "No file <redacted>"),
        (
            "No file %2Fdl%2fS3CRETT0KEN123.mmdb.gz",
            "No file <redacted>",
        ),
        ("Bad key Qu3ry%2fS3cret+two!", "Bad key <redacted>!"),
        ("Bad key Qu3ry%2FS3cret%20two!", "Bad key <redacted>!"),
        ("Bad key qu3ry/s3cret two!", "Bad key <redacted>!"),
        ("Bad key QU3RY, s3CRET", "Bad key <redacted>, <redacted>"),
        ("Bad user us3r:P4SSW0RD", "Bad user <redacted>:<redacted>"),
        (
            "No dl, no gz, no key, no two",
            "No dl, no gz, no key, no two",
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(file_response(echo.as_bytes().to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let url = format!(
            "http://us3r:p4ssw0rd@{}/dl/S3CRETT0KEN123.mmdb.gz?key=Qu3ry%2FS3cret+two",
            server.address()
        );

        let (fetched, _versions) = fetch(&common::url_source(NAME, &url)).await;

        assert_eq!(
            fetched.unwrap_err().to_string(),
            format!("The download server sent no database, it answered: {answer}")
        );
    }
}

/// Where plain http is allowed, anyone on the way can answer for the server. A redirect that
/// leaves the host and port of the URL is not followed, wherever it leads.
#[tokio::test]
async fn test_fetch_does_not_leave_the_server_over_http() {
    let internal = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string("{\"SecretAccessKey\": \"internal\"}"),
        )
        .expect(0)
        .mount(&internal)
        .await;

    // None of them leaves this machine if it is followed after all
    for target in ["another port", "another name", "another address", "https"] {
        let server = MockServer::start().await;
        let location = match target {
            "another port" => format!("{}/latest/meta-data/", internal.uri()),
            // The same server, and it is not known to be
            "another name" => format!(
                "http://localhost:{}{DOWNLOAD_PATH}?key={QUERY_TOKEN}",
                server.address().port()
            ),
            "another address" => format!(
                "http://127.0.0.2:{}/latest/meta-data/",
                server.address().port()
            ),
            _ => format!("https://{}/db.mmdb", internal.address()),
        };
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", location.as_str()))
            .expect(1)
            .mount(&server)
            .await;
        let source = source(&server);

        let (fetched, versions) = fetch(&source).await;

        assert_eq!(
            message(&fetched.unwrap_err()),
            "error following redirect: the target is another host or port, which is only \
             followed for an https URL without DB_DOWNLOAD_ALLOW_HTTP=true",
            "{target}"
        );
        assert!(dir_names(&versions.path().join(".staging")).is_empty());
        assert_eq!(source.min_fetch_interval_secs(), 0);
    }
}

#[tokio::test]
async fn test_fetch_reports_a_bad_status() {
    for (status, expected) in [
        (403, "Bad download response status code: 403 Forbidden"),
        (404, "Bad download response status code: 404 Not Found"),
        (
            500,
            "Bad download response status code: 500 Internal Server Error",
        ),
        // Nothing was asked that this could be the answer to
        (304, "Bad download response status code: 304 Not Modified"),
    ] {
        // Not even a database is taken from such a response
        let body = format!("{DOWNLOAD_PATH}?key={QUERY_TOKEN}").into_bytes();
        let body = if status == 304 { vec![] } else { body };
        let server = server_with(ResponseTemplate::new(status).set_body_bytes(body), 1).await;
        let source = source(&server);

        let (fetched, versions) = fetch(&source).await;

        assert_eq!(message(&fetched.unwrap_err()), expected);
        assert!(dir_names(&versions.path().join(".staging")).is_empty());
        // Nothing was downloaded, so the next attempt is not held back
        assert_eq!(source.min_fetch_interval_secs(), 0);
    }
}

/// The download is redirected to a storage host, which is not told the URL it came from
#[tokio::test]
async fn test_fetch_follows_a_redirect() {
    let versions = TempDir::new().unwrap();
    let staging = versions.path().join(".staging");
    let installed = versions.path().join("geo-db_20230101");
    std::fs::create_dir(&staging).unwrap();
    std::fs::create_dir(&installed).unwrap();

    let server = server_with(
        ResponseTemplate::new(302).insert_header("location", "/storage/db.gz?signature=abc"),
        1,
    )
    .await;
    std::fs::write(
        installed.join(VALIDATORS_FILE),
        stored(&server, "etag: \"v0\"\n"),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/storage/db.gz"))
        .and(query_param("signature", "abc"))
        .respond_with(file_response(gzip(&city_mmdb())))
        .expect(1)
        .mount(&server)
        .await;

    let fetched = source(&server).fetch(&staging, Some(versions.path())).await;

    assert_eq!(fetched.unwrap().unwrap().version_dir, VERSION_DIR);

    let requests = server.received_requests().await.unwrap();
    let storage_request = &requests[1];

    assert_eq!(storage_request.url.path(), "/storage/db.gz");
    for token in [PATH_TOKEN, QUERY_TOKEN] {
        assert!(!storage_request.url.as_str().contains(token));
        for (name, value) in &storage_request.headers {
            assert!(
                !value.to_str().unwrap().contains(token),
                "{name}: {value:?}"
            );
        }
    }
    assert!(storage_request.headers.get("referer").is_none());
    // The host that has the file is the one that can tell if it has changed
    assert_eq!(
        conditions(&server, 1).await,
        (Some("\"v0\"".to_string()), None)
    );
}

/// `reqwest` names the URL in its errors, also in the ones nested in them
#[tokio::test]
async fn test_fetch_errors_do_not_name_the_url() {
    // Redirected to itself until `reqwest` gives up
    let server = MockServer::start().await;
    let location = format!("{DOWNLOAD_PATH}?key={QUERY_TOKEN}");
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", location.as_str()))
        .mount(&server)
        .await;

    let (fetched, _versions) = fetch(&source(&server)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "error following redirect: too many redirects"
    );
    // As often as `reqwest` follows without a policy of Atlas
    assert_eq!(request_count(&server).await, 11);

    // Redirected to a URL that cannot be requested, with the tokens in it
    for location in [
        format!("ftp://127.0.0.1:1/{PATH_TOKEN}?key={QUERY_TOKEN}"),
        format!("http://[::1/{PATH_TOKEN}?key={QUERY_TOKEN}"),
        format!("//{PATH_TOKEN}:{QUERY_TOKEN}@:1/"),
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
    let source = common::url_source(
        NAME,
        &format!("http://127.0.0.1:{closed_port}{DOWNLOAD_PATH}?key={QUERY_TOKEN}"),
    );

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
        file_response(city_mmdb()).set_delay(Duration::from_secs(30)),
        1,
    )
    .await;
    let source = UrlSource::new(url_config(NAME, &url(&server)))
        .with_download_timeout(Duration::from_millis(200));
    let started = std::time::Instant::now();

    let (fetched, _versions) = fetch(&Source::Url(source)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "error sending request: timed out"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A server that sends a byte now and then keeps every read within its time limit. The limit of
/// the whole download is what ends it.
#[tokio::test]
async fn test_fetch_cuts_off_a_download_that_drips() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let _ = stream.read(&mut request).await.unwrap();

        stream
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100000000\r\n\r\n")
            .await
            .unwrap();
        // The start of a database file, so the download is saved
        stream.write_all(&[0; 2048]).await.unwrap();

        let mut dripped = 0;
        // Until the client hangs up, which it does long before this server would
        while dripped < 1000 && stream.write_all(&[0]).await.is_ok() {
            dripped += 1;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        dripped
    });
    let source = UrlSource::new(url_config(
        NAME,
        &format!("http://{address}{DOWNLOAD_PATH}?key={QUERY_TOKEN}"),
    ))
    .with_download_timeout(Duration::from_millis(600));
    let started = std::time::Instant::now();

    let (fetched, versions) = fetch(&Source::Url(source)).await;

    assert_eq!(
        message(&fetched.unwrap_err()),
        "error decoding response body: timed out"
    );
    assert!(started.elapsed() >= Duration::from_millis(600));
    assert!(started.elapsed() < Duration::from_secs(10));
    // The body was on its way when the time was up
    let dripped = tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    assert!((5..1000).contains(&dripped), "{dripped}");
    for name in dir_names(&versions.path().join(".staging")) {
        assert!(!name.starts_with(NAME), "{name}");
    }
}

/// A source can be built without `Config`, which checks the URL and the name
#[tokio::test]
async fn test_fetch_rejects_an_insecure_url() {
    for (url, expected) in [
        (
            "http://download.example.com/p4thT0ken/db.mmdb?key=qu3ryS3cret",
            "insecure URL scheme \"http\", use https or set DB_DOWNLOAD_ALLOW_HTTP=true",
        ),
        (
            "ftp://download.example.com/p4thT0ken/db.mmdb?key=qu3ryS3cret",
            "unsupported URL scheme \"ftp\", use https",
        ),
        ("p4thT0ken/qu3ryS3cret", "relative URL without a base"),
    ] {
        let (fetched, versions) = fetch(&common::url_source(NAME, url)).await;

        assert_eq!(message(&fetched.unwrap_err()), expected);
        assert!(dir_names(&versions.path().join(".staging")).is_empty());
    }
}

#[tokio::test]
async fn test_fetch_rejects_an_invalid_name() {
    let outside = TempDir::new().unwrap();

    for name in ["../x", "a/b", "", ".", "..", "geo db", "geo_db", "-geo"] {
        let server = server_with(file_response(city_mmdb()), 0).await;
        let staging = outside.path().join("db").join(".staging");
        std::fs::create_dir_all(&staging).unwrap();

        let err = common::url_source(name, &url(&server))
            .fetch(&staging, None)
            .await
            .unwrap_err();

        assert_eq!(
            message(&err),
            format!(
                "Invalid DB_NAME value: {name:?}, a database name has at most 64 letters, \
                 digits and hyphens and starts with a letter or a digit"
            )
        );
        assert!(dir_names(&staging).is_empty());
        assert_eq!(dir_names(outside.path()), vec!["db"]);
    }
}

#[tokio::test]
async fn test_fetch_rejects_an_archive_without_a_database_file() {
    use EntryType::Regular;

    for body in [
        gzip(&tar_archive(&[("README.txt", Regular, b"readme")])),
        gzip(&tar_archive(&[
            ("x.mmdb.txt", Regular, b"text"),
            ("mmdb", Regular, b"text"),
            ("x.mmdb/readme.txt", Regular, b"text"),
            ("GeoLite2-City.csv", Regular, b"csv"),
        ])),
        tar_archive(&[("README.txt", Regular, b"readme")]),
        zip_archive(&[("README.txt", b"readme")]),
    ] {
        assert_eq!(
            fetch_error(body).await,
            "Failed to extract archive: no database file found"
        );
    }
}

/// Which of them is the database is not for Atlas to guess
#[tokio::test]
async fn test_fetch_rejects_an_archive_with_two_database_files() {
    use EntryType::Regular;

    let (mmdb, bin) = (city_mmdb(), bin_db());

    for body in [
        gzip(&tar_archive(&[
            ("a.mmdb", Regular, &mmdb),
            ("b.mmdb", Regular, &mmdb),
        ])),
        gzip(&tar_archive(&[
            ("a.mmdb", Regular, &mmdb),
            ("README.txt", Regular, b"readme"),
            ("dir/a.MMDB", Regular, &mmdb),
        ])),
        gzip(&tar_archive(&[
            ("a.mmdb", Regular, &mmdb),
            ("a.BIN", Regular, &bin),
        ])),
        // In a tar archive the later entry of a name replaces the earlier one
        gzip(&tar_archive(&[
            ("a.mmdb", Regular, &mmdb),
            ("a.mmdb", Regular, b"garbage"),
        ])),
        tar_archive(&[("a.bin", Regular, &bin), ("b.bin", Regular, &bin)]),
        zip_archive(&[("a.mmdb", &mmdb), ("b.bin", &bin)]),
    ] {
        assert_eq!(
            fetch_error(body).await,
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
    ] {
        let tar = tar_archive(&[
            ("README.txt", EntryType::Regular, b"readme"),
            (db_name, EntryType::Regular, &city_mmdb()),
        ]);

        for body in [gzip(&tar), tar, ip2location_archive(db_name, &city_mmdb())] {
            assert_eq!(
                fetch_error(body).await,
                "Refusing to extract a database file with an unsafe path",
                "{db_name:?}"
            );
            assert!(dir_names(outside.path()).is_empty());
        }
    }
}

/// Only a regular file is a database file, whatever a link, a device or a directory is called.
/// None of them is created, and no other file of the archive is written anywhere.
#[tokio::test]
async fn test_fetch_writes_nothing_but_the_database_file() {
    let outside = TempDir::new().unwrap();
    let outside_file = format!("{}/evil.txt", outside.path().display());
    let mmdb = city_mmdb();
    let entries: &[(&str, EntryType, &[u8])] = &[
        ("a.mmdb", EntryType::Symlink, b"/etc/passwd"),
        ("b.mmdb", EntryType::Link, b"/etc/passwd"),
        ("c.mmdb", EntryType::Char, b""),
        ("d.bin", EntryType::Block, b""),
        ("e.bin", EntryType::Fifo, b""),
        ("f.mmdb", EntryType::Directory, b""),
        ("g.mmdb/", EntryType::Directory, b""),
        // These would leave the directory if they were extracted
        ("../evil.txt", EntryType::Regular, b"evil"),
        ("../../../../../../evil.txt", EntryType::Regular, b"evil"),
        (outside_file.as_str(), EntryType::Regular, b"evil"),
        ("geo-db.mmdb", EntryType::Symlink, b"/etc/passwd"),
        (
            "link",
            EntryType::Symlink,
            outside.path().to_str().unwrap().as_bytes(),
        ),
        ("link/evil.txt", EntryType::Regular, b"evil"),
    ];

    for compress in [false, true] {
        let pack = |entries: &[(&str, EntryType, &[u8])]| {
            let tar = tar_archive(entries);
            if compress { gzip(&tar) } else { tar }
        };

        assert_eq!(
            fetch_error(pack(entries)).await,
            "Failed to extract archive: no database file found"
        );

        // And they are not in the way of the one file
        let with_database = [entries, &[("x.mmdb", EntryType::Regular, &mmdb[..])]].concat();
        let server = server_with(file_response(pack(&with_database)), 1).await;

        let (fetched, versions) = fetch(&source(&server)).await;
        let fetched = fetched.unwrap().unwrap();
        let staging = versions.path().join(".staging");

        assert_eq!(std::fs::read(&fetched.db_file).unwrap(), mmdb);
        assert!(!fetched.db_file.is_symlink());
        assert_eq!(dir_names(&staging), vec![VERSION_DIR]);
        assert_eq!(dir_names(&staging.join(VERSION_DIR)), vec![MMDB_FILE]);
        assert_eq!(dir_names(versions.path()), vec![".staging"]);
        assert!(dir_names(outside.path()).is_empty());
    }
}

#[tokio::test]
async fn test_fetch_rejects_a_corrupt_archive() {
    let gz = gzip(&city_mmdb());
    let mut damaged = gz.clone();
    for byte in &mut damaged[200..300] {
        *byte = !*byte;
    }

    for body in [
        gz[..gz.len() - 1].to_vec(),
        gz[..gz.len() / 2].to_vec(),
        gz[..12].to_vec(),
        b"\x1f\x8b".to_vec(),
        b"\x1f\x8b and then something else".to_vec(),
        damaged,
        // A second stream that is none
        [&gz[..], b"trailing garbage"].concat(),
    ] {
        let message = fetch_error(body).await;

        assert!(
            message.starts_with("Failed to unpack the download: "),
            "{message}"
        );
    }

    let tar = tar_archive(&[
        ("README.txt", EntryType::Regular, b"readme"),
        ("x.mmdb", EntryType::Regular, &city_mmdb()),
    ]);
    // The checksum of the second header
    let mut other_checksum = tar.clone();
    other_checksum[1024 + 148..1024 + 156].copy_from_slice(b"0000000\0");
    // `tar` quotes the name of an entry whose size it cannot read, which is not passed on
    let mut odd_name = tar_archive(&[("x\u{1b}[2J\n.mmdb", EntryType::Regular, b"database")]);
    odd_name[124..136].copy_from_slice(b"not a number");
    odd_name[148..156].fill(b' ');
    let checksum: u32 = odd_name[..512].iter().map(|byte| u32::from(*byte)).sum();
    odd_name[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());

    let message = fetch_error(gzip(&odd_name)).await;

    assert_eq!(
        message,
        "Failed to read archive: one of its headers cannot be read"
    );

    for tar in [
        tar[..tar.len() / 2].to_vec(),
        tar[..600].to_vec(),
        other_checksum,
        odd_name,
    ] {
        for body in [gzip(&tar), tar] {
            let message = fetch_error(body).await;

            assert!(
                message.starts_with("Failed to read archive: ")
                    || message.starts_with("Failed to extract archive: "),
                "{message}"
            );
            assert!(!message.contains(|c: char| c.is_control()), "{message:?}");
        }
    }

    // The archive is fine, the database in it is not one
    for body in [
        gzip(&tar_archive(&[("x.mmdb", EntryType::Regular, b"garbage")])),
        zip_archive(&[("x.mmdb", b"garbage")]),
    ] {
        let server = server_with(file_response(body), 1).await;

        let (fetched, _versions) = fetch(&source(&server)).await;
        let err = fetched.unwrap_err();

        assert!(err.is::<maxminddb::MaxMindDbError>(), "{err:?}");
    }
}

/// A small download can hold a file that fills the volume
#[tokio::test]
async fn test_fetch_limits_the_unpacked_size() {
    const LIMIT: u64 = 4096;

    let megabyte = vec![0; 1024 * 1024];
    let small = city_mmdb();

    for (kind, body, expected) in [
        (
            "gzip",
            gzip(&megabyte),
            "Refusing to unpack more than 4096 bytes",
        ),
        // The database file of an archive, by the size that its header claims
        (
            "tar.gz",
            gzip(&tar_archive(&[("x.mmdb", EntryType::Regular, &megabyte)])),
            "Refusing to extract a database file of more than 4096 bytes",
        ),
        (
            "ZIP",
            zip_archive(&[("x.mmdb", &megabyte)]),
            "Refusing to extract a database file of more than 4096 bytes",
        ),
        // Another file of an archive is unpacked to be skipped, and counted
        (
            "tar.gz with a large file in front",
            gzip(&tar_archive(&[
                ("README.txt", EntryType::Regular, &megabyte),
                ("x.mmdb", EntryType::Regular, &small[..1000]),
            ])),
            "Refusing to unpack more than 4096 bytes",
        ),
        (
            "tar.gz with a large file behind",
            gzip(&tar_archive(&[
                ("x.mmdb", EntryType::Regular, &small[..1000]),
                ("README.txt", EntryType::Regular, &megabyte),
            ])),
            "Refusing to unpack more than 4096 bytes",
        ),
    ] {
        assert!((body.len() as u64) < LIMIT, "{kind}");

        let server = server_with(file_response(body), 1).await;
        let (fetched, versions) = fetch(&limited_source(&server, LIMIT)).await;

        assert_eq!(message(&fetched.unwrap_err()), expected, "{kind}");

        let extracted = versions.path().join(".staging/extracted");

        for name in dir_names(&extracted) {
            let len = std::fs::metadata(extracted.join(&name)).unwrap().len();

            assert!(len <= LIMIT, "{kind}: {name} has {len} bytes");
        }
    }
}

/// Counted while the file arrives: in what is read to tell what it is, and in what follows
#[tokio::test]
async fn test_fetch_limits_the_download_size() {
    for limit in [512, 4096, 512 * 1024] {
        // Not text, and no archive
        let mut body = noise(2 * limit);
        body[..4].fill(0);
        let server = server_with(file_response(body), 1).await;

        let (fetched, versions) = fetch(&limited_source(&server, limit as u64)).await;

        assert_eq!(
            message(&fetched.unwrap_err()),
            format!("Refusing to download a file of more than {limit} bytes")
        );

        let saved = versions.path().join(".staging/download");

        assert!(std::fs::metadata(saved).unwrap().len() <= limit as u64);
    }
}

/// The limit is on the size itself: a database of exactly that size is taken
#[tokio::test]
async fn test_fetch_size_limit_is_inclusive() {
    let mmdb = city_mmdb();
    let size = mmdb.len() as u64;

    for body in [mmdb.clone(), gzip(&mmdb), zip_archive(&[("x.mmdb", &mmdb)])] {
        for (limit, fits) in [(size, true), (size - 1, false)] {
            let server = server_with(file_response(body.clone()), 1).await;

            let (fetched, _versions) = fetch(&limited_source(&server, limit)).await;

            assert_eq!(fetched.is_ok(), fits, "{limit}");
        }
    }
}

/// A database from the future would sort above every real version and never be updated
#[tokio::test]
async fn test_fetch_rejects_a_build_time_in_the_future() {
    let build_epoch = u32::try_from(now() + 2 * DAY_SECS).unwrap();

    for body in [
        mmdb_built_at(&city_mmdb(), build_epoch),
        gzip(&bin::db11((99, 1, 1)).build()),
    ] {
        let message = fetch_error(body).await;

        assert!(
            message.starts_with("Refusing a database that claims to be built in the future, at "),
            "{message}"
        );
    }
}

/// The validators that the server sends are stored next to the database and sent back, and a
/// server that knows them does not send the file again
#[tokio::test]
async fn test_an_unchanged_file_is_not_downloaded_again() {
    for (etag, last_modified, validators) in [
        (Some("\"v1\""), None, "etag: \"v1\"\n".to_string()),
        (
            None,
            Some(LAST_MODIFIED),
            format!("last-modified: {LAST_MODIFIED}\n"),
        ),
        (
            Some("W/\"v1: weak\""),
            Some(LAST_MODIFIED),
            format!("etag: W/\"v1: weak\"\nlast-modified: {LAST_MODIFIED}\n"),
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let published = Published::new(gzip(&city_mmdb()), etag, last_modified);
        let server = published.serve().await;
        // With the URL they are of
        let stored = stored(&server, &validators);

        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        let installed = db.current();
        let version_dir = dir.path().join(VERSION_DIR);

        assert_eq!(read(version_dir.join(VALIDATORS_FILE)), stored);
        // Nothing is installed that a condition could be about
        assert_eq!(conditions(&server, 0).await, (None, None));

        for round in 1..=3 {
            db.update_db(0).await.unwrap();

            assert_eq!(
                conditions(&server, round).await,
                (etag.map(str::to_string), last_modified.map(str::to_string))
            );
            // Not swapped, not installed a second time, and nothing is left of the request
            assert!(Arc::ptr_eq(&db.current(), &installed));
            assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
            assert_eq!(dir_names(&version_dir), vec![MMDB_FILE, VALIDATORS_FILE]);
            assert_eq!(read(version_dir.join(VALIDATORS_FILE)), stored);
        }

        assert_eq!(published.downloads(), 1);
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));

        // A restart finds the validators with the database
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(request_count(&server).await, 5);
        assert_eq!(published.downloads(), 1);
    }
}

/// A check that is answered without the file costs nothing, so only the update interval holds
/// it back
#[tokio::test]
async fn test_a_conditional_check_is_not_held_back() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), Some("\"v1\""), None);
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    for hour in 1..=48 {
        skip(HOUR).await;
        // Made, so the updater comes back when its interval is over
        assert_eq!(db.update_db(60 * 60).await.unwrap(), None, "{hour}");

        assert_eq!(request_count(&server).await, 1 + hour);
    }

    assert_eq!(published.downloads(), 1);
}

/// A server that sends no validator sends the file at every check, and the build date of the
/// database says whether it is new
#[tokio::test]
async fn test_without_a_validator_the_build_date_decides() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(gzip(&city_mmdb()), None, None);
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let installed = db.current();

    for round in 1..=2 {
        skip(DAY).await;
        db.update_db(0).await.unwrap();

        assert_eq!(published.downloads(), 1 + round);
        assert_eq!(conditions(&server, round).await, (None, None));
        assert!(Arc::ptr_eq(&db.current(), &installed));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
        assert_eq!(dir_names(&dir.path().join(VERSION_DIR)), vec![MMDB_FILE]);
    }

    published.replace(mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH), None);
    skip(DAY).await;
    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
    assert_eq!(dir_names(dir.path()), vec![NEWER_DIR]);
    assert_eq!(dir_names(&dir.path().join(NEWER_DIR)), vec![MMDB_FILE]);
}

/// Every such check is a download of the whole file. So it is made once a day at most, however
/// short the update interval is.
#[tokio::test]
async fn test_a_file_without_a_validator_is_downloaded_once_a_day_at_most() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), None, None);
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    // What startup downloaded is not downloaded again by the first update
    assert_eq!(published.downloads(), 1);

    for hour in 1..=48 {
        skip(HOUR).await;
        let held_back_for = db.update_db(60 * 60).await.unwrap();

        assert_eq!(published.downloads(), 1 + hour / 24, "{hour}");

        // A check that is held back tells the updater what is left of the day, and one that
        // is made tells it nothing: the next one is due when the update interval is over
        match (hour % 24) as u32 {
            0 => assert_eq!(held_back_for, None, "{hour}"),
            hours_gone => {
                let left = held_back_for.unwrap();
                let at_most = DAY - hours_gone * HOUR;

                assert!(
                    left <= at_most && left > at_most - MINUTE,
                    "{hour} {left:?}"
                );
            }
        }
    }

    assert_eq!(request_count(&server).await, 3);
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
}

/// A server may send a validator and not look at the one it is sent
#[tokio::test]
async fn test_a_server_that_ignores_the_condition_is_asked_once_a_day_at_most() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), Some("\"v1\""), None).ignoring_conditions();
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let installed = db.current();

    // The first check finds out, the later ones are held back
    for hour in 1..=48 {
        skip(HOUR).await;
        db.update_db(60 * 60).await.unwrap();

        assert_eq!(published.downloads(), 2 + (hour - 1) / 24, "{hour}");
    }

    assert!(Arc::ptr_eq(&db.current(), &installed));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
}

/// A check that is held back is made when the day since the last download is over. The updater
/// does not sleep for a whole update interval first: with an interval of two days that was a
/// check after 48 hours. A check that was made is followed by the next one an interval later.
#[tokio::test]
async fn test_updater_checks_when_the_day_after_a_download_is_over() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), None, None);
    let server = published.serve().await;

    // Startup downloads the file, so the first update is held back for 24 hours
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let db = actix_web::web::Data::new(db);
    let updater = tokio::spawn(start_db_update_daemon(db.clone(), 2 * DAY_SECS, None));

    settle().await;
    assert_eq!(request_count(&server).await, 1);

    skip(DAY - 2 * MINUTE).await;
    settle().await;
    assert_eq!(request_count(&server).await, 1);

    // The 24 hours are over
    skip(3 * MINUTE).await;
    assert!(received(&server, 2).await);

    // The server may be asked again after 24 hours, the next update is due after 48
    settle().await;
    skip(47 * HOUR).await;
    settle().await;
    assert_eq!(request_count(&server).await, 2);

    skip(2 * HOUR).await;
    assert!(received(&server, 3).await);

    settle().await;
    updater.abort();

    assert_eq!(published.downloads(), 3);
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
}

/// A check that is answered without the file is never held back, and the updater makes the next
/// one when its interval is over, as it always did
#[tokio::test]
async fn test_updater_keeps_the_update_interval_of_conditional_checks() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), Some("\"v1\""), None);
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let db = actix_web::web::Data::new(db);
    let updater = tokio::spawn(start_db_update_daemon(db.clone(), DAY_SECS, None));

    // The first update is made at once
    assert!(received(&server, 2).await);

    for checks in 3..=4 {
        settle().await;
        skip(DAY - 2 * MINUTE).await;
        settle().await;
        assert_eq!(request_count(&server).await, checks - 1);

        skip(3 * MINUTE).await;
        assert!(received(&server, checks).await);
    }

    settle().await;
    updater.abort();

    assert_eq!(published.downloads(), 1);
}

/// The updater tries again five minutes after a failure. A download that cannot be used would
/// be made 288 times a day.
#[tokio::test]
async fn test_update_does_not_retry_a_useless_download_within_a_day() {
    const RETRY: Duration = Duration::from_secs(5 * 60);

    for body in [
        b"NO PERMISSION".to_vec(),
        b"\0 neither text nor a database".to_vec(),
        // Downloaded in full, and then of no use
        gzip(&city_mmdb()[..1000]),
    ] {
        let dir = TempDir::new().unwrap();
        let published = Published::new(city_mmdb(), Some("\"v1\""), None);
        let server = published.serve().await;
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        let before = dir_names(dir.path());

        published.replace(body, Some("\"v2\""));
        db.update_db(0).await.unwrap_err();

        // 24 hours of retries, the last of them a moment before the day is over
        for _ in 0..287 {
            skip(RETRY).await;
            db.update_db(0).await.unwrap();
        }
        assert_eq!(published.downloads(), 2);

        skip(RETRY).await;
        db.update_db(0).await.unwrap_err();

        assert_eq!(published.downloads(), 3);
        assert_eq!(dir_names(dir.path()), before);
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// A status that says there is no file is no download, so the retry is not held back
#[tokio::test]
async fn test_update_retries_a_bad_status() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join(VERSION_DIR)).unwrap();
    std::fs::write(dir.path().join(VERSION_DIR).join(MMDB_FILE), city_mmdb()).unwrap();
    let server = server_with(ResponseTemplate::new(503), 5).await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    for _ in 0..5 {
        let err = db.update_db(0).await.unwrap_err();

        assert_eq!(
            message(&err),
            "Bad download response status code: 503 Service Unavailable"
        );
    }

    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// Without its validators the installed database is downloaded once more. They are stored
/// again if it is the same file, and the check after that is a conditional one.
#[tokio::test]
async fn test_a_lost_validator_file_costs_one_download() {
    let megabyte = "a".repeat(1024 * 1024);
    let megabyte_etag = format!("url: {{url}}\netag: \"{megabyte}\"\n");

    // `{url}` is the fingerprint of the URL
    for damaged in [
        None,
        Some(""),
        Some("garbage"),
        Some("url: {url}\netag: \"v1\""),
        Some("url: {url}\netag: \"v1\"\ncookie: session=1\n"),
        Some("url: {url}\netag: \"v1\"\r\nx-injected: 1\n"),
        Some("url: {url}\netag: \"v\u{1b}[2J1\"\n"),
        Some("url: {url}\netag: \"v1\"\netag: \"v2\"\n"),
        Some(megabyte.as_str()),
        Some(megabyte_etag.as_str()),
        // Fine but for the fingerprint: there is none, or it is not that of the URL
        Some("etag: \"v1\"\n"),
        Some("etag: \"v1\"\nurl: {url}\n"),
        Some("url: \netag: \"v1\"\n"),
        Some("url: 0000000000000000\netag: \"v1\"\n"),
        Some("url: {url}0\netag: \"v1\"\n"),
        Some("url: {url} \netag: \"v1\"\n"),
        Some("url: {url}\nurl: {url}\netag: \"v1\"\n"),
    ] {
        let dir = TempDir::new().unwrap();
        let published = Published::new(gzip(&city_mmdb()), Some("\"v1\""), Some(LAST_MODIFIED));
        let server = published.serve().await;
        let stored = stored(
            &server,
            &format!("etag: \"v1\"\nlast-modified: {LAST_MODIFIED}\n"),
        );
        let damaged = damaged.map(|text| text.replace("{url}", &fingerprint(&url(&server))));
        let validators_file = dir.path().join(VERSION_DIR).join(VALIDATORS_FILE);

        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();
        let installed = db.current();

        assert_eq!(read(&validators_file), stored);

        match &damaged {
            Some(text) => std::fs::write(&validators_file, text).unwrap(),
            None => std::fs::remove_file(&validators_file).unwrap(),
        }
        let damaged = damaged.map(|text| text.chars().take(100).collect::<String>());

        db.update_db(0).await.unwrap();

        // Nothing of the damaged file was sent, and the file is downloaded
        assert_eq!(conditions(&server, 1).await, (None, None), "{damaged:?}");
        assert_eq!(published.downloads(), 2);
        assert_eq!(read(&validators_file), stored);
        assert!(Arc::ptr_eq(&db.current(), &installed));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);

        // The download changed nothing, so the next check waits for a day
        db.update_db(0).await.unwrap();
        assert_eq!(request_count(&server).await, 2);

        skip(DAY).await;
        db.update_db(0).await.unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(request_count(&server).await, 4);
        assert_eq!(published.downloads(), 2);
        assert!(Arc::ptr_eq(&db.current(), &installed));
    }
}

/// What is in the place of the validator file and is no file is left alone
#[tokio::test]
async fn test_a_validator_file_that_is_no_file_is_not_read() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), Some("\"v1\""), None);
    let server = published.serve().await;
    let validators_file = dir.path().join(VERSION_DIR).join(VALIDATORS_FILE);
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    std::fs::remove_file(&validators_file).unwrap();
    std::fs::create_dir(&validators_file).unwrap();

    db.update_db(0).await.unwrap();

    assert_eq!(conditions(&server, 1).await, (None, None));
    assert!(validators_file.is_dir());
    // Nothing is left of the try to store them again
    assert_eq!(
        dir_names(&dir.path().join(VERSION_DIR)),
        vec![MMDB_FILE, VALIDATORS_FILE]
    );
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// The validators are written into a new file that is moved into place. A link where the
/// temporary file or the file itself is written is replaced, never followed: what it leads to
/// may be outside of the version directory.
#[cfg(unix)]
#[tokio::test]
async fn test_validators_are_not_written_through_a_link() {
    const OUTSIDE: &str = "a file outside of the version directory\n";

    for (name, dangling) in [
        (VALIDATORS_TEMPORARY_FILE, false),
        (VALIDATORS_TEMPORARY_FILE, true),
        (VALIDATORS_FILE, false),
        (VALIDATORS_FILE, true),
    ] {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let target = outside.path().join("target");
        let published = Published::new(city_mmdb(), Some("\"v1\""), None);
        let server = published.serve().await;
        let stored = stored(&server, "etag: \"v1\"\n");
        let version_dir = dir.path().join(VERSION_DIR);
        let validators_file = version_dir.join(VALIDATORS_FILE);
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        // The validators are lost, and a link is where they are written the next time
        std::fs::remove_file(&validators_file).unwrap();
        if !dangling {
            std::fs::write(&target, OUTSIDE).unwrap();
        }
        std::os::unix::fs::symlink(&target, version_dir.join(name)).unwrap();

        db.update_db(0).await.unwrap();

        assert_eq!(conditions(&server, 1).await, (None, None), "{name}");
        assert_eq!(published.downloads(), 2, "{name} {dangling}");

        // Nothing was written to where the link leads
        if dangling {
            assert!(!target.exists(), "{name}");
        } else {
            assert_eq!(read(&target), OUTSIDE, "{name}");
        }

        // The validators are stored in a file, and the link is gone
        assert!(
            validators_file.symlink_metadata().unwrap().is_file(),
            "{name} {dangling}"
        );
        assert_eq!(read(&validators_file), stored, "{name} {dangling}");
        assert_eq!(
            dir_names(&version_dir),
            vec![MMDB_FILE, VALIDATORS_FILE],
            "{name} {dangling}"
        );

        // And they are sent with the next check, a day after the download
        skip(DAY).await;
        db.update_db(0).await.unwrap();

        assert_eq!(
            conditions(&server, 2).await,
            (Some("\"v1\"".to_string()), None),
            "{name} {dangling}"
        );
        assert_eq!(published.downloads(), 2, "{name} {dangling}");
    }
}

/// A server sends what it likes as a validator. Only a short value of printable characters is
/// kept, and nothing else is ever sent back.
#[tokio::test]
async fn test_hostile_validators_are_not_kept() {
    let too_long = format!("\"{}\"", "a".repeat(511));
    let longest = format!("\"{}\"", "a".repeat(510));
    let longest_stored = format!("etag: {longest}\n");
    let last_modified_stored = format!("last-modified: {LAST_MODIFIED}\n");

    // The `ETag` and the `Last-Modified` header of the server, and what is stored of them
    type Case<'a> = (&'a [u8], Option<&'a [u8]>, Option<&'a str>);

    let cases: &[Case] = &[
        (too_long.as_bytes(), None, None),
        (b"\"a\tb\"", None, None),
        (b"\"caf\xe9\"", None, None),
        (b"\"a\x80\xff\"", None, None),
        (b"", None, None),
        // Sent back, it would stand for any file
        (b"*", None, None),
        (
            b"*",
            Some(LAST_MODIFIED.as_bytes()),
            Some(last_modified_stored.as_str()),
        ),
        // One validator that is refused does not take the other one with it
        (
            b"\"a\tb\"",
            Some(LAST_MODIFIED.as_bytes()),
            Some(last_modified_stored.as_str()),
        ),
        (
            b"\"v1\"",
            Some(b"Mon,\t08 Jan 2024"),
            Some("etag: \"v1\"\n"),
        ),
        (longest.as_bytes(), None, Some(longest_stored.as_str())),
    ];

    for &(etag, last_modified, stored) in cases {
        let dir = TempDir::new().unwrap();
        let mut response = file_response(city_mmdb()).insert_header("etag", etag);
        if let Some(last_modified) = last_modified {
            response = response.insert_header("last-modified", last_modified);
        }
        let server = server_with(response, 2).await;
        let version_dir = dir.path().join(VERSION_DIR);

        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        match stored {
            Some(validators) => {
                assert_eq!(dir_names(&version_dir), vec![MMDB_FILE, VALIDATORS_FILE]);
                assert_eq!(
                    read(version_dir.join(VALIDATORS_FILE)),
                    self::stored(&server, validators)
                );
            }
            None => assert_eq!(dir_names(&version_dir), vec![MMDB_FILE]),
        }

        skip(DAY).await;
        db.update_db(0).await.unwrap();

        let (sent_etag, sent_last_modified) = conditions(&server, 1).await;
        let sent: String = [sent_etag, sent_last_modified]
            .into_iter()
            .flatten()
            .map(|value| format!("{value}\n"))
            .collect();

        // Exactly what was stored, which is what was accepted
        assert_eq!(
            sent,
            stored
                .unwrap_or_default()
                .replace("etag: ", "")
                .replace("last-modified: ", "")
        );
    }
}

/// A server that answers `If-None-Match: *` as the standard says: not modified, whatever it has
struct MatchesAny(Published);

impl Respond for MatchesAny {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        if request
            .headers
            .get("if-none-match")
            .is_some_and(|etag| etag == "*")
        {
            return ResponseTemplate::new(304);
        }

        self.0.respond(request)
    }
}

/// An `ETag` of `*` stands for any file. It is not sent back, also if it is stored already: the
/// 304 to it would hide every update.
#[tokio::test]
async fn test_an_etag_for_any_file_does_not_hide_an_update() {
    for is_stored in [false, true] {
        let dir = TempDir::new().unwrap();
        let published = Published::new(city_mmdb(), Some("*"), None);
        let server = server_with(MatchesAny(published.clone()), 2).await;
        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        if is_stored {
            // As an earlier build of Atlas wrote it
            std::fs::write(
                dir.path().join(VERSION_DIR).join(VALIDATORS_FILE),
                stored(&server, "etag: *\n"),
            )
            .unwrap();
        }

        published.replace(mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH), Some("*"));
        skip(DAY).await;
        db.update_db(0).await.unwrap();

        assert_eq!(conditions(&server, 1).await, (None, None));
        assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
    }
}

/// A version is the build date. A file with the build date of the installed version and other
/// content is not installed, and it is downloaded once a day at most.
#[tokio::test]
async fn test_another_file_of_the_same_build_date_is_not_installed() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), Some("\"v1\""), None);
    let server = published.serve().await;
    let version_dir = dir.path().join(VERSION_DIR);
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let installed = db.current();

    // Built a minute later on the same day
    let republished = mmdb_built_at(&city_mmdb(), CITY_BUILD_EPOCH + 60);
    assert_eq!(republished.len(), city_mmdb().len());
    published.replace(republished, Some("\"v2\""));

    for day in 1..=2 {
        db.update_db(0).await.unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(published.downloads(), 1 + day);
        assert_eq!(request_count(&server).await, 1 + day);
        // Still asked for anything but the file that is installed
        assert_eq!(
            conditions(&server, day).await,
            (Some("\"v1\"".to_string()), None)
        );
        assert!(Arc::ptr_eq(&db.current(), &installed));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
        assert_eq!(dir_names(&version_dir), vec![MMDB_FILE, VALIDATORS_FILE]);
        assert_eq!(
            std::fs::read(version_dir.join(MMDB_FILE)).unwrap(),
            city_mmdb()
        );
        assert_eq!(
            read(version_dir.join(VALIDATORS_FILE)),
            stored(&server, "etag: \"v1\"\n")
        );

        skip(DAY).await;
    }
}

/// The server names the installed file differently now. The new validators are stored, so the
/// file is downloaded once.
#[tokio::test]
async fn test_the_validators_of_an_unchanged_file_are_replaced() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(gzip(&city_mmdb()), Some("\"v1\""), None);
    let server = published.serve().await;
    let validators_file = dir.path().join(VERSION_DIR).join(VALIDATORS_FILE);
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let installed = db.current();

    // Packed differently, and the database is the same
    published.replace(city_mmdb(), Some("\"v2\""));
    db.update_db(0).await.unwrap();

    assert_eq!(read(&validators_file), stored(&server, "etag: \"v2\"\n"));
    assert!(Arc::ptr_eq(&db.current(), &installed));
    // Moved to its place, with nothing left next to it
    assert_eq!(
        dir_names(&dir.path().join(VERSION_DIR)),
        vec![MMDB_FILE, VALIDATORS_FILE]
    );

    skip(DAY).await;
    db.update_db(0).await.unwrap();

    assert_eq!(
        conditions(&server, 2).await,
        (Some("\"v2\"".to_string()), None)
    );
    assert_eq!(published.downloads(), 2);
}

/// Takes every condition for met, as a server that only compares dates does when the file it is
/// asked about is older than the one the date is of
struct NotModifiedIfAsked(Vec<u8>);

impl Respond for NotModifiedIfAsked {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let is_conditional = ["if-none-match", "if-modified-since"]
            .iter()
            .any(|name| request.headers.contains_key(*name));

        if is_conditional {
            ResponseTemplate::new(304)
        } else {
            file_response(self.0.clone()).insert_header("last-modified", LAST_MODIFIED)
        }
    }
}

/// Validators are of the URL they were sent for. With another URL under the same name, the
/// file behind that URL is downloaded and installed, although the server would say of it too
/// that it has not changed.
#[tokio::test]
async fn test_validators_are_not_sent_to_another_url() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for (file, body) in [
        (
            "/2024-02.mmdb",
            mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH),
        ),
        ("/2024-01.mmdb", city_mmdb()),
        ("/mirror/2024-01.mmdb", city_mmdb()),
    ] {
        Mock::given(method("GET"))
            .and(path(file))
            .respond_with(NotModifiedIfAsked(body))
            .mount(&server)
            .await;
    }
    let url_of = |file: &str| format!("{}/{file}", server.uri());
    let stored_for = |file: &str| {
        format!(
            "url: {}\nlast-modified: {LAST_MODIFIED}\n",
            fingerprint(&url_of(file))
        )
    };
    let unchanged = (None, Some(LAST_MODIFIED.to_string()));

    let db = Database::init(
        common::url_source(NAME, &url_of("2024-02.mmdb")),
        path_str(&dir),
        false,
    )
    .await
    .unwrap();
    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
    assert_eq!(conditions(&server, 1).await, unchanged);

    // A restart with the URL of the release before
    let db = Database::init(
        common::url_source(NAME, &url_of("2024-01.mmdb")),
        path_str(&dir),
        false,
    )
    .await
    .unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));
    assert_eq!(request_count(&server).await, 2);

    db.update_db(0).await.unwrap();

    assert_eq!(conditions(&server, 2).await, (None, None));
    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    assert_eq!(db.current().build_epoch(), u64::from(CITY_BUILD_EPOCH));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    let validators_file = dir.path().join(VERSION_DIR).join(VALIDATORS_FILE);
    assert_eq!(read(&validators_file), stored_for("2024-01.mmdb"));

    // From here on the checks are conditional again
    let installed = db.current();
    db.update_db(0).await.unwrap();

    assert_eq!(conditions(&server, 3).await, unchanged);
    assert_eq!(request_count(&server).await, 4);
    assert!(Arc::ptr_eq(&db.current(), &installed));

    // Another URL of the file that is installed costs one download: the validators of the
    // installed version become those of that URL
    let db = Database::init(
        common::url_source(NAME, &url_of("mirror/2024-01.mmdb")),
        path_str(&dir),
        false,
    )
    .await
    .unwrap();
    let installed = db.current();
    db.update_db(0).await.unwrap();

    assert_eq!(conditions(&server, 4).await, (None, None));
    assert_eq!(read(&validators_file), stored_for("mirror/2024-01.mmdb"));
    assert!(Arc::ptr_eq(&db.current(), &installed));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);

    skip(DAY).await;
    db.update_db(0).await.unwrap();

    assert_eq!(conditions(&server, 5).await, unchanged);
    assert_eq!(request_count(&server).await, 6);
}

/// Through the lifecycle: the new version replaces the old one, whose directory is removed with
/// the validator file in it
#[tokio::test]
async fn test_update_installs_a_newer_build() {
    for remove_old_versions in [false, true] {
        for to_bin in [false, true] {
            let dir = TempDir::new().unwrap();
            let published = Published::new(gzip(&city_mmdb()), Some("\"v1\""), None);
            let server = published.serve().await;

            let db = Database::init(source(&server), path_str(&dir), remove_old_versions)
                .await
                .unwrap();

            assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
            assert_eq!(
                dir_names(&dir.path().join(VERSION_DIR)),
                vec![MMDB_FILE, VALIDATORS_FILE]
            );

            // The format may change with the file
            let (newer, newer_dir, db_file) = if to_bin {
                (bin_db(), BIN_VERSION_DIR, BIN_FILE)
            } else {
                (
                    mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH),
                    NEWER_DIR,
                    MMDB_FILE,
                )
            };
            published.replace(gzip(&newer), Some("\"v2\""));

            db.update_db(0).await.unwrap();

            assert_eq!(db.current().base_path, dir.path().join(newer_dir));
            assert_eq!(dir_names(dir.path()), vec![newer_dir]);
            assert_eq!(
                dir_names(&dir.path().join(newer_dir)),
                vec![db_file, VALIDATORS_FILE]
            );
            assert_eq!(
                read(dir.path().join(newer_dir).join(VALIDATORS_FILE)),
                stored(&server, "etag: \"v2\"\n")
            );
            assert_eq!(
                conditions(&server, 1).await,
                (Some("\"v1\"".to_string()), None)
            );

            if to_bin {
                assert_eq!(db.current().build_epoch(), BIN_BUILD_EPOCH);
                assert_eq!(
                    lookup(&db, LookupType::Ip2Location, "8.8.8.8"),
                    bin::DB11_MOUNTAIN_VIEW
                );
            } else {
                assert_eq!(db.current().build_epoch(), u64::from(NEWER_BUILD_EPOCH));
                assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
            }

            // The new version is the one that the next check is about
            let installed = db.current();
            db.update_db(0).await.unwrap();

            assert_eq!(
                conditions(&server, 2).await,
                (Some("\"v2\"".to_string()), None)
            );
            assert_eq!(published.downloads(), 2);
            assert!(Arc::ptr_eq(&db.current(), &installed));
            assert_eq!(dir_names(dir.path()), vec![newer_dir]);
        }
    }
}

/// The server is what says which build is the current one. An older one than the installed is
/// installed like any other.
#[tokio::test]
async fn test_update_installs_an_older_build() {
    let dir = TempDir::new().unwrap();
    let newer = mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH);
    let published = Published::new(newer, Some("\"v2\""), None);
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEWER_DIR));

    published.replace(city_mmdb(), Some("\"v1\""));
    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    assert_eq!(db.current().build_epoch(), u64::from(CITY_BUILD_EPOCH));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert_eq!(
        read(dir.path().join(VERSION_DIR).join(VALIDATORS_FILE)),
        stored(&server, "etag: \"v1\"\n")
    );
}

/// A failed update keeps the database, and nothing of the download
#[tokio::test]
async fn test_update_keeps_the_database_when_the_download_fails() {
    let dir = TempDir::new().unwrap();
    let published = Published::new(city_mmdb(), Some("\"v1\""), None);
    let server = published.serve().await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let installed = db.current();

    published.replace(
        format!("<p>No such file: {DOWNLOAD_PATH}?key={QUERY_TOKEN}</p>").into_bytes(),
        None,
    );
    let err = db.update_db(0).await.unwrap_err();

    assert_eq!(
        message(&err),
        "The download server sent no database, it answered: <p>No such file: <redacted></p>"
    );
    assert!(Arc::ptr_eq(&db.current(), &installed));
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert_eq!(
        dir_names(&dir.path().join(VERSION_DIR)),
        vec![MMDB_FILE, VALIDATORS_FILE]
    );
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// The layout in `DB_PATH` is what a restart finds: the database under either extension, with
/// or without validators
#[tokio::test]
async fn test_init_loads_an_installed_database_without_a_request() {
    let (mmdb, bin) = (city_mmdb(), bin_db());

    for (db_file, database, validators) in [
        (MMDB_FILE, &mmdb, None),
        (MMDB_FILE, &mmdb, Some("etag: \"v1\"\n")),
        (MMDB_FILE, &mmdb, Some("garbage")),
        (BIN_FILE, &bin, None),
        (BIN_FILE, &bin, Some("etag: \"v1\"\n")),
    ] {
        let dir = TempDir::new().unwrap();
        let version_dir = dir.path().join("geo-db_20200101");
        std::fs::create_dir(&version_dir).unwrap();
        std::fs::write(version_dir.join(db_file), database).unwrap();
        if let Some(validators) = validators {
            std::fs::write(version_dir.join(VALIDATORS_FILE), validators).unwrap();
        }
        let before = dir_names(&version_dir);
        let server = server_with(file_response(city_mmdb()), 0).await;

        let db = Database::init(source(&server), path_str(&dir), true)
            .await
            .unwrap();

        assert_eq!(db.current().base_path, version_dir);
        assert_eq!(db.current().filename, db_file);
        assert_eq!(dir_names(&version_dir), before);

        if db_file == BIN_FILE {
            assert_eq!(
                lookup(&db, LookupType::Ip2Location, "8.8.8.8"),
                bin::DB11_MOUNTAIN_VIEW
            );
        } else {
            assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
        }
    }
}

/// A broken database is replaced by the file of the server, whether the server would say that
/// it has not changed or not
#[tokio::test]
async fn test_init_replaces_a_broken_database() {
    for (broken_dir, broken_file) in [
        (VERSION_DIR, MMDB_FILE),
        (VERSION_DIR, BIN_FILE),
        ("geo-db_20231201", MMDB_FILE),
        ("geo-db_20991231", BIN_FILE),
    ] {
        let dir = TempDir::new().unwrap();
        let broken = dir.path().join(broken_dir);
        std::fs::create_dir(&broken).unwrap();
        std::fs::write(broken.join(broken_file), b"garbage").unwrap();
        std::fs::write(broken.join("leftover"), b"of the broken one").unwrap();
        let published = Published::new(gzip(&city_mmdb()), Some("\"v1\""), None);
        let server = published.serve().await;
        std::fs::write(
            broken.join(VALIDATORS_FILE),
            stored(&server, "etag: \"v1\"\n"),
        )
        .unwrap();

        let db = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap();

        assert_eq!(conditions(&server, 0).await, (None, None));
        assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
        assert_eq!(dir_names(dir.path()), vec![VERSION_DIR], "{broken_dir}");
        assert_eq!(
            dir_names(&dir.path().join(VERSION_DIR)),
            vec![MMDB_FILE, VALIDATORS_FILE]
        );
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

#[tokio::test]
async fn test_init_keeps_a_broken_database_when_the_download_fails() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join(VERSION_DIR);
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(MMDB_FILE), b"garbage").unwrap();
    let server = server_with(file_response(b"NO PERMISSION".to_vec()), 1).await;

    let err = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap_err();

    assert!(
        message(&err).ends_with(
            "Fetching a replacement failed too: \
             The download server sent no database, it answered: NO PERMISSION"
        ),
        "{err}"
    );
    assert_eq!(dir_names(dir.path()), vec![VERSION_DIR]);
    assert_eq!(std::fs::read(broken.join(MMDB_FILE)).unwrap(), b"garbage");
}

/// The version directories of another database are not this one's
#[tokio::test]
async fn test_lifecycle_leaves_other_databases_untouched() {
    let dir = TempDir::new().unwrap();
    for name in [
        "geo_20240101",
        "geo-db2_20240101",
        "GeoLite2-City_20240101",
        "unrelated",
    ] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(dir.path().join(name).join("data"), b"old").unwrap();
    }
    std::fs::create_dir(dir.path().join("geo-db_20230101")).unwrap();
    let server = server_with(file_response(city_mmdb()), 1).await;

    let db = Database::init(source(&server), path_str(&dir), true)
        .await
        .unwrap();

    assert_eq!(db.current().base_path, dir.path().join(VERSION_DIR));
    assert_eq!(
        dir_names(dir.path()),
        vec![
            "GeoLite2-City_20240101",
            "geo-db2_20240101",
            VERSION_DIR,
            "geo_20240101",
            "unrelated",
        ]
    );
}

/// On a filesystem that ignores case, the version directory of another database may have the
/// name of this one in other case. It is neither taken for an installed version nor written to.
#[tokio::test]
async fn test_init_refuses_a_directory_of_the_name_in_other_case() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("case-probe"), b"").unwrap();
    let ignores_case = dir.path().join("CASE-PROBE").exists();
    std::fs::remove_file(dir.path().join("case-probe")).unwrap();

    if !ignores_case {
        return;
    }

    // As another provider leaves it behind, with the build date of the download
    let other = dir.path().join("Geo-DB_20240108");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("Geo-DB.mmdb"), city_mmdb()).unwrap();

    for body in [
        city_mmdb(),
        mmdb_built_at(&city_mmdb(), CITY_BUILD_EPOCH + 60),
    ] {
        let published = Published::new(body, Some("\"v1\""), None);
        let server = published.serve().await;

        let err = Database::init(source(&server), path_str(&dir), true)
            .await
            .unwrap_err();

        assert_eq!(
            message(&err),
            format!(
                "{} holds \"Geo-DB_20240108\", which is the database directory \
                 \"geo-db_20240108\" in other upper and lower case and the same directory on this \
                 filesystem. Remove it or choose another database name.",
                dir.path().display()
            )
        );
        assert_eq!(published.downloads(), 1);
        assert_eq!(dir_names(dir.path()), vec!["Geo-DB_20240108"]);
        assert_eq!(dir_names(&other), vec!["Geo-DB.mmdb"]);
    }
}

/// What decides the time between two checks, seen from the source alone
#[tokio::test]
async fn test_only_a_download_holds_the_next_check_back() {
    let versions = TempDir::new().unwrap();
    let staging = versions.path().join(".staging");
    let published = Published::new(city_mmdb(), None, None);
    let server = published.serve().await;
    let source = source(&server);
    let fetch = async || {
        std::fs::create_dir(&staging).unwrap();
        let fetched = source.fetch(&staging, Some(versions.path())).await;
        let version_dir = fetched.ok().flatten().map(|fetched| fetched.version_dir);
        // The lifecycle installs what was fetched
        if let Some(version_dir) = &version_dir {
            std::fs::rename(staging.join(version_dir), versions.path().join(version_dir)).unwrap();
        }
        std::fs::remove_dir_all(&staging).unwrap();
        version_dir
    };

    assert_eq!(source.min_fetch_interval_secs(), 0);

    // The file, and nothing to ask with the next time
    assert_eq!(fetch().await.as_deref(), Some(VERSION_DIR));
    assert_eq!(source.min_fetch_interval_secs(), DAY_SECS);

    // The file once more, and it is the installed one
    assert_eq!(fetch().await, None);
    assert_eq!(source.min_fetch_interval_secs(), DAY_SECS);

    // The file with a validator, which is stored for the installed version
    published.replace(city_mmdb(), Some("\"v1\""));
    assert_eq!(fetch().await, None);
    assert_eq!(source.min_fetch_interval_secs(), DAY_SECS);

    // The answer that the file has not changed
    assert_eq!(fetch().await, None);
    assert_eq!(source.min_fetch_interval_secs(), 0);

    // A new file with a validator
    published.replace(
        mmdb_built_at(&city_mmdb(), NEWER_BUILD_EPOCH),
        Some("\"v2\""),
    );
    assert_eq!(fetch().await.as_deref(), Some(NEWER_DIR));
    assert_eq!(source.min_fetch_interval_secs(), 0);

    // A download that is of no use
    published.replace(b"NO PERMISSION".to_vec(), Some("\"v3\""));
    assert_eq!(fetch().await, None);
    assert_eq!(source.min_fetch_interval_secs(), DAY_SECS);

    assert_eq!(published.downloads(), 5);
}
