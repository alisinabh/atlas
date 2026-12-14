use super::{DOWNLOAD_TIMEOUT, Fetched, MAX_DATABASE_BYTES, build_date};
use crate::{
    BoxError,
    config::{URL_ALLOW_HTTP_VAR, UrlConfig, normalize_db_name, percent_encode, validate_db_name},
    database::{Database, version_dir_exists},
    download_utils::{
        CONNECT_TIMEOUT, GZIP_SIGNATURE, LimitedFile, MESSAGE_WINDOW_BYTES, READ_TIMEOUT,
        RedirectRefused, ZIP_SIGNATURE, extract_any_db_from_zip, extract_db_from_gzip,
        extract_db_from_tar, is_tar, printable_message_ignoring_case, request_error,
        validate_download_url,
    },
    engine::{BIN_EXT, MMDB_EXT},
    network_utils::SpecialIPCheck,
};
use futures_util::StreamExt;
use reqwest::header::{ETAG, HeaderMap, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A check that the server answers with the whole file, instead of saying that the file has not
/// changed, is not repeated within a day. The update interval may be short and a failed update
/// is tried again after five minutes, and neither is to download a database of some hundred MB
/// from a free server that often. The free databases come out daily at most.
const MIN_DOWNLOAD_INTERVAL_SECS: u64 = 24 * 60 * 60;

const DOWNLOAD_FILE: &str = "download";

/// Holds the database until its build date, and with it its version directory, is known
const UNVERSIONED_DIR: &str = "extracted";

/// The database in `UNVERSIONED_DIR` until its format, and with it its extension, is known
const UNPACKED_FILE: &str = "database";

/// The `ETag` and the `Last-Modified` header of the download that a version directory holds, so
/// the next check can ask for the file only if it has changed. It is installed and removed with
/// its version directory. Without it, or with one that cannot be used, the file is downloaded.
///
/// Its first line is a fingerprint of the URL that was asked. Validators say nothing about the
/// file behind another URL: sent there, they may be answered as if that file was the installed
/// one. So without the fingerprint of the URL that is asked now, they are not used.
const VALIDATORS_FILE: &str = "http-validators";
const VALIDATORS_TEMPORARY_FILE: &str = ".http-validators.tmp";
const URL_KEY: &str = "url";
const ETAG_KEY: &str = "etag";
const LAST_MODIFIED_KEY: &str = "last-modified";

/// A longer `ETag` or `Last-Modified` value is not kept. An `ETag` of a storage service has
/// about 40 characters.
const MAX_VALIDATOR_BYTES: usize = 512;

/// A part of the URL that is shorter is not looked for in what a server answered: words such as
/// `v1` or `db` would blank out the answer. So a server that echoes less than this of a token
/// gets that into a log line.
const MIN_SECRET_CHARS: usize = 4;

/// As many redirects are followed as `reqwest` follows without a policy
const MAX_REDIRECTS: usize = 10;

const TOO_MANY_REDIRECTS: &str = "too many redirects";
const REDIRECT_LEAVES_SERVER: &str = "the target is another host or port, which is only followed \
                                      for an https URL without DB_DOWNLOAD_ALLOW_HTTP=true";
const REDIRECT_TO_INTERNAL_ADDRESS: &str = "the target is an IP address that is not public";

/// How the metadata of an MMDB file starts. It is at the end of the file and at most this long.
const MMDB_METADATA_MARKER: &[u8] = b"\xab\xcd\xefMaxMind.com";
const MMDB_METADATA_MAX_BYTES: u64 = 128 * 1024;

const BIN_HEADER_BYTES: usize = 64;

/// One database file behind a URL: as it is, as a gzip file, or in a tar, `.tar.gz` or ZIP
/// archive. What the download is, and which format the database has, is told from the content.
///
/// The version is the build date of the database (`dbip-country_20240501`), which is only known
/// once it is downloaded. A server that sends an `ETag` or a `Last-Modified` header is asked
/// with a conditional request, so an unchanged file is not downloaded again.
#[derive(Debug)]
pub struct UrlSource {
    config: UrlConfig,
    max_database_bytes: u64,
    download_timeout: Duration,
    /// Whether the last check downloaded the file and the next one is expected to do so again,
    /// see `min_fetch_interval_secs`. Not kept across a restart.
    downloads_at_every_check: AtomicBool,
}

/// What a download is, told from how it starts
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Payload {
    Zip,
    Gzip,
    Tar,
    /// A database file as it is. Which format it has is told once it is saved.
    Database,
}

/// What a server said to identify the file it sent
#[derive(Debug, Default, PartialEq, Eq)]
struct Validators {
    etag: Option<String>,
    last_modified: Option<String>,
}

/// A download that is saved
struct Download {
    payload: Payload,
    validators: Validators,
    /// Whether the configured server sent it. What a server that the download was redirected
    /// to answered is not printed: the download server chose that server, and it may be one
    /// that only Atlas can reach.
    is_quotable: bool,
}

impl UrlSource {
    pub fn new(mut config: UrlConfig) -> Self {
        // Not every configuration comes from `Config`, which does this too
        config.name = normalize_db_name(&config.name);

        Self {
            config,
            max_database_bytes: MAX_DATABASE_BYTES,
            download_timeout: DOWNLOAD_TIMEOUT,
            downloads_at_every_check: AtomicBool::new(false),
        }
    }

    /// Replaces the time limit of a download, so a test of it does not wait for an hour
    pub fn with_download_timeout(mut self, download_timeout: Duration) -> Self {
        self.download_timeout = download_timeout;
        self
    }

    /// Replaces `MAX_DATABASE_BYTES`, so a test of the limit does not need gigabytes
    pub fn with_max_database_bytes(mut self, max_database_bytes: u64) -> Self {
        self.max_database_bytes = max_database_bytes;
        self
    }

    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// The format of the database is not known before it is downloaded, so its file is looked
    /// for: `{name}.bin` if the directory holds one and no `{name}.mmdb`, otherwise
    /// `{name}.mmdb`. A version directory that was fetched holds one of the two.
    pub fn db_file(&self, version_dir: &Path) -> PathBuf {
        let mmdb = version_dir.join(self.db_file_name(MMDB_EXT));
        let bin = version_dir.join(self.db_file_name(BIN_EXT));

        if bin.is_file() && !mmdb.is_file() {
            bin
        } else {
            mmdb
        }
    }

    fn db_file_name(&self, ext: &str) -> String {
        format!("{}.{ext}", self.config.name)
    }

    /// None while the server answers a check without sending the file, and a day once a check
    /// was answered with the whole file and nothing says that the next one will not be: the
    /// server sent no validator, the download was of no use, or it was the database that is
    /// installed.
    pub fn min_fetch_interval_secs(&self) -> u64 {
        if self.downloads_at_every_check.load(Ordering::Relaxed) {
            MIN_DOWNLOAD_INTERVAL_SECS
        } else {
            0
        }
    }

    /// Asks for the file if it is not the one that is installed. A server that cannot tell sends
    /// it, and an installed version is then noticed by the build date of the database.
    pub async fn fetch(
        &self,
        staging_path: &Path,
        versions_path: Option<&Path>,
    ) -> Result<Option<Fetched>, BoxError> {
        // The name becomes a file name below, and a source can be built without `Config`
        validate_db_name(&self.config.name)?;

        let url = validate_download_url(
            &self.config.url,
            self.config.allow_http,
            Some(URL_ALLOW_HTTP_VAR),
        )?;
        let secrets = url_secrets(&self.config.url, &url);
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let url_fingerprint = url_fingerprint(&url);

        self.downloads_at_every_check
            .store(false, Ordering::Relaxed);

        // Without the installed versions a broken database is replaced, so the file is needed
        // whether it has changed or not
        let installed = match versions_path {
            Some(versions_path) => {
                self.installed_validators(versions_path, &url_fingerprint)
                    .await
            }
            None => Validators::default(),
        };

        let download_path = staging_path.join(DOWNLOAD_FILE);
        let Some(download) = self
            .download(url, &secrets, &installed, &download_path)
            .await?
        else {
            println!("Database has not changed since it was downloaded");

            return Ok(None);
        };
        let Download {
            payload,
            validators,
            is_quotable,
        } = download;

        let unversioned_dir = staging_path.join(UNVERSIONED_DIR);
        tokio::fs::create_dir(&unversioned_dir).await?;
        let unpacked_path = unversioned_dir.join(UNPACKED_FILE);
        let max_bytes = self.max_database_bytes;

        // An archive names its database file, and the name says which format it has
        let named_ext = match payload {
            Payload::Zip => {
                Some(extract_any_db_from_zip(&download_path, &unpacked_path, max_bytes).await?)
            }
            Payload::Tar => {
                Some(extract_db_from_tar(&download_path, &unpacked_path, max_bytes).await?)
            }
            Payload::Gzip => {
                extract_db_from_gzip(&download_path, &unpacked_path, max_bytes).await?
            }
            Payload::Database => {
                tokio::fs::rename(&download_path, &unpacked_path).await?;
                None
            }
        };

        if payload != Payload::Database {
            tokio::fs::remove_file(&download_path).await?;
        }

        let ext = match named_ext {
            Some(ext) => ext,
            None => db_format(&unpacked_path, is_quotable.then_some(&secrets)).await?,
        };

        // `Engine::open` picks the engine by this extension
        let db_file = unversioned_dir.join(self.db_file_name(ext));
        tokio::fs::rename(&unpacked_path, &db_file).await?;

        let build_date = build_date(db_file.clone()).await?;
        let version_dir = format!("{}_{build_date}", self.name());

        if let Some(versions_path) = versions_path
            && version_dir_exists(versions_path, &version_dir).await?
        {
            let installed_dir = versions_path.join(&version_dir);
            let stored = (&validators, url_fingerprint.as_str());

            self.note_installed_version(&version_dir, &installed_dir, db_file, stored)
                .await;
            tokio::fs::remove_dir_all(&unversioned_dir).await?;

            return Ok(None);
        }

        if !validators.is_empty() {
            validators.write(&unversioned_dir, &url_fingerprint).await?;
        }

        let staged_db_path = staging_path.join(&version_dir);
        tokio::fs::rename(&unversioned_dir, &staged_db_path).await?;

        // With a validator the next check is a conditional one
        self.downloads_at_every_check
            .store(validators.is_empty(), Ordering::Relaxed);

        Ok(Some(Fetched {
            db_file: self.db_file(&staged_db_path),
            version_dir,
        }))
    }

    /// The validators of the newest installed version, which is the one that is loaded, if it
    /// was downloaded from the URL with this fingerprint
    async fn installed_validators(
        &self,
        versions_path: &Path,
        url_fingerprint: &str,
    ) -> Validators {
        match Database::latest_version(self.name(), versions_path).await {
            Ok(Some(version_dir)) => Validators::read(&version_dir, url_fingerprint).await,
            _ => Validators::default(),
        }
    }

    /// The download has the build date of a version that is installed. If it is that very file,
    /// its validators are stored with the installed version: they were lost, they are those of
    /// another URL, or the server names the same file differently now. A download with other
    /// content is not installed, because a version is its build date.
    async fn note_installed_version(
        &self,
        version_dir: &str,
        installed_dir: &Path,
        db_file: PathBuf,
        (validators, url_fingerprint): (&Validators, &str),
    ) {
        let installed_file = self.db_file(installed_dir);
        let is_installed_file =
            tokio::task::spawn_blocking(move || same_content(&db_file, &installed_file))
                .await
                .is_ok_and(|same| same.unwrap_or(false));

        if !is_installed_file {
            println!(
                "Database {version_dir} is already installed. The download has its build date \
                 and other content, it is not installed."
            );
        } else {
            println!("Database {version_dir} is already installed");

            if !validators.is_empty()
                && let Err(reason) = validators.write(installed_dir, url_fingerprint).await
            {
                println!("Failed to store the validators of {version_dir}: {reason}");
            }
        }
    }

    /// Saves what the server sends in `download_path` and returns what it is, with the
    /// validators the server sent. `None` if the server says that the file is the one that
    /// `installed` describes.
    ///
    /// The URL may hold a token. It is never printed, and no `reqwest` error is passed on.
    async fn download(
        &self,
        url: reqwest::Url,
        secrets: &[&str],
        installed: &Validators,
        download_path: &Path,
    ) -> Result<Option<Download>, BoxError> {
        let (configured_url, allow_http) = (url.clone(), self.config.allow_http);
        let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
            let refused = if attempt.previous().len() > MAX_REDIRECTS {
                Some(TOO_MANY_REDIRECTS)
            } else {
                refused_redirect(&configured_url, allow_http, attempt.url())
            };

            match refused {
                // `reqwest` names the URL in the error it makes of this one
                Some(reason) => attempt.error(RedirectRefused(reason)),
                None => attempt.follow(),
            }
        });

        let mut request = reqwest::Client::builder()
            // An https download must not be redirected to plain http
            .https_only(url.scheme() == "https")
            .redirect(redirect_policy)
            // A host that the download is redirected to must not learn the URL
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .timeout(self.download_timeout)
            .build()
            .map_err(request_error)?
            .get(url.clone());

        if let Some(etag) = &installed.etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = &installed.last_modified {
            request = request.header(IF_MODIFIED_SINCE, last_modified);
        }

        let response = request.send().await.map_err(request_error)?;

        // Only an answer if something was asked
        if response.status() == reqwest::StatusCode::NOT_MODIFIED && !installed.is_empty() {
            return Ok(None);
        }

        if !response.status().is_success() {
            return Err(format!("Bad download response status code: {}", response.status()).into());
        }

        self.downloads_at_every_check.store(true, Ordering::Relaxed);

        let is_quotable = is_same_server(&url, response.url());
        let validators = Validators::from_headers(response.headers());
        let mut body = response.bytes_stream();
        let mut head = Vec::new();

        while head.len() < MESSAGE_WINDOW_BYTES {
            let Some(chunk) = body.next().await else {
                break;
            };

            head.extend_from_slice(&chunk.map_err(request_error)?);
        }

        let Some(payload) = Payload::of(&head) else {
            return Err(no_database_message(&head, is_quotable.then_some(secrets)).into());
        };

        println!("Saving database in {}", download_path.display());

        let mut download =
            LimitedFile::create(download_path, self.max_database_bytes, "a file").await?;

        download.append(&head).await?;

        while let Some(chunk) = body.next().await {
            download.append(&chunk.map_err(request_error)?).await?;
        }

        download.flush().await?;

        Ok(Some(Download {
            payload,
            validators,
            is_quotable,
        }))
    }
}

