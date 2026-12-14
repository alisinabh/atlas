mod common;

use atlas_rs::config::MaxmindConfig;
use atlas_rs::database::Database;
use atlas_rs::db_refresher::UpdatableDB;
use atlas_rs::engine::LookupType;
use atlas_rs::source::{MaxmindSource, Source};
use common::{CITY_VARIANT, city_mmdb, dir_names, make_archive, temp_db_dir};
use maxminddb::MaxMindDbError;
use std::io::ErrorKind;
use std::net::IpAddr;
use tempfile::TempDir;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const NEW_DIR: &str = "GeoIP2-City-Test_2";
const CITY_FILE: &str = "GeoIP2-City-Test.mmdb";

async fn server_with(response: ResponseTemplate, expected_calls: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(response)
        .expect(expected_calls)
        .mount(&server)
        .await;
    server
}

fn path_str(dir: &TempDir) -> &str {
    dir.path().to_str().unwrap()
}

fn source(server: &MockServer) -> Source {
    common::source(CITY_VARIANT, &server.uri())
}

fn source_without_credentials() -> Source {
    common::source_without_credentials(CITY_VARIANT)
}

/// The `results` of a `city` lookup on the active database
fn city_results(db: &Database, ips: &[IpAddr]) -> serde_json::Value {
    let mut results = Vec::new();
    db.current()
        .engine
        .write_results(LookupType::City, ips, &mut results);
    serde_json::from_slice(&results).unwrap()
}

fn san_diego_lookup(db: &Database) -> Option<String> {
    let results = city_results(db, &["214.78.120.1".parse().unwrap()]);
    results["214.78.120.1"]["city"]["names"]["en"]
        .as_str()
        .map(str::to_string)
}

#[tokio::test]
async fn test_latest_version() {
    let dir = TempDir::new().unwrap();
    for name in [
        "GeoIP2-City-Test_20240101",
        "GeoIP2-City-Test_20240301",
        "GeoIP2-City-Test-Extra_20991231",
        "GeoIP2-Country-Test_20991231",
        ".staging",
    ] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    std::fs::write(dir.path().join("GeoIP2-City-Test_20991231"), "a file").unwrap();

    let latest = Database::latest_version(CITY_VARIANT, dir.path())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(latest, dir.path().join("GeoIP2-City-Test_20240301"));
}

