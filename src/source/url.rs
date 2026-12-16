use super::{
    DOWNLOAD_TIMEOUT, Fetched, MAX_DATABASE_BYTES, build_date,
    validators::{Validators, fingerprint},
};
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
use std::io::{self, Read, Seek, SeekFrom};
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
    /// See `server`
    server: Option<String>,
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
            server: server_of(&config.url),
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

    /// The host and the port of the download URL, as `host:port`, with the port of the scheme
    /// where the URL leaves it out. Nothing else of the URL is in it: the rest may be a token.
    /// A server that a download is redirected to does not change it. `None` for a URL that
    /// `Config` does not accept.
    pub fn server(&self) -> Option<&str> {
        self.server.as_deref()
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
            let installed_file = self.db_file(&installed_dir);

            validators
                .note_installed_version(&installed_dir, installed_file, db_file, &url_fingerprint)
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

        let request = reqwest::Client::builder()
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

        let response = installed
            .ask_with(request)
            .send()
            .await
            .map_err(request_error)?;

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

/// The host and the port of `url`, as `host:port`, an IPv6 address in brackets
fn server_of(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;

    match url.scheme() {
        "http" | "https" => Some(format!(
            "{}:{}",
            url.host_str()?,
            url.port_or_known_default()?
        )),
        _ => None,
    }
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

/// Tells the URL that validators were stored for from another one. The URL may hold a token, and
/// whoever reads the file can test a guess of the whole URL against it.
fn url_fingerprint(url: &reqwest::Url) -> String {
    fingerprint(url.as_str())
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

#[cfg(test)]
mod tests {
    use super::{
        MIN_SECRET_CHARS, Payload, REDIRECT_LEAVES_SERVER, REDIRECT_TO_INTERNAL_ADDRESS,
        is_bin_header, is_same_server, no_database_message, percent_decode, refused_redirect,
        server_of, url_fingerprint, url_secrets,
    };
    use crate::config::URL_ALLOW_HTTP_VAR;
    use crate::source::validators::fnv1a_64;
    use reqwest::Url;

    /// The fingerprint of some URL, and that of another one
    const FINGERPRINT: &str = "9c77a1974d6bf65e";
    const OTHER_FINGERPRINT: &str = "95e128d953ec6c79";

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
    fn test_server_of() {
        for (url, server) in [
            (
                "https://download.example.com/db.mmdb",
                Some("download.example.com:443"),
            ),
            (
                "https://download.example.com:443/db.mmdb",
                Some("download.example.com:443"),
            ),
            (
                "https://download.example.com:8443/db.mmdb",
                Some("download.example.com:8443"),
            ),
            ("http://localhost/db.mmdb", Some("localhost:80")),
            ("http://127.0.0.1:8080/db.mmdb", Some("127.0.0.1:8080")),
            ("https://[::1]/db.mmdb", Some("[::1]:443")),
            (
                "https://DOWNLOAD.Example.com/db.mmdb",
                Some("download.example.com:443"),
            ),
            // Neither the user, the password, the path nor the query, which may be tokens
            (
                "https://user:s3cret@download.example.com/dl/p4thT0ken/db?key=qu3ry#frag",
                Some("download.example.com:443"),
            ),
            ("ftp://download.example.com/db.mmdb", None),
            ("download.example.com/db.mmdb", None),
            ("", None),
        ] {
            assert_eq!(server_of(url).as_deref(), server, "{url}");
        }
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