/// Why a redirect of the download to `target` is not followed, if it is not.
///
/// The download server chooses the target, and so does whoever can change what it sends over
/// plain http. Neither is to make Atlas ask a server that only Atlas can reach:
///
/// - Where plain http is allowed, the download stays on the configured host and port.
/// - An IP address that is not routed in the internet is no target, unless it is the configured
///   host. A host name that resolves to such an address is not noticed.
fn refused_redirect(
    configured: &reqwest::Url,
    allow_http: bool,
    target: &reqwest::Url,
) -> Option<&'static str> {
    let is_http_allowed = allow_http || configured.scheme() == "http";

    if is_http_allowed && !is_same_server(configured, target) {
        return Some(REDIRECT_LEAVES_SERVER);
    }

    let is_internal_address = target
        .host_str()
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
        .and_then(|host| host.parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_special_ip());

    if is_internal_address && target.host_str() != configured.host_str() {
        return Some(REDIRECT_TO_INTERNAL_ADDRESS);
    }

    None
}

/// Whether two URLs are of one host and port
fn is_same_server(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default()
}

/// What is said of an answer that is no database. Its start is quoted without `secrets`, and
/// not at all without them: then it is not the answer of the download server.
fn no_database_message(head: &[u8], secrets: Option<&[&str]>) -> String {
    match secrets {
        Some(secrets) => format!(
            "The download server sent no database, it answered: {}",
            printable_message_ignoring_case(head, secrets)
        ),
        None => "The server that the download was redirected to sent no database".to_string(),
    }
}