#[tokio::test]
async fn test_latest_version_none() {
    let dir = TempDir::new().unwrap();

    assert!(
        Database::latest_version(CITY_VARIANT, dir.path())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn test_init_loads_existing_db_without_download() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(ResponseTemplate::new(500), 0).await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// A database directory holding older versions and things that are not ours to remove: other
/// variants and anything that is not a version directory
fn temp_db_dir_with_leftovers() -> TempDir {
    let dir = temp_db_dir(CITY_VARIANT);
    for name in [
        "GeoIP2-City-Test_0",
        "GeoIP2-City-Test_00",
        "GeoIP2-City-Test-Extra_0",
        "GeoIP2-Country-Test_0",
        "unrelated",
    ] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(dir.path().join(name).join("data"), b"old").unwrap();
    }
    std::fs::write(dir.path().join("GeoIP2-City-Test_0.txt"), b"a file").unwrap();
    dir
}

#[tokio::test]
async fn test_init_keeps_older_versions_by_default() {
    let dir = temp_db_dir_with_leftovers();
    let before = dir_names(dir.path());
    let server = server_with(ResponseTemplate::new(500), 0).await;

    Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(dir_names(dir.path()), before);
}

/// Superseded versions pile up until the disk is full unless they are removed
#[tokio::test]
async fn test_init_removes_older_versions_when_enabled() {
    let dir = temp_db_dir_with_leftovers();
    let server = server_with(ResponseTemplate::new(500), 0).await;

    let db = Database::init(source(&server), path_str(&dir), true)
        .await
        .unwrap();

    assert_eq!(
        dir_names(dir.path()),
        vec![
            "GeoIP2-City-Test-Extra_0",
            "GeoIP2-City-Test_0.txt",
            "GeoIP2-City-Test_1",
            "GeoIP2-Country-Test_0",
            "unrelated",
        ]
    );
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// Whatever the lifecycle does, it leaves alone what is not a version directory of its database
#[tokio::test]
async fn test_lifecycle_leaves_other_entries_untouched() {
    for remove_old_versions in [false, true] {
        let dir = temp_db_dir_with_leftovers();
        let server = server_with(
            common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
            1,
        )
        .await;

        let db = Database::init(source(&server), path_str(&dir), remove_old_versions)
            .await
            .unwrap();
        db.update_db(0).await.unwrap();

        assert_eq!(db.name(), CITY_VARIANT);
        assert_eq!(db.current().base_path, dir.path().join(NEW_DIR));

        let older_versions: &[&str] = if remove_old_versions {
            &[]
        } else {
            &["GeoIP2-City-Test_0", "GeoIP2-City-Test_00"]
        };
        let mut expected = vec![
            "GeoIP2-City-Test-Extra_0",
            "GeoIP2-City-Test_0.txt",
            NEW_DIR,
            "GeoIP2-Country-Test_0",
            "unrelated",
        ];
        expected.extend(older_versions);
        expected.sort();
        assert_eq!(dir_names(dir.path()), expected, "{remove_old_versions}");

        for name in [
            "GeoIP2-City-Test-Extra_0",
            "GeoIP2-Country-Test_0",
            "unrelated",
        ] {
            assert_eq!(dir_names(&dir.path().join(name)), vec!["data"], "{name}");
            assert_eq!(
                std::fs::read(dir.path().join(name).join("data")).unwrap(),
                b"old"
            );
        }
        assert_eq!(
            std::fs::read(dir.path().join("GeoIP2-City-Test_0.txt")).unwrap(),
            b"a file"
        );
    }
}

/// Makes a directory's content impossible to remove until dropped (unless running as root)
#[cfg(unix)]
struct ReadOnlyDir(std::path::PathBuf);

#[cfg(unix)]
impl ReadOnlyDir {
    fn new(path: std::path::PathBuf) -> Self {
        Self::set_mode(&path, 0o555);
        Self(path)
    }

    fn set_mode(path: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        // Lets the temp dir clean up after itself
        Self::set_mode(&self.0, 0o755);
    }
}

/// An old version that can't be removed is logged and skipped, the service still starts
#[cfg(unix)]
#[tokio::test]
async fn test_init_continues_when_an_old_version_cannot_be_removed() {
    let dir = temp_db_dir_with_leftovers();
    let _read_only = ReadOnlyDir::new(dir.path().join("GeoIP2-City-Test_0"));
    let server = server_with(ResponseTemplate::new(500), 0).await;

    let db = Database::init(source(&server), path_str(&dir), true)
        .await
        .unwrap();

    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    // The remaining old versions are still removed
    assert!(!dir.path().join("GeoIP2-City-Test_00").exists());
}

/// Same for the version an update has just replaced
#[cfg(unix)]
#[tokio::test]
async fn test_update_continues_when_the_stale_version_cannot_be_removed() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        1,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let _read_only = ReadOnlyDir::new(dir.path().join("GeoIP2-City-Test_1"));

    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEW_DIR));
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// Even when enabled, nothing is removed while no database could be loaded
#[tokio::test]
async fn test_init_keeps_older_versions_when_it_fails() {
    let dir = TempDir::new().unwrap();
    for name in ["GeoIP2-City-Test_0", "GeoIP2-City-Test_1"] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(
            dir.path().join(name).join(format!("{CITY_VARIANT}.mmdb")),
            b"garbage",
        )
        .unwrap();
    }
    let server = server_with(ResponseTemplate::new(500), 1).await;

    let result = Database::init(source(&server), path_str(&dir), true).await;

    assert!(result.is_err());
    assert_eq!(
        dir_names(dir.path()),
        vec!["GeoIP2-City-Test_0", "GeoIP2-City-Test_1"]
    );
}

#[tokio::test]
async fn test_init_downloads_into_missing_dir() {
    let root = TempDir::new().unwrap();
    let db_path = root.path().join("nested").join("db");
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        1,
    )
    .await;

    let db = Database::init(source(&server), db_path.to_str().unwrap(), false)
        .await
        .unwrap();

    assert_eq!(db.current().base_path, db_path.join(NEW_DIR));
    assert_eq!(dir_names(&db_path), vec![NEW_DIR]);
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// The time of a check is only kept by a source whose checks are counted downloads. A MaxMind
/// version directory holds what the archive holds, and a file that says when the server was
/// last asked does not hold an update back.
#[tokio::test]
async fn test_maxmind_keeps_no_time_of_its_checks() {
    let dir = TempDir::new().unwrap();
    let version_dir = dir.path().join(NEW_DIR);
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        3,
    )
    .await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap();

    assert_eq!(dir_names(dir.path()), vec![NEW_DIR]);
    assert_eq!(dir_names(&version_dir), vec![CITY_FILE]);
    drop(db);

    // As IP2Location's source writes it, for a check a moment ago
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let check_file = format!("checked-at: {now}\n");
    std::fs::write(version_dir.join("last-check"), &check_file).unwrap();

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    db.update_db(0).await.unwrap();

    assert_eq!(dir_names(&version_dir), vec![CITY_FILE, "last-check"]);
    assert_eq!(
        std::fs::read_to_string(version_dir.join("last-check")).unwrap(),
        check_file
    );
}

