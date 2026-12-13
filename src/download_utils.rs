use crate::{BoxError, engine::MMDB_EXT};
use core::fmt;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use std::ffi::OsStr;
use std::io::{BufReader, Read};
use std::net::IpAddr;
use std::path::{Component, Path};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

pub const ARCHIVE_EXT: &str = ".tar.gz";

/// How a ZIP archive with at least one file starts
pub const ZIP_SIGNATURE: [u8; 4] = *b"PK\x03\x04";

/// IP2Location's own database format
pub(crate) const BIN_EXT: &str = "bin";

/// The extensions of a database file in an archive, in any case
const DB_EXTS: [&str; 2] = [MMDB_EXT, BIN_EXT];

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct AlreadyDownloaded;

impl fmt::Display for AlreadyDownloaded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for AlreadyDownloaded {}

/// Only allows https, or http to loopback hosts, so credentials are never sent in clear text.
///
/// `allow_http` lifts that restriction for any host (e.g. a mirror on a trusted network).
/// `allow_http_var` is the variable that sets it, the error names it. A provider without such a
/// variable passes `None`.
///
/// No error quotes more of the URL than its scheme, it may hold a secret.
pub fn validate_download_url(
    url: &str,
    allow_http: bool,
    allow_http_var: Option<&str>,
) -> Result<reqwest::Url, BoxError> {
    let url = reqwest::Url::parse(url)?;

    let is_loopback = match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    };

    match url.scheme() {
        "https" => Ok(url),
        "http" if is_loopback || allow_http => Ok(url),
        "http" => Err(match allow_http_var {
            Some(allow_http_var) => {
                format!("insecure URL scheme \"http\", use https or set {allow_http_var}=true")
            }
            None => "insecure URL scheme \"http\", use https".to_string(),
        }
        .into()),
        scheme => Err(format!("unsupported URL scheme {scheme:?}, use https").into()),
    }
}

/// Ensures the server supplied archive name can't escape the download directory
pub fn sanitize_archive_filename(filename: &str) -> Result<String, BoxError> {
    let is_plain_name = Path::new(filename)
        .file_name()
        .is_some_and(|name| name == filename);

    if !is_plain_name
        || filename.starts_with('.')
        || !filename.ends_with(ARCHIVE_EXT)
        || filename.len() == ARCHIVE_EXT.len()
    {
        return Err(format!("Invalid archive filename {filename:?}").into());
    }

    Ok(filename.to_string())
}

/// Downloads the archive into `download_dir` and returns its filename.
///
/// If `extracted_dir` is given and already contains the extracted archive, nothing is downloaded
/// and `AlreadyDownloaded` is returned.
///
/// The URL must pass `validate_download_url` with `allow_http` and `allow_http_var`.
pub async fn download_with_basic_auth(
    url: &str,
    allow_http: bool,
    allow_http_var: &str,
    download_dir: &Path,
    extracted_dir: Option<&Path>,
    username: &str,
    password: Option<&str>,
) -> Result<String, BoxError> {
    let url = validate_download_url(url, allow_http, Some(allow_http_var))?;

    let response = reqwest::Client::builder()
        // An https download must not be redirected to plain http
        .https_only(url.scheme() == "https")
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()?
        .get(url)
        .basic_auth(username, password)
        .send()
        .await?;

    // Check if the request was successful
    if !response.status().is_success() {
        return Err(format!("Bad download response status code: {}", response.status()).into());
    }

    // Extract filename from Content-Disposition header
    let filename = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|cd| {
            cd.to_str().ok()?.split(';').find_map(|s| {
                if s.trim().starts_with("filename=") {
                    Some(s.trim().trim_start_matches("filename=").trim_matches('"'))
                } else {
                    None
                }
            })
        })
        .ok_or("Content-Disposition header missing or invalid")?;

    let filename = sanitize_archive_filename(filename)?;

    if let Some(extracted_dir) = extracted_dir
        && tokio::fs::try_exists(extracted_dir.join(filename.trim_end_matches(ARCHIVE_EXT))).await?
    {
        return Err(AlreadyDownloaded.into());
    }

    let full_path = download_dir.join(&filename);

    println!("Saving database in {}", full_path.display());

    // Stream the body of the response
    let mut file = File::create(full_path).await?;
    let mut stream = response.bytes_stream();

    while let Some(item) = stream.next().await {
        let chunk = item?;
        file.write_all(&chunk).await?;
    }

    file.flush().await?;

    Ok(filename)
}

/// Extracts the `.mmdb` files of `dir/filename` into `dir` and removes the archive
pub async fn extract_db(dir: &Path, filename: &str) -> Result<(), BoxError> {
    let full_path = dir.join(filename);

    let (archive_path, target_dir) = (full_path.clone(), dir.to_path_buf());
    tokio::task::spawn_blocking(move || extract_mmdb_files(&archive_path, &target_dir)).await??;

    tokio::fs::remove_file(full_path).await?;

    Ok(())
}

