use crate::{
    BoxError,
    engine::{BIN_EXT, MMDB_EXT},
};
use core::fmt;
use flate2::bufread::MultiGzDecoder;
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use std::ffi::OsStr;
use std::io::{self, BufReader, Cursor, Read, Write};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

pub const ARCHIVE_EXT: &str = ".tar.gz";

/// How a ZIP archive with at least one file starts
pub const ZIP_SIGNATURE: [u8; 4] = *b"PK\x03\x04";

/// How a gzip file starts
pub const GZIP_SIGNATURE: [u8; 2] = [0x1f, 0x8b];

/// A tar archive starts with the header of its first entry, which names the format at this offset
const TAR_MAGIC_OFFSET: usize = 257;
const TAR_MAGIC: &[u8] = b"ustar";
const TAR_BLOCK_BYTES: usize = 512;

/// The largest entry of a tar archive that only extends the header of the entry behind it: a GNU
/// long name or long link, or PAX records. `tar` holds such an entry in memory whatever its size.
const MAX_TAR_EXTENSION_BYTES: u64 = 64 * 1024;

/// The extensions of a database file in an archive, in any case
const DB_EXTS: [&str; 2] = [MMDB_EXT, BIN_EXT];

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// How much of a response that is not a database is read, and how much of that is reported
pub(crate) const MESSAGE_WINDOW_BYTES: usize = 1024;
pub(crate) const MESSAGE_MAX_CHARS: usize = 200;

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

    tokio::task::spawn_blocking(move || {
        extract_zip_db_file(&archive_path, &target_path, true, max_bytes).map(|_| ())
    })
    .await?
}

/// Like `extract_db_from_zip`, for a caller that does not know the format of the database: the
/// file is written to `target_path` whatever its extension is, and the extension that
/// `Engine::open` knows its format by is returned.
pub async fn extract_any_db_from_zip(
    archive_path: &Path,
    target_path: &Path,
    max_bytes: u64,
) -> Result<&'static str, BoxError> {
    let (archive_path, target_path) = (archive_path.to_path_buf(), target_path.to_path_buf());

    tokio::task::spawn_blocking(move || {
        extract_zip_db_file(&archive_path, &target_path, false, max_bytes)
    })
    .await?
}

fn extract_zip_db_file(
    archive_path: &Path,
    target_path: &Path,
    target_names_the_format: bool,
    max_bytes: u64,
) -> Result<&'static str, BoxError> {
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
        [] => return Err(NO_DB_FILE.into()),
        _ => return Err(MANY_DB_FILES.into()),
    };

    // Fails for an encrypted entry and for a compression method other than deflate
    let mut entry = archive
        .by_index(index)
        .map_err(|error| format!("Failed to extract archive: {error}"))?;
    let name = entry.name()?.into_owned();

    // The name is not used to write the file, but an archive with such a path is not one to trust.
    // Names are not printed: they are as long and as odd as the archive wants them to be.
    if entry.enclosed_name().is_none() || !is_relative_path(Path::new(&name)) {
        return Err(UNSAFE_DB_FILE_PATH.into());
    }

    let (ext, expected_ext) = (db_ext(Path::new(&name)), target_path.extension());

    if target_names_the_format
        && !ext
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

    let format_ext = db_format_ext(Path::new(&name)).ok_or(NO_DB_FILE)?;
    let declared_bytes = entry.size();

    // `zip` holds the entry to the size in its header
    write_db_file(
        &mut entry,
        declared_bytes,
        target_path,
        max_bytes,
        |error| format!("Failed to extract archive: {error}").into(),
    )?;

    Ok(format_ext)
}

const NO_DB_FILE: &str = "Failed to extract archive: no database file found";
const MANY_DB_FILES: &str = "Failed to extract archive: more than one database file found";
const UNSAFE_DB_FILE_PATH: &str = "Refusing to extract a database file with an unsafe path";