/// A staging directory that a killed process left behind is not in the way, and none is left
/// whether the download succeeds or not
#[tokio::test]
async fn test_init_replaces_stale_staging_dir() {
    for (response, installs) in [
        (
            common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
            true,
        ),
        (ResponseTemplate::new(500), false),
    ] {
        let dir = TempDir::new().unwrap();
        let stale = dir.path().join(".staging").join(NEW_DIR);
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join(format!("{CITY_VARIANT}.mmdb")), b"garbage").unwrap();
        std::fs::write(dir.path().join(".staging").join("partial.tar.gz"), b"x").unwrap();
        let server = server_with(response, 1).await;

        let result = Database::init(source(&server), path_str(&dir), false).await;

        if installs {
            let db = result.unwrap();

            assert_eq!(dir_names(dir.path()), vec![NEW_DIR]);
            assert_eq!(dir_names(&dir.path().join(NEW_DIR)), vec![CITY_FILE]);
            assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
        } else {
            let err = result.unwrap_err();

            assert!(err.to_string().contains("500"), "{err}");
            assert!(dir_names(dir.path()).is_empty());
        }
    }
}

/// The source says which file of the version directory is the database. An archive that does not
/// hold it is not installed.
#[tokio::test]
async fn test_init_fails_when_the_archive_lacks_the_database_file() {
    let dir = TempDir::new().unwrap();
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, "Misnamed", &city_mmdb())),
        1,
    )
    .await;

    let err = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap_err();

    // The file that the source names is not there
    assert!(
        matches!(
            err.downcast_ref::<MaxMindDbError>(),
            Some(MaxMindDbError::Io(error)) if error.kind() == ErrorKind::NotFound
        ),
        "{err}"
    );
    assert!(dir_names(dir.path()).is_empty());
}

/// An archive that is not named after the database is not installed. While a broken database is
/// replaced, it would take the place of a directory of its name.
#[tokio::test]
async fn test_init_rejects_an_archive_named_like_an_unrelated_dir() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join("GeoIP2-City-Test_1");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(CITY_FILE), b"garbage").unwrap();
    let unrelated = dir.path().join("unrelated");
    std::fs::create_dir(&unrelated).unwrap();
    std::fs::write(unrelated.join("data"), b"old").unwrap();
    let server = server_with(
        common::archive_response(
            "unrelated",
            make_archive("unrelated", CITY_VARIANT, &city_mmdb()),
        ),
        1,
    )
    .await;

    let err = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap_err();

    assert!(
        err.to_string().ends_with(
            "Fetching a replacement failed too: Invalid version directory \"unrelated\""
        ),
        "{err}"
    );
    assert_eq!(
        dir_names(dir.path()),
        vec!["GeoIP2-City-Test_1", "unrelated"]
    );
    assert_eq!(dir_names(&unrelated), vec!["data"]);
    assert_eq!(std::fs::read(unrelated.join("data")).unwrap(), b"old");
    assert_eq!(dir_names(&broken), vec![CITY_FILE]);
    assert_eq!(std::fs::read(broken.join(CITY_FILE)).unwrap(), b"garbage");
}

/// The name of the archive is the version, a mirror that leaves it out cannot be used
#[tokio::test]
async fn test_init_rejects_an_undated_archive() {
    for archive_name in [CITY_VARIANT, "GeoIP2-City-Test_", "GeoIP2-City-Test-2"] {
        let dir = TempDir::new().unwrap();
        let server = server_with(
            common::archive_response(
                archive_name,
                make_archive(archive_name, CITY_VARIANT, &city_mmdb()),
            ),
            1,
        )
        .await;

        let err = Database::init(source(&server), path_str(&dir), false)
            .await
            .unwrap_err();

        assert_eq!(
            err.to_string(),
            format!("Invalid version directory {archive_name:?}")
        );
        assert!(dir_names(dir.path()).is_empty());
    }
}