impl Payload {
    /// `None` for text, which is what a server sends in place of the file when it fails.
    ///
    /// Neither database format starts with a signature, so a database file is not recognised
    /// here. But both are binary and have zero bytes in their first kilobyte: an MMDB file
    /// starts with its search tree, a BIN file with a header of numbers and an index.
    fn of(head: &[u8]) -> Option<Self> {
        if head.starts_with(&ZIP_SIGNATURE) {
            Some(Self::Zip)
        } else if head.starts_with(&GZIP_SIGNATURE) {
            Some(Self::Gzip)
        } else if is_tar(head) {
            Some(Self::Tar)
        } else if head.contains(&0) {
            Some(Self::Database)
        } else {
            None
        }
    }
}

impl Validators {
    fn from_headers(headers: &HeaderMap) -> Self {
        let validator = |name| {
            headers
                .get(name)
                .and_then(|value| validator(value.as_bytes()))
        };

        Self {
            etag: validator(ETAG),
            last_modified: validator(LAST_MODIFIED),
        }
    }

    fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }

    /// The validators that `version_dir` holds for the URL with this fingerprint. None if it
    /// has no file of them, one of another URL, or one that was not written by `write`: the
    /// file is then downloaded.
    async fn read(version_dir: &Path, url_fingerprint: &str) -> Self {
        Self::stored_text(&version_dir.join(VALIDATORS_FILE))
            .await
            .and_then(|text| Self::parse(&text, url_fingerprint))
            .unwrap_or_default()
    }

    /// Not more than `write` writes, and nothing that is not a file
    async fn stored_text(path: &Path) -> Option<String> {
        let max_len = (URL_KEY.len() + 2 + URL_FINGERPRINT_CHARS + 1) as u64
            + 2 * (LAST_MODIFIED_KEY.len() + 2 + MAX_VALIDATOR_BYTES + 1) as u64;

        match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) if metadata.is_file() && metadata.len() <= max_len => {
                tokio::fs::read_to_string(path).await.ok()
            }
            _ => None,
        }
    }

    /// A reader never sees half of the file: it is written next to its place and moved there.
    /// Most often it is there already, when a server sends the file at every check.
    async fn write(&self, version_dir: &Path, url_fingerprint: &str) -> io::Result<()> {
        let path = version_dir.join(VALIDATORS_FILE);
        let text = self.to_text(url_fingerprint);

        if Self::stored_text(&path).await.as_deref() == Some(text.as_str()) {
            return Ok(());
        }

        let temporary_path = version_dir.join(VALIDATORS_TEMPORARY_FILE);
        tokio::fs::write(&temporary_path, text).await?;

        let moved = tokio::fs::rename(&temporary_path, &path).await;

        if moved.is_err() {
            let _ = tokio::fs::remove_file(&temporary_path).await;
        }

        moved
    }

    /// The fingerprint of the URL, then one line for each validator:
    /// `url: 0123456789abcdef`, `etag: "abc"`, `last-modified: Mon, 01 Jan 2024 00:00:00 GMT`
    fn to_text(&self, url_fingerprint: &str) -> String {
        let mut text = format!("{URL_KEY}: {url_fingerprint}\n");

        for (key, value) in [
            (ETAG_KEY, &self.etag),
            (LAST_MODIFIED_KEY, &self.last_modified),
        ] {
            if let Some(value) = value {
                text.push_str(&format!("{key}: {value}\n"));
            }
        }

        text
    }

    /// `None` for anything that `to_text` does not write for the URL with this fingerprint
    fn parse(text: &str, url_fingerprint: &str) -> Option<Self> {
        let mut lines = text.strip_suffix('\n')?.split('\n');

        if lines.next()?.split_once(": ")? != (URL_KEY, url_fingerprint) {
            return None;
        }

        let mut validators = Self::default();

        for line in lines {
            let (key, value) = line.split_once(": ")?;
            let validator_of_key = match key {
                ETAG_KEY => &mut validators.etag,
                LAST_MODIFIED_KEY => &mut validators.last_modified,
                _ => return None,
            };

            if validator_of_key.is_some() {
                return None;
            }

            *validator_of_key = Some(validator(value.as_bytes())?);
        }

        Some(validators)
    }
}