/// Writes a database file of an archive to `target_path`, which must not exist.
///
/// `declared_bytes` is the size that the archive claims for it. What is written is counted all
/// the same.
fn write_db_file(
    entry: &mut impl Read,
    declared_bytes: u64,
    target_path: &Path,
    max_bytes: u64,
    read_error: impl FnOnce(io::Error) -> BoxError,
) -> Result<(), BoxError> {
    let too_large =
        || format!("Refusing to extract a database file of more than {max_bytes} bytes");

    if declared_bytes > max_bytes {
        return Err(too_large().into());
    }

    let mut target = std::fs::File::create_new(target_path)?;
    let mut limited = entry.take(max_bytes.saturating_add(1));
    let written = io::copy(&mut limited, &mut target).map_err(read_error)?;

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

/// The extension that `Engine::open` knows the format of a database file by, if `path` is named
/// like one
fn db_format_ext(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?;

    DB_EXTS
        .into_iter()
        .find(|db_ext| ext.eq_ignore_ascii_case(db_ext))
}

/// Whether `head`, the first bytes of a file, is the start of a tar archive
pub fn is_tar(head: &[u8]) -> bool {
    head.get(TAR_MAGIC_OFFSET..TAR_MAGIC_OFFSET + TAR_MAGIC.len()) == Some(TAR_MAGIC)
}

/// Extracts the one database file (`.mmdb` or `.bin`, in any case) of a tar archive to
/// `target_path`, whatever it is called in the archive, and returns the extension that
/// `Engine::open` knows its format by. Nothing else is written.
///
/// The archive is not trusted. Only a regular file is a database file: links, devices and
/// directories are skipped, whatever they are called. It is refused if it holds no database file
/// or more than one, if the path of that file leaves the archive, and if the file is larger than
/// `max_bytes`. So is an archive with a sparse file, or with a long name or PAX records of more
/// than `MAX_TAR_EXTENSION_BYTES`, wherever they are in it.
pub async fn extract_db_from_tar(
    archive_path: &Path,
    target_path: &Path,
    max_bytes: u64,
) -> Result<&'static str, BoxError> {
    let (archive_path, target_path) = (archive_path.to_path_buf(), target_path.to_path_buf());

    tokio::task::spawn_blocking(move || {
        let file = std::fs::File::open(archive_path)?;

        extract_tar_db_file(BufReader::new(file), &target_path, max_bytes)
    })
    .await?
}

/// Unpacks a gzip file. If it holds a tar archive, the one database file of the archive is
/// extracted to `target_path` as `extract_db_from_tar` does it, and its extension is returned.
/// Anything else is one file. It is written to `target_path` as it is and `None` is returned: no
/// name says what it is.
///
/// No more than `max_bytes` are unpacked, whatever becomes of them.
pub async fn extract_db_from_gzip(
    archive_path: &Path,
    target_path: &Path,
    max_bytes: u64,
) -> Result<Option<&'static str>, BoxError> {
    let (archive_path, target_path) = (archive_path.to_path_buf(), target_path.to_path_buf());

    tokio::task::spawn_blocking(move || unpack_gzip_file(&archive_path, &target_path, max_bytes))
        .await?
}

fn unpack_gzip_file(
    archive_path: &Path,
    target_path: &Path,
    max_bytes: u64,
) -> Result<Option<&'static str>, BoxError> {
    const CONTEXT: &str = "Failed to unpack the download";

    let file = std::fs::File::open(archive_path)?;
    let mut unpacked = LimitedReader {
        // A gzip file may be several streams, one after the other
        inner: MultiGzDecoder::new(BufReader::new(file)),
        read: 0,
        max_bytes,
    };

    let mut head = Vec::with_capacity(TAR_BLOCK_BYTES);
    unpacked
        .by_ref()
        .take(TAR_BLOCK_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|error| unpack_error(CONTEXT, error))?;

    if is_tar(&head) {
        let archive = Cursor::new(head).chain(unpacked);

        return extract_tar_db_file(archive, target_path, max_bytes).map(Some);
    }

    // What is packed twice is no database file, and says so better than its first bytes do
    for (signature, packed) in [
        (&GZIP_SIGNATURE[..], "another gzip file"),
        (&ZIP_SIGNATURE[..], "a ZIP archive"),
    ] {
        if head.starts_with(signature) {
            return Err(
                format!("The download is a gzip file of {packed}, which is not supported").into(),
            );
        }
    }

    let mut target = std::fs::File::create_new(target_path)?;
    target.write_all(&head)?;
    io::copy(&mut unpacked, &mut target).map_err(|error| unpack_error(CONTEXT, error))?;

    Ok(None)
}