#[tokio::test]
async fn test_update_rejects_an_archive_of_another_database() {
    const OTHER_DIR: &str = "GeoIP2-Country-Test_2";

    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(
        common::archive_response(
            OTHER_DIR,
            make_archive(OTHER_DIR, CITY_VARIANT, &city_mmdb()),
        ),
        2,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    for _ in 0..2 {
        let err = db.update_db(0).await.unwrap_err();

        assert_eq!(
            err.to_string(),
            format!("Invalid version directory {OTHER_DIR:?}")
        );
    }

    assert_eq!(
        db.current().base_path,
        dir.path().join("GeoIP2-City-Test_1")
    );
    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// The directory of the active version was removed by hand, so the update fetches that version
/// again. It must not be removed as the stale one.
#[tokio::test]
async fn test_update_keeps_the_version_it_installed_again() {
    const ACTIVE_DIR: &str = "GeoIP2-City-Test_1";

    for remove_old_versions in [false, true] {
        let dir = temp_db_dir(CITY_VARIANT);
        let server = server_with(
            common::archive_response(
                ACTIVE_DIR,
                make_archive(ACTIVE_DIR, CITY_VARIANT, &city_mmdb()),
            ),
            1,
        )
        .await;
        let db = Database::init(source(&server), path_str(&dir), remove_old_versions)
            .await
            .unwrap();
        std::fs::remove_dir_all(dir.path().join(ACTIVE_DIR)).unwrap();

        db.update_db(0).await.unwrap();

        assert_eq!(db.current().base_path, dir.path().join(ACTIVE_DIR));
        assert_eq!(
            dir_names(dir.path()),
            vec![ACTIVE_DIR],
            "{remove_old_versions}"
        );
        assert_eq!(dir_names(&dir.path().join(ACTIVE_DIR)), vec![CITY_FILE]);
        assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    }
}

/// Without a database to serve, a latest version that is said to be installed is an error. It
/// happens when the archive is named like a directory that is not a version of the database.
#[tokio::test]
async fn test_init_fails_when_the_latest_version_is_installed_but_not_found() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("unrelated")).unwrap();
    std::fs::write(dir.path().join("unrelated").join("data"), b"old").unwrap();
    let server = server_with(
        common::archive_response(
            "unrelated",
            make_archive("unrelated", CITY_VARIANT, &city_mmdb()),
        ),
        1,
    )
    .await;

    let err = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap_err();

    assert_eq!(err.to_string(), "AlreadyDownloaded");
    assert_eq!(dir_names(dir.path()), vec!["unrelated"]);
    assert_eq!(dir_names(&dir.path().join("unrelated")), vec!["data"]);
}

#[tokio::test]
async fn test_debug_redacts_license_key() {
    let dir = temp_db_dir(CITY_VARIANT);
    let source = Source::Maxmind(MaxmindSource::new(MaxmindConfig {
        license_key: Some("super-secret".to_string()),
        ..common::maxmind_config(CITY_VARIANT, "http://127.0.0.1:1")
    }));

    let db = Database::init(source, path_str(&dir), false).await.unwrap();
    let debug = format!("{db:?}");

    assert!(debug.contains(CITY_VARIANT), "{debug}");
    assert!(!debug.contains("super-secret"), "{debug}");
}

#[tokio::test]
async fn test_init_without_credentials_fails() {
    let dir = TempDir::new().unwrap();

    let err = Database::init(source_without_credentials(), path_str(&dir), false)
        .await
        .unwrap_err();

    assert!(err.to_string().contains("MAXMIND_ACCOUNT_ID"), "{err}");
}

#[tokio::test]
async fn test_init_replaces_broken_db() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join("GeoIP2-City-Test_1");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(format!("{CITY_VARIANT}.mmdb")), b"garbage").unwrap();
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        1,
    )
    .await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(dir_names(dir.path()), vec![NEW_DIR]);
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

#[tokio::test]
async fn test_init_replaces_broken_db_of_same_name() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join(NEW_DIR);
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(format!("{CITY_VARIANT}.mmdb")), b"garbage").unwrap();
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        1,
    )
    .await;

    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert_eq!(db.current().base_path, broken);
    assert_eq!(dir_names(dir.path()), vec![NEW_DIR]);
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

/// A database that can't be loaded must survive when no replacement can be fetched, it may be
/// a manually provisioned one (e.g. with a misnamed file).
#[tokio::test]
async fn test_init_keeps_unloadable_db_without_credentials() {
    let dir = TempDir::new().unwrap();
    let seeded = dir.path().join("GeoIP2-City-Test_1");
    std::fs::create_dir(&seeded).unwrap();
    std::fs::write(seeded.join("misnamed.mmdb"), city_mmdb()).unwrap();

    let err = Database::init(source_without_credentials(), path_str(&dir), false)
        .await
        .unwrap_err();

    assert!(err.to_string().contains("Failed to load"), "{err}");
    assert!(err.to_string().contains("MAXMIND_ACCOUNT_ID"), "{err}");
    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
    assert_eq!(dir_names(&seeded), vec!["misnamed.mmdb"]);
}

