#![allow(dead_code)]

use atlas_rs::config::{Ip2LocationConfig, MaxmindConfig};
use atlas_rs::source::{Ip2LocationSource, MaxmindSource, Source};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub const CITY_VARIANT: &str = "GeoIP2-City-Test";
pub const ACCOUNT_ID: &str = "account";
pub const LICENSE_KEY: &str = "secret";

/// The build time of `city_mmdb()`, 2024-01-08
pub const CITY_BUILD_EPOCH: u32 = 1_704_728_164;
pub const IP2LOCATION_TOKEN: &str = "t0kenS3cret";

pub fn test_data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests-data")
}

/// Copies `tests-data/<variant>_1` into a fresh temp dir so tests can mutate it.
pub fn temp_db_dir(variant: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let src = test_data_dir().join(format!("{variant}_1"));
    let dst = dir.path().join(format!("{variant}_1"));
    std::fs::create_dir(&dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
    }
    dir
}

/// Builds `<dir_name>.tar.gz` containing `<dir_name>/<variant>.mmdb` with the given contents.
pub fn make_archive(dir_name: &str, variant: &str, mmdb: &[u8]) -> Vec<u8> {
    raw_archive(&[
        (&format!("{dir_name}/{variant}.mmdb"), mmdb),
        (&format!("{dir_name}/LICENSE.txt"), b"license"),
    ])
}

/// Builds a `.tar.gz` of regular files with the given raw (unvalidated) entry names.
pub fn raw_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));

    for (name, contents) in entries {
        let mut header = tar::Header::new_gnu();
        let raw_name = &mut header.as_old_mut().name;
        raw_name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        builder.append(&header, *contents).unwrap();
    }

    builder.into_inner().unwrap().finish().unwrap()
}

pub fn city_mmdb() -> Vec<u8> {
    std::fs::read(
        test_data_dir()
            .join(format!("{CITY_VARIANT}_1"))
            .join(format!("{CITY_VARIANT}.mmdb")),
    )
    .unwrap()
}

/// `mmdb` as if it was built at `build_epoch`
pub fn mmdb_built_at(mmdb: &[u8], build_epoch: u32) -> Vec<u8> {
    // The key in the metadata map, then its value: an unsigned 64 bit integer of four bytes
    const KEY: &[u8] = b"build_epoch\x04\x02";

    let metadata = mmdb
        .windows(14)
        .rposition(|window| window == b"\xab\xcd\xefMaxMind.com")
        .unwrap();
    let key = mmdb[metadata..]
        .windows(KEY.len())
        .position(|window| window == KEY)
        .unwrap();
    let value = metadata + key + KEY.len();

    let mut mmdb = mmdb.to_vec();
    mmdb[value..value + 4].copy_from_slice(&build_epoch.to_be_bytes());
    mmdb
}

/// Builds a ZIP archive of deflated files with the given raw (unvalidated) entry names.
pub fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));

    for (name, contents) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(contents).unwrap();
    }

    writer.finish().unwrap().into_inner()
}

/// Builds the archive of an IP2Location package: the database as `db_name`, next to text files.
pub fn ip2location_archive(db_name: &str, db: &[u8]) -> Vec<u8> {
    zip_archive(&[
        ("LICENSE_LITE.TXT", b"license"),
        ("README_LITE.TXT", b"readme"),
        (db_name, db),
    ])
}

pub fn ip2location_config(code: &str, server_uri: &str) -> Ip2LocationConfig {
    Ip2LocationConfig {
        code: code.to_string(),
        url_template: format!("{server_uri}/download?token={{TOKEN}}&file={{CODE}}"),
        token: Some(IP2LOCATION_TOKEN.to_string()),
    }
}

/// The IP2Location source of the package `code` that downloads from `server_uri`
pub fn ip2location_source(code: &str, server_uri: &str) -> Source {
    Source::Ip2Location(Ip2LocationSource::new(ip2location_config(code, server_uri)))
}

pub fn maxmind_config(variant: &str, server_uri: &str) -> MaxmindConfig {
    MaxmindConfig {
        variant: variant.to_string(),
        url_template: format!("{server_uri}/geoip/databases/{{VARIANT}}/download"),
        allow_http: false,
        account_id: Some(ACCOUNT_ID.to_string()),
        license_key: Some(LICENSE_KEY.to_string()),
    }
}

/// The MaxMind source of `variant` that downloads from `server_uri`
pub fn source(variant: &str, server_uri: &str) -> Source {
    Source::Maxmind(MaxmindSource::new(maxmind_config(variant, server_uri)))
}