fn extract_tar_db_file(
    archive: impl Read,
    target_path: &Path,
    max_bytes: u64,
) -> Result<&'static str, BoxError> {
    const CONTEXT: &str = "Failed to read archive";

    let mut archive = tar::Archive::new(archive);
    let mut format_ext = None;
    // The path that a long name or a PAX record gives the entry behind it
    let mut long_path = None;

    // Raw entries: otherwise `tar` reads every entry that extends a header into memory before
    // anything can be said about its size, and builds a list from the map of a sparse file
    let entries = archive
        .entries()
        .map_err(|error| unpack_error(CONTEXT, error))?
        .raw(true);

    for entry in entries {
        let mut entry = entry.map_err(|error| unpack_error(CONTEXT, error))?;
        let entry_type = entry.header().entry_type();

        if entry_type.is_gnu_sparse() {
            return Err(SPARSE_TAR_ENTRY.into());
        }

        if entry_type.is_gnu_longname()
            || entry_type.is_gnu_longlink()
            || entry_type.is_pax_local_extensions()
            || entry_type.is_pax_global_extensions()
        {
            if entry.size() > MAX_TAR_EXTENSION_BYTES {
                return Err(format!(
                    "{CONTEXT}: a long name or a PAX header of more than \
                     {MAX_TAR_EXTENSION_BYTES} bytes"
                )
                .into());
            }

            let mut extension = Vec::new();
            entry
                .by_ref()
                .take(MAX_TAR_EXTENSION_BYTES)
                .read_to_end(&mut extension)
                .map_err(|error| unpack_error(CONTEXT, error))?;

            if entry_type.is_gnu_longname() {
                let name = extension
                    .split(|byte| *byte == 0)
                    .next()
                    .unwrap_or_default();
                long_path = Some(lossy_path(name));
            } else if entry_type.is_pax_local_extensions() {
                long_path = pax_path(&extension)?.or(long_path);
            }

            continue;
        }

        // Of the entry behind it only, whatever that entry is
        let path = match long_path.take() {
            Some(path) => path,
            None => entry
                .path()
                .map_err(|error| unpack_error(CONTEXT, error))?
                .into_owned(),
        };

        if !entry_type.is_file() {
            continue;
        }

        let Some(ext) = db_format_ext(&path) else {
            continue;
        };

        // The archive is read to its end, so a second database file is noticed
        if format_ext.is_some() {
            return Err(MANY_DB_FILES.into());
        }

        // As for a ZIP archive: the name is not used to write the file, and it is not printed
        if !is_relative_path(&path) {
            return Err(UNSAFE_DB_FILE_PATH.into());
        }

        let declared_bytes = entry.size();

        write_db_file(
            &mut entry,
            declared_bytes,
            target_path,
            max_bytes,
            |error| unpack_error("Failed to extract archive", error),
        )?;

        format_ext = Some(ext);
    }

    format_ext.ok_or_else(|| NO_DB_FILE.into())
}

const SPARSE_TAR_ENTRY: &str = "Failed to read archive: sparse files are not supported";

/// The path that PAX records give the entry behind them, if they give one.
///
/// Records that change how the entry is stored are refused: raw entries are read by the size in
/// their header, and a sparse file is no database file as it is stored.
fn pax_path(records: &[u8]) -> Result<Option<PathBuf>, BoxError> {
    let mut path = None;

    for record in tar::PaxExtensions::new(records) {
        let record = record.map_err(|error| unpack_error("Failed to read archive", error))?;

        match record.key_bytes() {
            b"path" => path = Some(lossy_path(record.value_bytes())),
            b"size" => {
                return Err("Failed to read archive: PAX size records are not supported".into());
            }
            key if key.starts_with(b"GNU.sparse") => return Err(SPARSE_TAR_ENTRY.into()),
            _ => {}
        }
    }

    Ok(path)
}