#[tokio::test]
async fn test_init_keeps_broken_db_when_download_fails() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join("GeoIP2-City-Test_1");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(format!("{CITY_VARIANT}.mmdb")), b"garbage").unwrap();
    let server = server_with(ResponseTemplate::new(500), 1).await;

    let result = Database::init(source(&server), path_str(&dir), false).await;

    assert!(result.is_err());
    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
}

#[tokio::test]
async fn test_lookup_returns_none_for_special_ips() {
    let dir = temp_db_dir(CITY_VARIANT);
    let db = Database::init(source_without_credentials(), path_str(&dir), false)
        .await
        .unwrap();
    let ips: Vec<IpAddr> = ["214.78.120.1", "10.0.0.1", "::ffff:127.0.0.1"]
        .iter()
        .map(|ip| ip.parse().unwrap())
        .collect();

    let results = city_results(&db, &ips);

    assert!(results["214.78.120.1"].is_object());
    assert!(results.get("10.0.0.1").unwrap().is_null());
    assert!(results.get("::ffff:127.0.0.1").unwrap().is_null());
}

#[tokio::test]
async fn test_update_skips_when_db_is_too_new() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(ResponseTemplate::new(500), 0).await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    db.update_db(u64::MAX).await.unwrap();

    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
}

#[tokio::test]
async fn test_update_swaps_db_and_removes_stale() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        1,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();
    let old = db.current();
    // A leftover from an earlier run, by default only the replaced version is removed
    std::fs::create_dir(dir.path().join("GeoIP2-City-Test_0")).unwrap();
    std::fs::create_dir(dir.path().join("GeoIP2-Country-Test_0")).unwrap();

    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEW_DIR));
    assert_eq!(
        dir_names(dir.path()),
        vec!["GeoIP2-City-Test_0", NEW_DIR, "GeoIP2-Country-Test_0"]
    );
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    // In-flight readers holding the old database keep working
    assert!(old.build_epoch() > 0);
}

#[tokio::test]
async fn test_update_removes_all_older_versions_when_enabled() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, &city_mmdb())),
        1,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), true)
        .await
        .unwrap();
    let old = db.current();
    // A leftover from an earlier run that was never cleaned up
    std::fs::create_dir(dir.path().join("GeoIP2-City-Test_0")).unwrap();
    std::fs::create_dir(dir.path().join("GeoIP2-Country-Test_0")).unwrap();

    db.update_db(0).await.unwrap();

    assert_eq!(db.current().base_path, dir.path().join(NEW_DIR));
    assert_eq!(
        dir_names(dir.path()),
        vec![NEW_DIR, "GeoIP2-Country-Test_0"]
    );
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
    // In-flight readers holding the old database keep working
    assert!(old.build_epoch() > 0);
}

#[tokio::test]
async fn test_update_already_downloaded_is_noop() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(
        common::archive_response("GeoIP2-City-Test_1", b"unused".to_vec()),
        1,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    db.update_db(0).await.unwrap();

    assert_eq!(
        db.current().base_path,
        dir.path().join("GeoIP2-City-Test_1")
    );
    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
}

#[tokio::test]
async fn test_update_with_broken_db_keeps_current_and_retries() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(
        common::archive_response(NEW_DIR, make_archive(NEW_DIR, CITY_VARIANT, b"garbage")),
        2,
    )
    .await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert!(db.update_db(0).await.is_err());
    // Not marked as downloaded, so the next update tries again
    assert!(db.update_db(0).await.is_err());

    assert_eq!(
        db.current().base_path,
        dir.path().join("GeoIP2-City-Test_1")
    );
    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
    assert_eq!(san_diego_lookup(&db).as_deref(), Some("San Diego"));
}

#[tokio::test]
async fn test_update_with_server_error() {
    let dir = temp_db_dir(CITY_VARIANT);
    let server = server_with(ResponseTemplate::new(500), 1).await;
    let db = Database::init(source(&server), path_str(&dir), false)
        .await
        .unwrap();

    assert!(db.update_db(0).await.is_err());
    assert_eq!(dir_names(dir.path()), vec!["GeoIP2-City-Test_1"]);
}