/// The MaxMind source of `variant` without credentials, so it cannot download anything
pub fn source_without_credentials(variant: &str) -> Source {
    Source::Maxmind(MaxmindSource::new(MaxmindConfig {
        variant: variant.to_string(),
        ..MaxmindConfig::default()
    }))
}

pub fn archive_response(dir_name: &str, body: Vec<u8>) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200)
        .insert_header(
            "content-disposition",
            format!("attachment; filename={dir_name}.tar.gz").as_str(),
        )
        .set_body_bytes(body)
}

pub fn dir_names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Values of the MMDB data format, for the records of `mmdb_of_two_records`
pub mod mmdb_value {
    /// The control bytes of a value: its type and its size, or its length for a map or an array
    fn control(type_number: u8, size: usize) -> Vec<u8> {
        let (size_bits, size_bytes) = match size {
            0..29 => (size as u8, vec![]),
            29..285 => (29, vec![(size - 29) as u8]),
            285..65_821 => (30, ((size - 285) as u16).to_be_bytes().to_vec()),
            _ => panic!("not supported: a size of {size}"),
        };

        let mut control = match type_number {
            0..8 => vec![(type_number << 5) | size_bits],
            _ => vec![size_bits, type_number - 7],
        };
        control.extend(size_bytes);
        control
    }

    fn value(type_number: u8, payload: &[u8]) -> Vec<u8> {
        [control(type_number, payload.len()).as_slice(), payload].concat()
    }

    /// A pointer to the value at `offset` of the data section
    pub fn pointer(offset: usize) -> Vec<u8> {
        assert!(offset < 2048);
        vec![0x20 | (offset >> 8) as u8, offset as u8]
    }

    pub fn string(string: &str) -> Vec<u8> {
        value(2, string.as_bytes())
    }

    pub fn double(double: f64) -> Vec<u8> {
        value(3, &double.to_be_bytes())
    }

    pub fn bytes(bytes: &[u8]) -> Vec<u8> {
        value(4, bytes)
    }

    pub fn uint16(uint: u16) -> Vec<u8> {
        value(5, &uint.to_be_bytes())
    }

    pub fn uint32(uint: u32) -> Vec<u8> {
        value(6, &uint.to_be_bytes())
    }

    /// The start of a map, its keys and values follow in turns
    pub fn map(entries: usize) -> Vec<u8> {
        control(7, entries)
    }

    pub fn int32(int: i32) -> Vec<u8> {
        value(8, &int.to_be_bytes())
    }

    pub fn uint64(uint: u64) -> Vec<u8> {
        value(9, &uint.to_be_bytes())
    }

    pub fn uint128(uint: u128) -> Vec<u8> {
        value(10, &uint.to_be_bytes())
    }

    /// The start of an array, its elements follow
    pub fn array(len: usize) -> Vec<u8> {
        control(11, len)
    }

    pub fn boolean(boolean: bool) -> Vec<u8> {
        control(14, usize::from(boolean))
    }

    pub fn float(float: f32) -> Vec<u8> {
        value(15, &float.to_be_bytes())
    }
}

/// An IPv4 database of two records: `low` for the addresses below 128.0.0.0, `high` for the
/// others. They are MMDB data as it is stored, so a test can store what no writer would. The data
/// section is `low` followed by `high`.
pub fn mmdb_of_two_records(low: &[u8], high: &[u8]) -> Vec<u8> {
    use mmdb_value::{array, map, string, uint16, uint32, uint64};

    const NODE_COUNT: u32 = 1;
    const DATA_SEPARATOR: [u8; 16] = [0; 16];

    // A record of the search tree beyond the node count points into the data section
    let tree_record = |offset: usize| {
        let record = NODE_COUNT + DATA_SEPARATOR.len() as u32 + offset as u32;
        record.to_be_bytes()[1..].to_vec()
    };

    [
        // The one node of the tree: the first bit of an address decides
        tree_record(0),
        tree_record(low.len()),
        DATA_SEPARATOR.to_vec(),
        low.to_vec(),
        high.to_vec(),
        b"\xab\xcd\xefMaxMind.com".to_vec(),
        map(9),
        string("binary_format_major_version"),
        uint16(2),
        string("binary_format_minor_version"),
        uint16(0),
        string("build_epoch"),
        uint64(u64::from(CITY_BUILD_EPOCH)),
        string("database_type"),
        string("Test"),
        string("description"),
        map(0),
        string("ip_version"),
        uint16(4),
        string("languages"),
        array(0),
        string("node_count"),
        uint32(NODE_COUNT),
        string("record_size"),
        uint16(24),
    ]
    .concat()
}