/// A name of an archive as a path. It is only looked at, so what is no UTF-8 in it may be lost.
fn lossy_path(name: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(name).into_owned())
}

/// What a compressed file unpacks to is only known once it is unpacked, so it is counted
struct LimitedReader<R> {
    inner: R,
    read: u64,
    max_bytes: u64,
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.read = self.read.saturating_add(read as u64);

        if self.read > self.max_bytes {
            return Err(io::Error::other(UnpackLimitExceeded(self.max_bytes)));
        }

        Ok(read)
    }
}

#[derive(Debug)]
struct UnpackLimitExceeded(u64);

impl fmt::Display for UnpackLimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Refusing to unpack more than {} bytes", self.0)
    }
}

impl std::error::Error for UnpackLimitExceeded {}

/// An error of unpacking as one line of text
fn unpack_error(context: &str, error: io::Error) -> BoxError {
    let error = match error.downcast::<UnpackLimitExceeded>() {
        Ok(limit) => return limit.into(),
        Err(error) => error.to_string(),
    };

    // `tar` quotes the header field it cannot read and the name of the entry. Nothing of an
    // archive is printed: it is as long and as odd as the archive wants it to be.
    let reason = if error.contains(" when getting ") {
        "one of its headers cannot be read".to_string()
    } else {
        printable_message(error.as_bytes(), &[])
    };

    format!("{context}: {reason}").into()
}

