mod common;

use atlas_rs::download_utils::{
    AlreadyDownloaded, download_with_basic_auth, extract_any_db_from_zip, extract_db,
    extract_db_from_gzip, extract_db_from_tar, extract_db_from_zip, is_tar,
    sanitize_archive_filename, validate_download_url,
};
use common::{ACCOUNT_ID, CITY_VARIANT, LICENSE_KEY, zip_archive};
use tempfile::TempDir;
use wiremock::matchers::{basic_auth, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DIR_NAME: &str = "GeoIP2-City-Test_2";
const ALLOW_HTTP_VAR: &str = "MAXMIND_DB_DOWNLOAD_ALLOW_HTTP";
const ALLOW_HTTP: Option<&str> = Some(ALLOW_HTTP_VAR);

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
    assert!(validate_download_url("https://download.maxmind.com/x", false, ALLOW_HTTP).is_ok());
    assert!(validate_download_url("http://localhost:1234/x", false, ALLOW_HTTP).is_ok());
    assert!(validate_download_url("http://127.0.0.1:1234/x", false, ALLOW_HTTP).is_ok());
    assert!(validate_download_url("http://[::1]:1234/x", false, ALLOW_HTTP).is_ok());

    assert!(validate_download_url("http://download.maxmind.com/x", false, ALLOW_HTTP).is_err());
    assert!(validate_download_url("http://localhost.evil.com/x", false, ALLOW_HTTP).is_err());
    assert!(validate_download_url("ftp://download.maxmind.com/x", false, ALLOW_HTTP).is_err());
    assert!(validate_download_url("nonsense", false, ALLOW_HTTP).is_err());
}

#[test]
fn test_validate_download_url_names_the_given_variable() {
    for var in [ALLOW_HTTP_VAR, "OTHER_ALLOW_HTTP"] {
        let err =
            validate_download_url("http://download.maxmind.com/x", false, Some(var)).unwrap_err();

        assert_eq!(
            err.to_string(),
            format!("insecure URL scheme \"http\", use https or set {var}=true")
        );
    }
}

/// A provider without a variable that allows plain http: loopback hosts only, and the error names
/// no variable
#[test]
fn test_validate_download_url_without_an_allow_http_variable() {
    assert!(validate_download_url("https://www.ip2location.com/x", false, None).is_ok());
    assert!(validate_download_url("http://127.0.0.1:1234/x", false, None).is_ok());

    let err = validate_download_url("http://www.ip2location.com/x", false, None).unwrap_err();

    assert_eq!(err.to_string(), "insecure URL scheme \"http\", use https");
}

/// The URL may hold a token
#[test]
fn test_validate_download_url_errors_do_not_quote_the_url() {
    for url in [
        "http://mirror.example/download?token=s3cret",
        "ftp://mirror.example/download?token=s3cret",
        "//mirror.example/download?token=s3cret",
        "https://mirror.example:port/s3cret",
        "https://s3cret@:443/",
        "s3cret",
    ] {
        for allow_http_var in [None, ALLOW_HTTP] {
            let err = validate_download_url(url, false, allow_http_var).unwrap_err();

            assert!(!err.to_string().contains("s3cret"), "{err}");
            assert!(!format!("{err:?}").contains("s3cret"), "{err:?}");
        }
    }
}