/// Unpacks every regular `*.mmdb` file of a `.tar.gz` archive into `dir`, keeping its relative path.
///
/// Fails on entries that could escape `dir` and if the archive contains no `.mmdb` file.
fn extract_mmdb_files(archive_path: &Path, dir: &Path) -> Result<(), BoxError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    archive.set_preserve_permissions(false);

    let mut extracted = 0;

    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();

        if !entry.header().entry_type().is_file()
            || path.extension().is_none_or(|ext| ext != MMDB_EXT)
        {
            continue;
        }

        if !is_relative_path(&path) {
            return Err(format!("Refusing to extract unsafe path {}", path.display()).into());
        }

        if !entry.unpack_in(dir)? {
            return Err(format!("Refusing to extract unsafe path {}", path.display()).into());
        }

        extracted += 1;
    }

    if extracted == 0 {
        return Err("Failed to extract archive: no .mmdb file found".into());
    }

    Ok(())
}

/// Whether `path` stays below the directory it is joined onto.
///
/// A leading `./` is harmless and common in hand-made archives (`tar czf x.tar.gz ./dir`).
fn is_relative_path(path: &Path) -> bool {
    path.components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

/// Extracts the one database file (`.mmdb` or `.bin`, in any case) of a ZIP archive to
/// `target_path`, whatever it is called in the archive. Nothing else is read from the archive.
///
/// The archive is not trusted. It is refused if it holds no database file or more than one, if
/// two of its entries have the same name, if the extension of the file is not the one of
/// `target_path`, if its path leaves the archive, and if it is larger than `max_bytes`.
pub async fn extract_db_from_zip(
    archive_path: &Path,
    target_path: &Path,
    max_bytes: u64,
) -> Result<(), BoxError> {
    let (archive_path, target_path) = (archive_path.to_path_buf(), target_path.to_path_buf());

    tokio::task::spawn_blocking(move || extract_zip_db_file(&archive_path, &target_path, max_bytes))
        .await?
}

fn extract_zip_db_file(
    archive_path: &Path,
    target_path: &Path,
    max_bytes: u64,
) -> Result<(), BoxError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))
        .map_err(|error| format!("Failed to read archive: {error}"))?;

    // `zip` keeps the last entry of a name, so which file is read would be up to the archive
    if archive.has_duplicate_names() {
        return Err("Failed to extract archive: two of its entries have the same name".into());
    }

    let mut db_entries = Vec::new();

    for index in 0..archive.len() {
        let entry = archive.by_index_data(index)?;

        if entry.is_file() && db_ext(Path::new(entry.name()?.as_ref())).is_some() {
            db_entries.push(index);
        }
    }

    let index = match db_entries[..] {
        [index] => index,
        [] => return Err("Failed to extract archive: no database file found".into()),
        _ => return Err("Failed to extract archive: more than one database file found".into()),
    };

    // Fails for an encrypted entry and for a compression method other than deflate
    let mut entry = archive
        .by_index(index)
        .map_err(|error| format!("Failed to extract archive: {error}"))?;
    let name = entry.name()?.into_owned();

    // The name is not used to write the file, but an archive with such a path is not one to trust.
    // Names are not printed: they are as long and as odd as the archive wants them to be.
    if entry.enclosed_name().is_none() || !is_relative_path(Path::new(&name)) {
        return Err("Refusing to extract a database file with an unsafe path".into());
    }

    let (ext, expected_ext) = (db_ext(Path::new(&name)), target_path.extension());

    if !ext
        .zip(expected_ext)
        .is_some_and(|(ext, expected_ext)| ext.eq_ignore_ascii_case(expected_ext))
    {
        return Err(format!(
            "Failed to extract archive: its database file is a .{} file, expected a .{} file",
            ext.unwrap_or_default().display(),
            expected_ext.unwrap_or_default().display()
        )
        .into());
    }

    let too_large =
        || format!("Refusing to extract a database file of more than {max_bytes} bytes");

    if entry.size() > max_bytes {
        return Err(too_large().into());
    }

    // The size in the header is a claim of the archive. `zip` holds the entry to it, and what is
    // written is counted all the same.
    let mut target = std::fs::File::create_new(target_path)?;
    let mut limited = entry.by_ref().take(max_bytes.saturating_add(1));
    let written = std::io::copy(&mut limited, &mut target)
        .map_err(|error| format!("Failed to extract archive: {error}"))?;

    if written > max_bytes {
        return Err(too_large().into());
    }

    Ok(())
}

/// The extension of `path` if it is one of a database file
fn db_ext(path: &Path) -> Option<&OsStr> {
    path.extension().filter(|ext| {
        DB_EXTS
            .iter()
            .any(|db_ext| ext.eq_ignore_ascii_case(db_ext))
    })
}