const URL_FINGERPRINT_CHARS: usize = 16;

/// Tells the URL that validators were stored for from another one, as 16 hex digits.
///
/// It is the same in every build of Atlas, which the hasher of the standard library does not
/// promise. FNV-1a of 64 bits is enough to tell URLs apart, and it is no secret: the URL may
/// hold a token, and whoever reads the file can test a guess of the whole URL against it.
fn url_fingerprint(url: &reqwest::Url) -> String {
    format!("{:016x}", fnv1a_64(url.as_str().as_bytes()))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    bytes.iter().fold(OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
    })
}

/// A header value that is kept and sent back. A server says what it likes, so only a value of
/// printable ASCII characters and of a bounded length is one. Validators are never printed.
fn validator(value: &[u8]) -> Option<String> {
    let is_valid = (1..=MAX_VALIDATOR_BYTES).contains(&value.len())
        && value.iter().all(|byte| matches!(byte, b' '..=b'~'))
        && value.trim_ascii() == value;

    is_valid.then(|| String::from_utf8_lossy(value).into_owned())
}

/// Everything in the URL that may be a token: the URL, its user and password, its path and query
/// and each part of them, as they are written, percent-decoded and percent-encoded again. And
/// every run of letters and digits in them, for a server that echoes less than a whole part. They
/// are looked for in any letter case, so a server that echoes the request does not get any of it
/// into a log line. Ordinary words of the URL are lost with it.
fn url_secrets(written: &str, url: &reqwest::Url) -> Vec<String> {
    let query = url.query().unwrap_or_default();
    let path_and_query = url.query().map(|query| format!("{}?{query}", url.path()));
    let password = url.password().unwrap_or_default();

    let mut parts = vec![
        written,
        url.as_str(),
        url.path(),
        query,
        url.username(),
        password,
        url.fragment().unwrap_or_default(),
    ];
    parts.extend(path_and_query.as_deref());
    parts.extend(url.path().split('/'));
    // The value of `token=...`, and a part without a name as it is
    parts.extend(
        query
            .split('&')
            .map(|pair| pair.split_once('=').map_or(pair, |(_, value)| value)),
    );

    let mut secrets: Vec<String> = Vec::new();
    let mut add = |secret: String| {
        if secret.chars().count() >= MIN_SECRET_CHARS && !secrets.contains(&secret) {
            secrets.push(secret);
        }
    };

    for part in parts {
        let decoded = percent_decode(part);
        // In a query a `+` stands for a space
        let decoded_form = percent_decode(&part.replace('+', " "));

        add(percent_encode(&decoded));
        add(percent_encode(&decoded_form));
        add(part.to_string());
        add(decoded);
        add(decoded_form);
    }

    for part in [url.username(), password, url.path(), query] {
        for text in [part.to_string(), percent_decode(part)] {
            text.split(|character: char| !character.is_ascii_alphanumeric())
                .for_each(|run| add(run.to_string()));
        }
    }

    secrets
}

