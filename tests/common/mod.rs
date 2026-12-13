#![allow(dead_code)]

use atlas_rs::config::MaxmindConfig;
use atlas_rs::source::{MaxmindSource, Source};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub const CITY_VARIANT: &str = "GeoIP2-City-Test";
pub const ACCOUNT_ID: &str = "account";
pub const LICENSE_KEY: &str = "secret";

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