#[test]
fn test_validate_download_url_allow_http() {
    assert!(validate_download_url("http://mirror.internal:8080/x", true, ALLOW_HTTP).is_ok());
    assert!(validate_download_url("https://download.maxmind.com/x", true, ALLOW_HTTP).is_ok());

    // Only plain http is unlocked, not other schemes
    assert!(validate_download_url("ftp://mirror.internal/x", true, ALLOW_HTTP).is_err());
    assert!(validate_download_url("nonsense", true, ALLOW_HTTP).is_err());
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

/// The file is taken by its extension and stored under the name the caller gives it, which says
/// what the extension has to be
#[tokio::test]
async fn test_extract_db_from_zip() {
    for (entry, target, extracted) in [
        ("dir/IP2LOCATION-LITE-DB11.MMDB", "DB11LITEMMDB.mmdb", true),
        ("x.mmdb", "x.MMDB", true),
        ("IP2LOCATION-LITE-DB11.BIN", "DB11LITEBIN.bin", true),
        ("x.bin", "DB11LITEBIN.bin", true),
        ("x.BIN", "DB11LITEMMDB.mmdb", false),
        ("x.mmdb", "DB11LITEBIN.bin", false),
        ("x.mmdb", "no-extension", false),
    ] {
        let dir = TempDir::new().unwrap();
        let archive_path = dir.path().join("download.zip");
        let target_path = dir.path().join(target);
        std::fs::write(
            &archive_path,
            zip_archive(&[("README.TXT", b"readme"), (entry, b"a database")]),
        )
        .unwrap();

        let result = extract_db_from_zip(&archive_path, &target_path, 1024).await;

        if extracted {
            result.unwrap();

            assert_eq!(std::fs::read(&target_path).unwrap(), b"a database");
        } else {
            let err = result.unwrap_err().to_string();

            assert!(
                err.starts_with("Failed to extract archive: its database file is a ."),
                "{err}"
            );
            assert!(!target_path.exists());
        }
        // The archive is the caller's to remove, and nothing else is extracted
        assert_eq!(
            common::dir_names(dir.path()).len(),
            1 + usize::from(extracted)
        );
    }
}

/// A file that is in the way is not overwritten
#[tokio::test]
async fn test_extract_db_from_zip_keeps_an_existing_file() {
    let dir = TempDir::new().unwrap();
    let archive_path = dir.path().join("download.zip");
    let target_path = dir.path().join("x.mmdb");
    std::fs::write(&archive_path, zip_archive(&[("x.mmdb", b"a database")])).unwrap();
    std::fs::write(&target_path, b"earlier").unwrap();

    assert!(
        extract_db_from_zip(&archive_path, &target_path, 1024)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&target_path).unwrap(), b"earlier");
}

/// For a caller that does not know the format: the file is stored under the name it gives, and
/// the extension of the format is what it gets back
#[tokio::test]
async fn test_extract_any_db_from_zip() {
    for (entry, format_ext) in [
        ("dir/IP2LOCATION-LITE-DB11.MMDB", "mmdb"),
        ("x.mmdb", "mmdb"),
        ("IP2LOCATION-LITE-DB11.BIN", "bin"),
        ("x.Bin", "bin"),
    ] {
        for target in ["database", "x.mmdb", "x.bin"] {
            let dir = TempDir::new().unwrap();
            let archive_path = dir.path().join("download");
            let target_path = dir.path().join(target);
            std::fs::write(
                &archive_path,
                zip_archive(&[("README.TXT", b"readme"), (entry, b"a database")]),
            )
            .unwrap();

            let ext = extract_any_db_from_zip(&archive_path, &target_path, 1024)
                .await
                .unwrap();

            assert_eq!(ext, format_ext);
            assert_eq!(std::fs::read(&target_path).unwrap(), b"a database");
            assert_eq!(common::dir_names(dir.path()).len(), 2);
        }
    }
}

#[tokio::test]
async fn test_extract_db_from_tar() {
    use tar::EntryType::Regular;

    for (entry, format_ext) in [
        ("GeoLite2-City_20240430/GeoLite2-City.mmdb", "mmdb"),
        ("./x.MMDB", "mmdb"),
        ("IP2LOCATION-LITE-DB11.BIN", "bin"),
    ] {
        let tar = common::tar_archive(&[
            ("README.txt", Regular, b"readme"),
            (entry, Regular, b"a database"),
            ("LICENSE.txt", Regular, b"license"),
        ]);

        assert!(is_tar(&tar));
        assert!(!is_tar(&common::gzip(&tar)));

        let dir = TempDir::new().unwrap();
        let archive_path = dir.path().join("download");
        let target_path = dir.path().join("database");
        std::fs::write(&archive_path, &tar).unwrap();

        let ext = extract_db_from_tar(&archive_path, &target_path, 1024)
            .await
            .unwrap();

        assert_eq!(ext, format_ext);
        assert_eq!(std::fs::read(&target_path).unwrap(), b"a database");
        // The archive is the caller's to remove, and nothing else is extracted
        assert_eq!(common::dir_names(dir.path()), vec!["database", "download"]);

        // A file that is in the way is not overwritten
        std::fs::write(&target_path, b"earlier").unwrap();

        assert!(
            extract_db_from_tar(&archive_path, &target_path, 1024)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&target_path).unwrap(), b"earlier");
    }
}

