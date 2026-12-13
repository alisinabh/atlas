use crate::{BoxError, engine::MMDB_EXT};
use core::fmt;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use std::io::BufReader;
use std::net::IpAddr;
use std::path::{Component, Path};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

pub const ARCHIVE_EXT: &str = ".tar.gz";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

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
/// `allow_http_var` is the variable that sets it, the error names it.
pub fn validate_download_url(
    url: &str,
    allow_http: bool,
    allow_http_var: &str,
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
        "http" => Err(format!(
            "insecure URL scheme \"http\", use https or set {allow_http_var}=true"
        )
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
    let url = validate_download_url(url, allow_http, allow_http_var)?;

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

        // A leading `./` is harmless and common in hand-made archives (`tar czf x.tar.gz ./dir`)
        if !path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        {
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