/// Why a redirect was not followed, for a redirect policy to refuse with. The reason is fixed
/// text, so it can be printed where the error of `reqwest` around it cannot.
#[derive(Debug)]
pub(crate) struct RedirectRefused(pub(crate) &'static str);

impl fmt::Display for RedirectRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for RedirectRefused {}

/// A `reqwest` error as text. The error itself is not passed on: `without_url` only takes the URL
/// off the outermost error, and an error nested in it may name the URL that a redirect led to.
pub(crate) fn request_error(error: reqwest::Error) -> BoxError {
    let mut nested = std::error::Error::source(&error);
    let mut refused_redirect = None;

    while let Some(source) = nested {
        if let Some(refused) = source.downcast_ref::<RedirectRefused>() {
            refused_redirect = Some(refused.0);
        }
        nested = source.source();
    }

    let cause = if let Some(reason) = refused_redirect {
        format!(": {reason}")
    } else if error.is_timeout() {
        ": timed out".to_string()
    } else if error.is_connect() {
        ": could not connect".to_string()
    } else {
        String::new()
    };

    format!("{}{cause}", error.without_url()).into()
}

/// A download as it is saved. No header is trusted to say how large it gets.
pub(crate) struct LimitedFile {
    file: File,
    written: u64,
    max_bytes: u64,
    /// What is downloaded, for the error: `an archive`
    what: &'static str,
}

impl LimitedFile {
    pub(crate) async fn create(
        path: &Path,
        max_bytes: u64,
        what: &'static str,
    ) -> io::Result<Self> {
        Ok(Self {
            file: File::create(path).await?,
            written: 0,
            max_bytes,
            what,
        })
    }

    pub(crate) async fn append(&mut self, bytes: &[u8]) -> Result<(), BoxError> {
        self.written += bytes.len() as u64;

        if self.written > self.max_bytes {
            return Err(format!(
                "Refusing to download {} of more than {} bytes",
                self.what, self.max_bytes
            )
            .into());
        }

        self.file.write_all(bytes).await?;

        Ok(())
    }

    pub(crate) async fn flush(&mut self) -> io::Result<()> {
        self.file.flush().await
    }
}

/// The start of what a server sent in place of a database, made fit for a log line: short,
/// without control characters, and without any of `secrets` in case the server echoes the request
pub(crate) fn printable_message(body: &[u8], secrets: &[&str]) -> String {
    redacted_message(body, secrets, false)
}

/// Like `printable_message`, and a secret is also hidden where it is written with other ASCII
/// upper and lower case letters
pub(crate) fn printable_message_ignoring_case(body: &[u8], secrets: &[&str]) -> String {
    redacted_message(body, secrets, true)
}

fn redacted_message(body: &[u8], secrets: &[&str], ignore_ascii_case: bool) -> String {
    let is_cut_off = body.len() >= MESSAGE_WINDOW_BYTES;
    let body = &body[..body.len().min(MESSAGE_WINDOW_BYTES)];
    let original = String::from_utf8_lossy(body);

    // Lowering ASCII letters moves no character, so what is found in the lowered text is at the
    // same place in the original one
    let lowered = |text: &str| match ignore_ascii_case {
        true => text.to_ascii_lowercase(),
        false => text.to_string(),
    };
    let message = lowered(&original);

    // Marked first and replaced afterwards, so no secret is looked for in what replaced another
    let mut is_secret = vec![false; message.len()];
    let mut end = message.len();

    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        let secret = &lowered(secret);
        let mut from = 0;

        // Every occurrence, also one that begins within another
        while let Some(found) = message[from..].find(secret.as_str()) {
            let start = from + found;
            is_secret[start..start + secret.len()].fill(true);
            from = start + secret.chars().next().map_or(1, char::len_utf8);
        }

        // The cut may be in the middle of the secret
        let cut_off_secret = (1..secret.len())
            .rev()
            .filter(|&len| secret.is_char_boundary(len))
            .find(|&len| message.ends_with(&secret[..len]));

        if is_cut_off && let Some(len) = cut_off_secret {
            end = end.min(message.len() - len);
        }
    }

    let mut redacted = String::with_capacity(end);
    let mut in_secret = false;

    for (at, character) in original[..end].char_indices() {
        if !is_secret[at] {
            redacted.push(character);
        } else if !in_secret {
            redacted.push_str("<redacted>");
        }

        in_secret = is_secret[at];
    }

    let message: String = redacted
        .split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MESSAGE_MAX_CHARS)
        .collect();

    if message.is_empty() {
        "nothing".to_string()
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MESSAGE_WINDOW_BYTES, RedirectRefused, printable_message, printable_message_ignoring_case,
        request_error,
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    /// The error of a request that is redirected to a URL with a token in it, where the redirect
    /// is refused with an error that names that URL. `reqwest` does the same when it refuses to
    /// go from https to http.
    async fn refused_redirect_error() -> reqwest::Error {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", "/storage?token=s3cret"),
            )
            .mount(&server)
            .await;
        let refuse = reqwest::redirect::Policy::custom(|attempt| {
            let reason = format!("refused to follow to {}", attempt.url());
            attempt.error(reason)
        });

        reqwest::Client::builder()
            .redirect(refuse)
            .build()
            .unwrap()
            .get(format!("{}/download?token=s3cret", server.uri()))
            .send()
            .await
            .unwrap_err()
    }

    /// `without_url` takes the URL off the outermost error only
    #[tokio::test]
    async fn test_request_error_keeps_no_nested_error() {
        let without_url = refused_redirect_error().await.without_url();

        assert!(!without_url.to_string().contains("s3cret"));
        assert!(format!("{without_url:?}").contains("s3cret"));

        let error = request_error(refused_redirect_error().await);

        assert_eq!(error.to_string(), "error following redirect");
        assert!(!format!("{error:?}").contains("s3cret"), "{error:?}");
        assert!(error.source().is_none());
        assert!(!error.is::<reqwest::Error>());
    }

    /// The reason of a policy that refuses a redirect is fixed text, and it is all that is kept
    #[tokio::test]
    async fn test_request_error_says_why_a_redirect_was_refused() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", "/storage?token=s3cret"),
            )
            .mount(&server)
            .await;
        let refuse = reqwest::redirect::Policy::custom(|attempt| {
            attempt.error(RedirectRefused("it leads nowhere"))
        });

        let error = reqwest::Client::builder()
            .redirect(refuse)
            .build()
            .unwrap()
            .get(format!("{}/download?token=s3cret", server.uri()))
            .send()
            .await
            .unwrap_err();
        let error = request_error(error);

        assert_eq!(
            error.to_string(),
            "error following redirect: it leads nowhere"
        );
        assert!(!format!("{error:?}").contains("s3cret"), "{error:?}");
        assert!(error.source().is_none());
    }

    #[test]
    fn test_printable_message_ignoring_case() {
        let secrets = ["K3y-One", "p4ss%2Fword", "caf\u{e9}S3cret"];

        for (body, message) in [
            ("no secret here", "no secret here"),
            ("Unknown key K3y-One.", "Unknown key <redacted>."),
            ("Unknown key k3y-one.", "Unknown key <redacted>."),
            ("Unknown key K3Y-ONE.", "Unknown key <redacted>."),
            ("p4ss%2fword P4SS%2FWORD", "<redacted> <redacted>"),
            // Only ASCII letters are the same in other case
            (
                "caf\u{e9}s3CRET caf\u{c9}S3cret",
                "<redacted> caf\u{c9}S3cret",
            ),
            // What is around a secret keeps its case
            ("\u{c4}BC k3Y-oNE \u{df}X", "\u{c4}BC <redacted> \u{df}X"),
        ] {
            assert_eq!(
                printable_message_ignoring_case(body.as_bytes(), &secrets),
                message
            );
        }

        // As it is written only, where the case is not ignored
        assert_eq!(
            printable_message(b"k3y-one K3y-One", &secrets),
            "k3y-one <redacted>"
        );

        // A secret that is cut off, in other case
        let mut body = b"start".to_vec();
        body.resize(MESSAGE_WINDOW_BYTES - 4, b' ');
        body.extend_from_slice(b"k3Y-oNE");

        assert_eq!(printable_message_ignoring_case(&body, &secrets), "start");
        assert_eq!(printable_message(&body, &secrets), "start k3Y-");
    }

    #[test]
    fn test_printable_message_hides_every_secret() {
        for (body, message) in [
            ("no secret here", "no secret here"),
            (
                "GET /k3y-one/db.mmdb?token=k3y-two failed",
                "GET /<redacted>/db.mmdb?token=<redacted> failed",
            ),
            // Next to each other they are one
            ("k3y-onek3y-two", "<redacted>"),
            ("k3y-onek3y-one", "<redacted>"),
            ("a k3y-k3y-one b", "a k3y-<redacted> b"),
            ("<redacted> k3y-two", "<redacted> <redacted>"),
        ] {
            assert_eq!(
                printable_message(body.as_bytes(), &["k3y-one", "k3y-two", ""]),
                message
            );
        }

        // An occurrence that begins within another one
        assert_eq!(printable_message(b"xaaax", &["aa"]), "x<redacted>x");
        assert_eq!(
            printable_message(b"abab ababab", &["abab"]),
            "<redacted> <redacted>"
        );
        // What replaces a secret is not searched for another one
        assert_eq!(
            printable_message(b"k3y-one", &["k3y-one", "redacted", "<"]),
            "<redacted>"
        );
        assert_eq!(
            printable_message(b"caf\xc3\xa9 \xc3\xa9", &["\u{e9}"]),
            "caf<redacted> <redacted>"
        );
    }

    /// What is read of a long response may end in the middle of any of the secrets
    #[test]
    fn test_printable_message_hides_a_cut_off_secret() {
        const SECRETS: [&str; 3] = ["first-s3cret", "second/s3cret", "third"];

        for secret in SECRETS {
            for cut in 0..=secret.len() {
                // Mostly white space, so the end of the window is within what is reported
                let mut body = b"start".to_vec();
                body.resize(MESSAGE_WINDOW_BYTES - cut, b' ');
                body.extend_from_slice(secret.as_bytes());

                let message = printable_message(&body, &SECRETS);

                assert!(message.starts_with("start"), "{message}");
                for len in 3..=secret.len() {
                    assert!(!message.contains(&secret[..len]), "{cut}: {message}");
                }
            }
        }
    }
}