/// What `extract_db_from_tar` makes of `tar`: the extension and the database file, or the error
async fn tar_db(tar: &[u8]) -> Result<(&'static str, Vec<u8>), String> {
    let dir = TempDir::new().unwrap();
    let archive_path = dir.path().join("download");
    let target_path = dir.path().join("database");
    std::fs::write(&archive_path, tar).unwrap();

    let extracted = extract_db_from_tar(&archive_path, &target_path, 1024).await;

    // Whatever the archive holds, nothing else is written
    let written: &[&str] = match extracted {
        Ok(_) => &["database", "download"],
        Err(_) => &["download"],
    };
    assert_eq!(common::dir_names(dir.path()), written);

    extracted
        .map(|ext| (ext, std::fs::read(&target_path).unwrap()))
        .map_err(|error| error.to_string())
}

/// A PAX record: its length, which counts itself, a key and a value
fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let rest = format!(" {key}={value}\n");
    let mut len = rest.len() + 1;

    while len.to_string().len() + rest.len() != len {
        len += 1;
    }

    format!("{len}{rest}").into_bytes()
}

/// A name of more than 100 bytes does not fit into a header. It is in an entry of its own
/// before the one it names, as GNU tar writes it or as a PAX record.
#[tokio::test]
async fn test_extract_db_from_tar_with_a_long_name() {
    use tar::EntryType::{GNULongLink, GNULongName, Regular, XGlobalHeader, XHeader};

    const LONG_NAME: &str = "././@LongLink";

    let long_dir = "d".repeat(150);
    let mut header = tar::Header::new_gnu();
    header.set_size(10);
    header.set_mode(0o644);
    header.set_cksum();

    // As `tar` writes them
    let mut builder = tar::Builder::new(Vec::new());
    builder
        .append_data(
            &mut header.clone(),
            format!("{long_dir}/README.txt"),
            &b"read me!!!"[..],
        )
        .unwrap();
    builder
        .append_data(
            &mut header.clone(),
            format!("{long_dir}/GeoLite2-City.mmdb"),
            &b"a database"[..],
        )
        .unwrap();
    let gnu = builder.into_inner().unwrap();

    assert!(
        gnu.windows(LONG_NAME.len())
            .any(|name| name == LONG_NAME.as_bytes())
    );
    assert_eq!(tar_db(&gnu).await, Ok(("mmdb", b"a database".to_vec())));

    let mut builder = tar::Builder::new(Vec::new());
    let mut placeholder = tar::Header::new_ustar();
    placeholder.set_path("placeholder").unwrap();
    placeholder.set_size(10);
    placeholder.set_mode(0o644);
    placeholder.set_cksum();
    builder
        .append_pax_extensions([
            ("mtime", &b"1704728164.5"[..]),
            ("path", format!("{long_dir}/DB11.BIN").as_bytes()),
        ])
        .unwrap();
    builder.append(&placeholder, &b"a database"[..]).unwrap();
    let pax = builder.into_inner().unwrap();

    assert_eq!(tar_db(&pax).await, Ok(("bin", b"a database".to_vec())));

    // Byte by byte. The long name is the name: of the entry behind it, and of that one only.
    let long_name = format!("{long_dir}/notes.txt\0");
    let path_record = pax_record("path", "dir/x.mmdb");
    let other_record = pax_record("mtime", "1704728164.5");
    let both_records = [other_record.clone(), pax_record("path", "notes.txt")].concat();

    // The entries of an archive, and the extension of its database file or the error
    type Entry<'a> = (&'a str, tar::EntryType, &'a [u8]);
    type Case<'a> = (&'a [Entry<'a>], Result<&'a str, &'a str>);

    let cases: [Case; 9] = [
        (
            &[
                (LONG_NAME, GNULongName, long_name.as_bytes()),
                ("x.mmdb", Regular, b"not this one"),
                ("y.bin", Regular, b"a database"),
            ],
            Ok("bin"),
        ),
        (
            &[
                (LONG_NAME, GNULongName, b"dir/x.mmdb\0"),
                ("x.txt", Regular, b"a database"),
                ("y.txt", Regular, b"not this one"),
            ],
            Ok("mmdb"),
        ),
        (
            &[
                (LONG_NAME, GNULongName, b"../x.mmdb\0"),
                ("x.txt", Regular, b"a database"),
            ],
            Err("Refusing to extract a database file with an unsafe path"),
        ),
        // The name a link points to is of no interest, as the link is not
        (
            &[
                (LONG_NAME, GNULongLink, long_name.as_bytes()),
                ("x.mmdb", Regular, b"a database"),
            ],
            Ok("mmdb"),
        ),
        (
            &[
                ("PaxHeaders/x", XHeader, &path_record),
                ("x", Regular, b"a database"),
                ("y", Regular, b"not this one"),
            ],
            Ok("mmdb"),
        ),
        (
            &[
                ("PaxHeaders/x", XHeader, &both_records),
                ("x.mmdb", Regular, b"not this one"),
            ],
            Err("Failed to extract archive: no database file found"),
        ),
        (
            &[
                ("PaxHeaders/x", XHeader, &other_record),
                ("x.mmdb", Regular, b"a database"),
            ],
            Ok("mmdb"),
        ),
        (
            &[
                ("PaxHeaders/x", XHeader, &pax_record("path", "../x.mmdb")),
                ("x", Regular, b"a database"),
            ],
            Err("Refusing to extract a database file with an unsafe path"),
        ),
        // Records for every entry of the archive name none of them
        (
            &[
                ("pax_global_header", XGlobalHeader, &path_record),
                ("x.txt", Regular, b"not this one"),
                ("y.bin", Regular, b"a database"),
            ],
            Ok("bin"),
        ),
    ];

    for (entries, expected) in cases {
        assert_eq!(
            tar_db(&common::tar_archive(entries)).await,
            expected
                .map(|ext| (ext, b"a database".to_vec()))
                .map_err(str::to_string),
            "{entries:?}"
        );
    }
}

/// `tar` reads an entry that extends a header into memory, however large it is, and makes a
/// list of the map of a sparse file. Neither is left to it.
#[tokio::test]
async fn test_extract_db_from_tar_bounds_what_it_keeps_in_memory() {
    use tar::EntryType::{GNULongLink, GNULongName, GNUSparse, Regular, XGlobalHeader, XHeader};

    const MAX_EXTENSION_BYTES: usize = 64 * 1024;
    const TOO_LARGE: &str =
        "Failed to read archive: a long name or a PAX header of more than 65536 bytes";
    const SPARSE: &str = "Failed to read archive: sparse files are not supported";

    let database: (&str, tar::EntryType, &[u8]) = ("x.mmdb", Regular, b"a database");
    let largest = vec![b'a'; MAX_EXTENSION_BYTES];
    let too_large = vec![b'a'; MAX_EXTENSION_BYTES + 1];

    for extension in [GNULongName, GNULongLink, XHeader, XGlobalHeader] {
        let tar = common::tar_archive(&[("extension", extension, &too_large), database]);

        assert_eq!(
            tar_db(&tar).await,
            Err(TOO_LARGE.to_string()),
            "{extension:?}"
        );
    }

    // The limit is inclusive
    for extension in [GNULongLink, XGlobalHeader] {
        let tar = common::tar_archive(&[("extension", extension, &largest), database]);

        assert_eq!(
            tar_db(&tar).await,
            Ok(("mmdb", b"a database".to_vec())),
            "{extension:?}"
        );
    }

    // It is the size in the header that is refused, before anything of the entry is read: here
    // the 8 GiB that the header announces are not there
    let mut announced = common::tar_archive(&[("extension", GNULongName, b"")]);
    announced[124..136].copy_from_slice(b"77777777777\0");
    announced[148..156].fill(b' ');
    let checksum: u32 = announced[..512].iter().map(|byte| u32::from(*byte)).sum();
    announced[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());

    assert_eq!(tar_db(&announced).await, Err(TOO_LARGE.to_string()));

    // A sparse file, as GNU tar writes it in either of its formats, and a size that is not the
    // one in the header
    for (entries, message) in [
        (
            &[("y.txt", GNUSparse, &b"sparse"[..]), database][..],
            SPARSE,
        ),
        (
            &[
                (
                    "PaxHeaders/x",
                    XHeader,
                    &pax_record("GNU.sparse.major", "1")[..],
                ),
                database,
            ],
            SPARSE,
        ),
        (
            &[
                ("PaxHeaders/x", XHeader, &pax_record("size", "10")[..]),
                database,
            ],
            "Failed to read archive: PAX size records are not supported",
        ),
    ] {
        assert_eq!(
            tar_db(&common::tar_archive(entries)).await,
            Err(message.to_string())
        );
    }

    // The same in a `.tar.gz`
    let dir = TempDir::new().unwrap();
    let archive_path = dir.path().join("download");
    let tar = common::tar_archive(&[("extension", GNULongName, &too_large), database]);
    std::fs::write(&archive_path, common::gzip(&tar)).unwrap();

    let err = extract_db_from_gzip(&archive_path, &dir.path().join("database"), 1024 * 1024)
        .await
        .unwrap_err();

    assert_eq!(err.to_string(), TOO_LARGE);
    assert_eq!(common::dir_names(dir.path()), vec!["download"]);
}

/// A gzip file is a tar archive, whose database file has a name, or one file that has none
#[tokio::test]
async fn test_extract_db_from_gzip() {
    let tar = common::tar_archive(&[
        ("README.txt", tar::EntryType::Regular, b"readme"),
        ("x.bin", tar::EntryType::Regular, b"a database"),
    ]);
    let long = vec![7; 100_000];

    let cases: [(&[u8], Option<&str>, &[u8]); 5] = [
        (&tar, Some("bin"), b"a database"),
        (b"a database", None, b"a database"),
        (b"", None, b""),
        (&long, None, &long),
        // Too short to be an archive
        (&tar[..200], None, &tar[..200]),
    ];

    for (unpacked, format_ext, written) in cases {
        let dir = TempDir::new().unwrap();
        let archive_path = dir.path().join("download");
        let target_path = dir.path().join("database");
        std::fs::write(&archive_path, common::gzip(unpacked)).unwrap();

        let ext = extract_db_from_gzip(&archive_path, &target_path, 100_000)
            .await
            .unwrap();

        assert_eq!(ext, format_ext);
        assert_eq!(std::fs::read(&target_path).unwrap(), written);
        assert_eq!(common::dir_names(dir.path()), vec!["database", "download"]);
    }

    let dir = TempDir::new().unwrap();
    let archive_path = dir.path().join("download");
    std::fs::write(&archive_path, common::gzip(&long)).unwrap();

    let err = extract_db_from_gzip(&archive_path, &dir.path().join("database"), 99_999)
        .await
        .unwrap_err();

    assert_eq!(err.to_string(), "Refusing to unpack more than 99999 bytes");

    // Packed twice, it is not unpacked twice
    for (unpacked, message) in [
        (
            common::gzip(&common::gzip(b"a database")),
            "The download is a gzip file of another gzip file, which is not supported",
        ),
        (
            zip_archive(&[("x.mmdb", b"a database")]),
            "The download is a gzip file of a ZIP archive, which is not supported",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let archive_path = dir.path().join("download");
        std::fs::write(&archive_path, common::gzip(&unpacked)).unwrap();

        let err = extract_db_from_gzip(&archive_path, &dir.path().join("database"), 100_000)
            .await
            .unwrap_err();

        assert_eq!(err.to_string(), message);
        assert_eq!(common::dir_names(dir.path()), vec!["download"]);
    }
}