/// `%2F` as `/`. What is no UTF-8 afterwards is replaced, and then matches nothing.
fn percent_decode(text: &str) -> String {
    let hex_digit = |byte: Option<&u8>| char::from(*byte?).to_digit(16);
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;

    while let Some(&byte) = bytes.get(at) {
        match (
            byte,
            hex_digit(bytes.get(at + 1)),
            hex_digit(bytes.get(at + 2)),
        ) {
            (b'%', Some(high), Some(low)) => {
                decoded.push((high * 16 + low) as u8);
                at += 3;
            }
            _ => {
                decoded.push(byte);
                at += 1;
            }
        }
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// The format of a database file that came without a name, as the extension that `Engine::open`
/// knows it by. A file that is neither is an error that quotes how it starts, as
/// `no_database_message` does.
async fn db_format(path: &Path, secrets: Option<&[&str]>) -> Result<&'static str, BoxError> {
    const NO_FORMAT: &str = "The download is neither an MMDB file nor an IP2Location BIN file";

    let path = path.to_path_buf();
    let format = tokio::task::spawn_blocking(move || sniff_db_format(&path)).await??;

    format.map_err(|head| match secrets {
        Some(secrets) => format!(
            "{NO_FORMAT}, it starts with: {}",
            printable_message_ignoring_case(&head, secrets)
        )
        .into(),
        None => NO_FORMAT.into(),
    })
}

/// `Err` with the first bytes of the file if it does not look like a database file.
///
/// An MMDB file is known by the marker of its metadata, within the last 128 KiB of the file. A
/// BIN file has no marker at all, so it is a file that is no MMDB file and whose header could be
/// one. The engine checks the file itself afterwards.
fn sniff_db_format(path: &Path) -> io::Result<Result<&'static str, Vec<u8>>> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();

    let mut tail = Vec::new();
    file.seek(SeekFrom::Start(len.saturating_sub(MMDB_METADATA_MAX_BYTES)))?;
    file.by_ref()
        .take(MMDB_METADATA_MAX_BYTES)
        .read_to_end(&mut tail)?;

    if tail
        .windows(MMDB_METADATA_MARKER.len())
        .any(|window| window == MMDB_METADATA_MARKER)
    {
        return Ok(Ok(MMDB_EXT));
    }

    let mut head = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.take(MESSAGE_WINDOW_BYTES as u64)
        .read_to_end(&mut head)?;

    Ok(if is_bin_header(&head) {
        Ok(BIN_EXT)
    } else {
        Err(head)
    })
}

/// Whether a file may be a BIN file, by what its header has to hold: a month at byte 3 and a
/// day at byte 4, the build date, and a product code at byte 29, which is 1 or 2, or 0 in a
/// file from before 2021. Such an old file is passed on for the message of the engine.
fn is_bin_header(head: &[u8]) -> bool {
    head.len() >= BIN_HEADER_BYTES
        && (1..=12).contains(&head[3])
        && (1..=31).contains(&head[4])
        && head[29] <= 2
}

fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    let (a, b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);

    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }

    let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));

    loop {
        let (chunk_a, chunk_b) = (a.fill_buf()?, b.fill_buf()?);
        let len = chunk_a.len().min(chunk_b.len());

        if len == 0 {
            return Ok(chunk_a.is_empty() && chunk_b.is_empty());
        }
        if chunk_a[..len] != chunk_b[..len] {
            return Ok(false);
        }

        a.consume(len);
        b.consume(len);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_VALIDATOR_BYTES, MIN_SECRET_CHARS, Payload, REDIRECT_LEAVES_SERVER,
        REDIRECT_TO_INTERNAL_ADDRESS, Validators, fnv1a_64, is_bin_header, is_same_server,
        no_database_message, percent_decode, refused_redirect, url_fingerprint, url_secrets,
        validator,
    };
    use crate::config::URL_ALLOW_HTTP_VAR;
    use reqwest::Url;

    /// The fingerprint of some URL, and that of another one
    const FINGERPRINT: &str = "9c77a1974d6bf65e";
    const OTHER_FINGERPRINT: &str = "95e128d953ec6c79";

    fn validators(etag: Option<&str>, last_modified: Option<&str>) -> Validators {
        Validators {
            etag: etag.map(str::to_string),
            last_modified: last_modified.map(str::to_string),
        }
    }

    #[test]
    fn test_payload_of() {
        let mut tar = vec![b'x'; 512];
        tar[257..262].copy_from_slice(b"ustar");

        for (head, payload) in [
            (&b"PK\x03\x04\x14\x00"[..], Some(Payload::Zip)),
            (b"\x1f\x8b\x08\x00", Some(Payload::Gzip)),
            (&tar, Some(Payload::Tar)),
            // The first node of a search tree, and the header of a BIN file
            (b"\x00\x00\x01\x00\x00\x02", Some(Payload::Database)),
            (
                b"\x0b\x08\x18\x03\x0f\x07\x00\x00\x00",
                Some(Payload::Database),
            ),
            (b"", None),
            (b"NO PERMISSION", None),
            (b"<!DOCTYPE html>\n<html>", None),
            (b"{\"error\":\"not found\"}", None),
            (b"caf\xc3\xa9 \xff\xfe", None),
            // Not the signature of an archive with a file in it
            (b"PK", None),
            (b"PK\x05\x06", None),
            (b"\x1f", None),
            (&tar[..261], None),
        ] {
            assert_eq!(Payload::of(head), payload, "{head:?}");
        }
    }

    #[test]
    fn test_is_bin_header() {
        let mut header = [0; 64];
        header[..5].copy_from_slice(&[11, 8, 24, 3, 15]);
        header[29] = 1;

        assert!(is_bin_header(&header));
        assert!(!is_bin_header(&header[..63]));

        for (offset, value, is_header) in [
            (3, 0, false),
            (3, 12, true),
            (3, 13, false),
            (4, 0, false),
            (4, 31, true),
            (4, 32, false),
            (29, 0, true),
            (29, 2, true),
            (29, 3, false),
        ] {
            let mut header = header;
            header[offset] = value;

            assert_eq!(is_bin_header(&header), is_header, "{offset} {value}");
        }
    }

    #[test]
    fn test_url_fingerprint() {
        // The test vectors of FNV-1a: a file that another build wrote must stay readable
        for (text, hash) in [
            ("", 0xcbf2_9ce4_8422_2325_u64),
            ("a", 0xaf63_dc4c_8601_ec8c),
            ("foobar", 0x8594_4171_f739_67e8),
        ] {
            assert_eq!(fnv1a_64(text.as_bytes()), hash, "{text}");
        }

        let fingerprint = |url: &str| url_fingerprint(&Url::parse(url).unwrap());

        assert_eq!(
            fingerprint("https://download.example.com/db.mmdb"),
            FINGERPRINT
        );
        assert_eq!(
            fingerprint("https://download.example.com/db.mmdb?token=abc"),
            OTHER_FINGERPRINT
        );
        // As it is requested, not as it is written
        assert_eq!(
            fingerprint("HTTPS://Download.Example.com:443/db.mmdb"),
            FINGERPRINT
        );
        assert_eq!(
            fingerprint("https://download.example.com/a/9999"),
            "d314d75289227e22",
            "leading zeros are written"
        );
    }

    #[test]
    fn test_validators_as_text() {
        for (validators, text) in [
            (validators(Some("\"abc\""), None), "etag: \"abc\"\n"),
            (validators(Some("W/\"a: b\""), None), "etag: W/\"a: b\"\n"),
            (
                validators(None, Some("Mon, 08 Jan 2024 15:36:04 GMT")),
                "last-modified: Mon, 08 Jan 2024 15:36:04 GMT\n",
            ),
            (
                validators(Some("\"abc\""), Some("Mon, 08 Jan 2024 15:36:04 GMT")),
                "etag: \"abc\"\nlast-modified: Mon, 08 Jan 2024 15:36:04 GMT\n",
            ),
        ] {
            let text = format!("url: {FINGERPRINT}\n{text}");

            assert_eq!(validators.to_text(FINGERPRINT), text);
            assert_eq!(Validators::parse(&text, FINGERPRINT), Some(validators));
            // Of another URL, they say nothing about the file behind this one
            assert_eq!(Validators::parse(&text, OTHER_FINGERPRINT), None);
        }

        // The order is not what makes a file one that was written here
        assert_eq!(
            Validators::parse(
                &format!("url: {FINGERPRINT}\nlast-modified: x\netag: y\n"),
                FINGERPRINT
            ),
            Some(validators(Some("y"), Some("x")))
        );
    }

    #[test]
    fn test_validators_of_a_file_that_was_not_written_here() {
        let long = format!("etag: {}\n", "a".repeat(MAX_VALIDATOR_BYTES + 1));

        for validators in [
            "",
            "\n",
            "etag: \"abc\"",
            "etag: \"abc\"\n\n",
            "\netag: \"abc\"\n",
            "etag: \"abc\"\r\n",
            "etag:\"abc\"\n",
            "etag: \n",
            "etag:  \"abc\"\n",
            "etag: \"abc\" \n",
            "ETag: \"abc\"\n",
            "etag: \"abc\"\netag: \"abc\"\n",
            "etag: \"abc\"\nif-none-match: *\n",
            "etag: \"a\tb\"\n",
            "etag: \"a\u{0}b\"\n",
            "etag: \"a\u{1b}[2Jb\"\n",
            "etag: \"caf\u{e9}\"\n",
            "cookie: a=b\n",
            "garbage",
            long.as_str(),
        ] {
            // What is fine with a fingerprint is of no use without one
            assert_eq!(Validators::parse(validators, FINGERPRINT), None);

            if !["", "etag: \"abc\"\n\n"].contains(&validators) {
                let text = format!("url: {FINGERPRINT}\n{validators}");

                assert_eq!(Validators::parse(&text, FINGERPRINT), None, "{text:?}");
            }
        }

        assert_eq!(
            Validators::parse(&format!("url: {FINGERPRINT}\netag: \"abc\"\n"), FINGERPRINT),
            Some(validators(Some("\"abc\""), None))
        );

        // The fingerprint is the first line, as it is written, and there is one
        for text in [
            "etag: \"abc\"\n".to_string(),
            format!("etag: \"abc\"\nurl: {FINGERPRINT}\n"),
            format!("url: {FINGERPRINT}\nurl: {FINGERPRINT}\netag: \"abc\"\n"),
            format!("url: {OTHER_FINGERPRINT}\netag: \"abc\"\n"),
            format!("url: {}\netag: \"abc\"\n", &FINGERPRINT[1..]),
            format!("url: {}\netag: \"abc\"\n", FINGERPRINT.to_uppercase()),
            format!("url: {FINGERPRINT} \netag: \"abc\"\n"),
            format!("url:{FINGERPRINT}\netag: \"abc\"\n"),
            format!("URL: {FINGERPRINT}\netag: \"abc\"\n"),
            "url: \netag: \"abc\"\n".to_string(),
        ] {
            assert_eq!(Validators::parse(&text, FINGERPRINT), None, "{text:?}");
        }
    }

    #[tokio::test]
    async fn test_validators_are_stored_for_one_url() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("http-validators");
        let stored = validators(Some("\"abc\""), None);

        assert_eq!(
            Validators::read(dir.path(), FINGERPRINT).await,
            Validators::default()
        );

        stored.write(dir.path(), FINGERPRINT).await.unwrap();

        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("url: {FINGERPRINT}\netag: \"abc\"\n")
        );
        assert_eq!(Validators::read(dir.path(), FINGERPRINT).await, stored);
        assert_eq!(
            Validators::read(dir.path(), OTHER_FINGERPRINT).await,
            Validators::default()
        );

        // What is stored already is not written again
        let mut permissions = std::fs::metadata(dir.path()).unwrap().permissions();
        let writable = permissions.clone();
        permissions.set_readonly(true);
        std::fs::set_permissions(dir.path(), permissions).unwrap();

        let unchanged = stored.write(dir.path(), FINGERPRINT).await;
        let changed = stored.write(dir.path(), OTHER_FINGERPRINT).await;

        std::fs::set_permissions(dir.path(), writable).unwrap();

        unchanged.unwrap();
        // Root writes where it likes
        if changed.is_err() {
            assert_eq!(Validators::read(dir.path(), FINGERPRINT).await, stored);
        }

        // Another file takes its place in one step, and nothing is left next to it
        let other = validators(None, Some("Mon, 08 Jan 2024 15:36:04 GMT"));
        other.write(dir.path(), OTHER_FINGERPRINT).await.unwrap();

        assert_eq!(Validators::read(dir.path(), OTHER_FINGERPRINT).await, other);
        assert_eq!(
            std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>(),
            vec!["http-validators"]
        );

        // A file that is too large to be one of them is not read, and it is replaced
        std::fs::write(&file, "x".repeat(4096)).unwrap();
        other.write(dir.path(), OTHER_FINGERPRINT).await.unwrap();

        assert_eq!(Validators::read(dir.path(), OTHER_FINGERPRINT).await, other);
    }

    #[test]
    fn test_validator() {
        let longest = "a".repeat(MAX_VALIDATOR_BYTES);

        for value in [
            "\"abc\"",
            "W/\"abc\"",
            "a",
            "Mon, 08 Jan 2024 15:36:04 GMT",
            "~!",
            longest.as_str(),
        ] {
            assert_eq!(validator(value.as_bytes()).as_deref(), Some(value));
        }

        let too_long = "a".repeat(MAX_VALIDATOR_BYTES + 1);

        for value in [
            &b""[..],
            b" ",
            b" a",
            b"a ",
            b"a\tb",
            b"a\nb",
            b"a\rb",
            b"a\x00b",
            b"a\x1bb",
            b"a\x7fb",
            b"a\x80b",
            b"caf\xc3\xa9",
            too_long.as_bytes(),
        ] {
            assert_eq!(validator(value), None, "{value:?}");
        }
    }

    #[test]
    fn test_percent_decode() {
        for (text, decoded) in [
            ("", ""),
            ("abc", "abc"),
            ("a%2Fb%2fc", "a/b/c"),
            ("%41%42", "AB"),
            ("caf%C3%A9", "caf\u{e9}"),
            ("100%", "100%"),
            ("%4", "%4"),
            ("%zz%+1", "%zz%+1"),
            ("%ff", "\u{fffd}"),
        ] {
            assert_eq!(percent_decode(text), decoded);
        }
    }

    #[test]
    fn test_url_secrets() {
        let written = "https://us3r:p4ss%2Fword@download.example.com:8443/k3y%20one/v1/db.mmdb.gz\
                       ?token=k3y+two&abc&flag=1&k3y-three#fr4gment";
        let url = reqwest::Url::parse(written).unwrap();

        let secrets = url_secrets(written, &url);

        for secret in [
            written,
            "/k3y%20one/v1/db.mmdb.gz",
            "/k3y%20one/v1/db.mmdb.gz?token=k3y+two&abc&flag=1&k3y-three",
            "token=k3y+two&abc&flag=1&k3y-three",
            "us3r",
            "p4ss%2Fword",
            "p4ss/word",
            "k3y%20one",
            "k3y one",
            "db.mmdb.gz",
            "k3y+two",
            "k3y two",
            "k3y-three",
            "fr4gment",
        ] {
            assert!(secrets.iter().any(|found| found == secret), "{secret}");
        }

        // What a server makes of them: encoded again, and less than a whole part
        for secret in [
            "p4ss%2Fword",
            "k3y%20two",
            "%2Fk3y%20one%2Fv1%2Fdb.mmdb.gz",
            "us3r",
            "p4ss",
            "word",
            "mmdb",
            "token",
            "flag",
            "three",
        ] {
            assert!(secrets.iter().any(|found| found == secret), "{secret}");
        }

        // Not the host, which is printed, and nothing that is too short to be a token
        for public in [
            "download.example.com",
            "download",
            "example",
            "https",
            "8443",
        ] {
            assert!(!secrets.iter().any(|found| found == public), "{public}");
        }
        for secret in &secrets {
            assert!(secret.chars().count() >= MIN_SECRET_CHARS, "{secret}");
        }

        let plain = "https://download.example.com/db.mmdb";
        let secrets = url_secrets(plain, &Url::parse(plain).unwrap());

        assert_eq!(
            secrets,
            vec![
                "https%3A%2F%2Fdownload.example.com%2Fdb.mmdb",
                plain,
                "%2Fdb.mmdb",
                "/db.mmdb",
                "db.mmdb",
                "mmdb"
            ]
        );
    }

    #[test]
    fn test_no_database_message() {
        let body = b"Unknown key S3CRETT0KEN123, see /DL/s3crett0ken123.MMDB.gz and %2fdl%2f";
        let url = "https://download.example.com/dl/S3CRETT0KEN123.mmdb.gz";
        let secrets = url_secrets(url, &Url::parse(url).unwrap());
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();

        assert_eq!(
            no_database_message(body, Some(&secrets)),
            "The download server sent no database, it answered: Unknown key <redacted>, see \
             <redacted> and %2fdl%2f"
        );
        // Nothing of what another server answered
        assert_eq!(
            no_database_message(body, None),
            "The server that the download was redirected to sent no database"
        );
    }

    #[test]
    fn test_is_same_server() {
        let configured = Url::parse("https://download.example.com/db.mmdb?token=abc").unwrap();

        for (url, is_same) in [
            ("https://download.example.com/other", true),
            ("https://DOWNLOAD.example.com:443/", true),
            ("https://user@download.example.com/", true),
            ("https://download.example.com:8443/db.mmdb?token=abc", false),
            ("http://download.example.com/db.mmdb?token=abc", false),
            ("http://download.example.com:443/", true),
            ("https://cdn.example.com/db.mmdb?token=abc", false),
            ("https://download.example.com.evil.example/", false),
            ("https://example.com/", false),
            ("https://169.254.169.254/", false),
        ] {
            let url = Url::parse(url).unwrap();

            assert_eq!(is_same_server(&configured, &url), is_same, "{url}");
            assert_eq!(is_same_server(&url, &configured), is_same, "{url}");
        }
    }

    #[test]
    fn test_refused_redirect() {
        let refused = |configured: &str, allow_http: bool, target: &str| {
            refused_redirect(
                &Url::parse(configured).unwrap(),
                allow_http,
                &Url::parse(target).unwrap(),
            )
        };
        let https = "https://download.example.com/db.mmdb";

        // An https download goes where the server sends it, to another host too
        for target in [
            "https://download.example.com/other",
            "https://download.example.com:8443/other",
            "https://storage.example.net/bucket/db.mmdb?signature=abc",
            "https://8.8.8.8/db.mmdb",
            "https://[2606:4700::1111]/db.mmdb",
            // A name, whatever it resolves to
            "https://localhost/db.mmdb",
            "https://10.0.0.1.example.com/db.mmdb",
        ] {
            assert_eq!(refused(https, false, target), None, "{target}");
        }

        // But not to an address that only Atlas can reach
        for target in [
            "https://127.0.0.1/",
            "https://127.0.0.1:8443/latest/meta-data/",
            "https://10.0.0.1/",
            "https://172.16.0.1/",
            "https://192.168.1.1/",
            "https://169.254.169.254/latest/meta-data/",
            "https://0.0.0.0/",
            "https://100.64.0.1/",
            "https://[::1]/",
            "https://[::]/",
            "https://[fe80::1]/",
            "https://[fd00::1]/",
            "https://[::ffff:10.0.0.1]/",
            // Other ways to write 127.0.0.1
            "https://2130706433/",
            "https://0x7f.0.0.1/",
            "https://127.1/",
        ] {
            assert_eq!(
                refused(https, false, target),
                Some(REDIRECT_TO_INTERNAL_ADDRESS),
                "{target}"
            );
        }

        // Unless the download is configured to come from there
        for (configured, target) in [
            ("https://10.0.0.1/db.mmdb", "https://10.0.0.1/other"),
            ("https://10.0.0.1/db.mmdb", "https://10.0.0.1:8443/other"),
            ("https://[fd00::1]/db.mmdb", "https://[fd00::1]/other"),
        ] {
            assert_eq!(refused(configured, false, target), None, "{target}");
        }
        assert_eq!(
            refused("https://10.0.0.1/db.mmdb", false, "https://10.0.0.2/"),
            Some(REDIRECT_TO_INTERNAL_ADDRESS)
        );

        // Where plain http is allowed, the download stays on its host and port
        for (configured, allow_http) in [
            (https, true),
            ("http://download.example.com/db.mmdb", true),
            // A loopback URL may be http without the variable
            ("http://127.0.0.1:8080/db.mmdb", false),
            ("http://localhost:8080/db.mmdb", false),
        ] {
            let same_server = Url::parse(configured).unwrap().join("/other?a=b").unwrap();

            assert_eq!(
                refused(configured, allow_http, same_server.as_str()),
                None,
                "{configured}"
            );

            for target in [
                "https://storage.example.net/db.mmdb",
                "http://storage.example.net/db.mmdb",
                "https://download.example.com:8443/db.mmdb",
                "http://download.example.com:8080/db.mmdb",
                "http://127.0.0.1:9090/db.mmdb",
                "http://localhost:9090/db.mmdb",
                "http://169.254.169.254/latest/meta-data/",
                "https://8.8.8.8/",
            ] {
                assert_eq!(
                    refused(configured, allow_http, target),
                    Some(REDIRECT_LEAVES_SERVER),
                    "{configured} {target}"
                );
            }
        }

        // The reasons are printed: they name the variable and no URL
        assert!(REDIRECT_LEAVES_SERVER.contains(URL_ALLOW_HTTP_VAR));
    }
}
