use super::{Fetched, ServerNotReached, last_check};
use crate::{
    BoxError,
    config::{Ip2LocationConfig, normalize_package_code, percent_encode, validate_package_code},
    database::Database,
    download_utils::{
        BIN_EXT, CONNECT_TIMEOUT, READ_TIMEOUT, ZIP_SIGNATURE, extract_db_from_zip,
        validate_download_url,
    },
    engine::{Engine, MMDB_EXT},
};
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::{fs::File, io::AsyncWriteExt};

/// The largest archive that is downloaded and the largest database that is extracted from it.
///
/// The commercial BIN packages with every column are a few GB, so this leaves room for them to
/// grow. It only keeps a broken or hostile server from filling the volume: a deflate stream can
/// expand to a thousand times its size.
pub const MAX_DATABASE_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The LITE geolocation and ASN packages are refreshed on the 1st and the 15th of a month, and
/// downloads are limited per account. Each check downloads the whole archive, so a database that
/// cannot have a successor yet is not checked.
const LITE_MIN_AGE_SECS: u64 = 13 * 24 * 60 * 60;

/// An update downloads the whole archive, whether it holds a new database or not and whether it
/// can be installed or not. Once a day keeps a failure that repeats from using up the downloads
/// of the account.
const MIN_FETCH_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// For the whole download. The connect and the read timeout bound single steps, so a server that
/// sends a byte a minute would hold the update task for good. A package of a few GB takes this
/// long at about 10 Mbit/s.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// How far ahead of the clock a build time may be. A database from the future would sort above
/// every real version and be too new to update for as long.
const MAX_BUILD_AHEAD_SECS: u64 = 24 * 60 * 60;

const ARCHIVE_FILE: &str = "download.zip";

/// Holds the database until its build date, and with it its version directory, is known
const UNVERSIONED_DIR: &str = "extracted";

/// How much of a response that is not an archive is read, and how much of that is reported
const MESSAGE_WINDOW_BYTES: usize = 1024;
const MESSAGE_MAX_CHARS: usize = 200;

/// IP2Location's packages: a ZIP archive behind a download token that is part of the URL.
///
/// Neither the response nor the archive names a version, so the version is the build date of the
/// database (`DB11LITEMMDB_20240501`), which is only known once it is downloaded.
#[derive(Debug)]
pub struct Ip2LocationSource {
    config: Ip2LocationConfig,
    max_database_bytes: u64,
    download_timeout: Duration,
}

impl Ip2LocationSource {
    pub fn new(mut config: Ip2LocationConfig) -> Self {
        // Not every configuration comes from `Config`, which does this too
        config.code = normalize_package_code(&config.code);

        Self {
            config,
            max_database_bytes: MAX_DATABASE_BYTES,
            download_timeout: DOWNLOAD_TIMEOUT,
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
        &self.config.code
    }

    /// The archive names its files as it likes, so the database is stored under a name that the
    /// package code gives: `{CODE}.mmdb` for an MMDB package and `{CODE}.bin` for any other.
    /// `fetch` refuses the other ones until there is an engine for them.
    pub fn db_file(&self, version_dir: &Path) -> PathBuf {
        let ext = if self.config.code.ends_with("MMDB") {
            MMDB_EXT
        } else {
            BIN_EXT
        };

        version_dir.join(format!("{}.{ext}", self.config.code))
    }

    /// 13 days for the LITE geolocation and ASN packages (`DB...LITE...`). IP2Proxy LITE is
    /// refreshed daily and the commercial packages have their own schedules, so they have none.
    pub fn min_age_secs(&self) -> u64 {
        let code = &self.config.code;

        if code.starts_with("DB") && code.contains("LITE") {
            LITE_MIN_AGE_SECS
        } else {
            0
        }
    }

    pub fn min_fetch_interval_secs(&self) -> u64 {
        MIN_FETCH_INTERVAL_SECS
    }

    /// How long ago the server was last asked for this package, as `version_dir` holds it. None
    /// if it holds no time that can be used, also one that is ahead of the clock: the clock was
    /// set back since, and such a time would hold updates back for as long as it is ahead.
    pub async fn last_fetch_age(&self, version_dir: &Path) -> Option<Duration> {
        let checked_at = last_check::read(version_dir).await?;

        current_time_unix()
            .checked_sub(checked_at)
            .map(Duration::from_secs)
    }

    /// The whole archive is downloaded before an installed version is noticed
    pub async fn fetch(
        &self,
        staging_path: &Path,
        versions_path: Option<&Path>,
    ) -> Result<Option<Fetched>, BoxError> {
        // The code becomes a file name below, and a source can be built without `Config`
        validate_package_code(&self.config.code)?;

        let token = self
            .config
            .token
            .as_deref()
            .filter(|token| !token.is_empty())
            .ok_or("IP2LOCATION_TOKEN env var not set")?;

        // The version that a restart loads, if this is an update of it
        let installed_dir = match versions_path {
            Some(versions_path) => Database::latest_version(self.name(), versions_path)
                .await
                .ok()
                .flatten(),
            None => None,
        };

        let archive_path = staging_path.join(ARCHIVE_FILE);
        let checked_at = self
            .download(token, &archive_path, installed_dir.as_deref())
            .await?;

        let unversioned_dir = staging_path.join(UNVERSIONED_DIR);
        tokio::fs::create_dir(&unversioned_dir).await?;
        let db_file = self.db_file(&unversioned_dir);

        extract_db_from_zip(&archive_path, &db_file, self.max_database_bytes).await?;
        tokio::fs::remove_file(&archive_path).await?;

        // The lifecycle loads the file again to verify it. This engine is dropped before that,
        // so two copies of the new database are never in memory.
        let build_epoch = tokio::task::spawn_blocking(move || {
            Engine::open(&db_file).map(|engine| engine.build_epoch())
        })
        .await??;

        if build_epoch > current_time_unix().saturating_add(MAX_BUILD_AHEAD_SECS) {
            return Err(format!(
                "Refusing a database that claims to be built in the future, at {build_epoch}"
            )
            .into());
        }

        let build_date = utc_date(build_epoch)
            .ok_or_else(|| format!("Unusable database build time {build_epoch}"))?;
        let version_dir = format!("{}_{build_date}", self.name());

        if let Some(versions_path) = versions_path
            && tokio::fs::try_exists(versions_path.join(&version_dir)).await?
        {
            println!("Database {version_dir} is already installed");
            tokio::fs::remove_dir_all(&unversioned_dir).await?;

            return Ok(None);
        }

        // The new version is the one that a restart loads from now on
        last_check::store(&unversioned_dir, checked_at).await;

        let staged_db_path = staging_path.join(&version_dir);
        tokio::fs::rename(&unversioned_dir, &staged_db_path).await?;

        Ok(Some(Fetched {
            db_file: self.db_file(&staged_db_path),
            version_dir,
        }))
    }

    /// Saves the archive in `archive_path` and returns the time at which the server was asked
    /// for it. That time is stored in `installed_dir` before the request is sent, so a download
    /// that fails or that ends the process is not repeated by a restart within
    /// `MIN_FETCH_INTERVAL_SECS`. An attempt that does not get as far as the request, for
    /// example without a token, stores nothing. If no connection to the download server can be
    /// made, what was stored before is put back and the error is a `ServerNotReached`.
    ///
    /// The URL holds the token. It is never printed, and no `reqwest` error is passed on.
    async fn download(
        &self,
        token: &str,
        archive_path: &Path,
        installed_dir: Option<&Path>,
    ) -> Result<u64, BoxError> {
        let url = validate_download_url(&self.config.download_url(token), false, None)?;

        // Once the download server has answered with a redirect, it has been asked: what goes
        // wrong at the storage host is neither its answer nor a failure to reach it
        let was_redirected = Arc::new(AtomicBool::new(false));
        let note_redirect = {
            let was_redirected = was_redirected.clone();

            reqwest::redirect::Policy::custom(move |attempt| {
                was_redirected.store(true, Ordering::Relaxed);
                reqwest::redirect::Policy::default().redirect(attempt)
            })
        };

        let client = reqwest::Client::builder()
            .redirect(note_redirect)
            // An https download must not be redirected to plain http
            .https_only(url.scheme() == "https")
            // The download is redirected to a storage host, which must not learn the token
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .timeout(self.download_timeout)
            .build()
            .map_err(request_error)?;

        let checked_at = current_time_unix();
        let checked_before = match installed_dir {
            Some(installed_dir) => last_check::read(installed_dir).await,
            None => None,
        };

        if let Some(installed_dir) = installed_dir {
            last_check::store(installed_dir, checked_at).await;
        }

        let response = match client.get(url).send().await {
            Ok(response) => response,
            // No request was sent, so the account is not charged for one and nothing is to be
            // waited for
            Err(error) if error.is_connect() && !was_redirected.load(Ordering::Relaxed) => {
                if let Some(installed_dir) = installed_dir {
                    last_check::put_back(installed_dir, checked_before).await;
                }

                return Err(ServerNotReached(request_error(error).to_string()).into());
            }
            Err(error) => return Err(request_error(error)),
        };

        // IP2Location answers the code of a package that it does not have with its 404 page.
        // The 404 of a storage host that it redirects to says nothing about the code.
        if response.status() == reqwest::StatusCode::NOT_FOUND
            && !was_redirected.load(Ordering::Relaxed)
        {
            return Err(format!(
                "Bad download response status code: {}. The download server does not know the \
                 package {}, check IP2LOCATION_DB_CODE",
                response.status(),
                self.name()
            )
            .into());
        }

        if !response.status().is_success() {
            return Err(format!("Bad download response status code: {}", response.status()).into());
        }

        let mut body = response.bytes_stream();
        let mut head = Vec::new();

        // Failures are answered with status 200 and a message in place of the archive
        while head.len() < MESSAGE_WINDOW_BYTES && !head.starts_with(&ZIP_SIGNATURE) {
            let Some(chunk) = body.next().await else {
                break;
            };

            head.extend_from_slice(&chunk.map_err(request_error)?);
        }

        if !head.starts_with(&ZIP_SIGNATURE) {
            return Err(format!(
                "The download server sent no archive, it answered: {}",
                printable_message(&head, token)
            )
            .into());
        }

        println!("Saving database in {}", archive_path.display());

        let mut archive = LimitedFile {
            file: File::create(archive_path).await?,
            written: 0,
            max_bytes: self.max_database_bytes,
        };

        archive.append(&head).await?;

        while let Some(chunk) = body.next().await {
            archive.append(&chunk.map_err(request_error)?).await?;
        }

        archive.file.flush().await?;

        Ok(checked_at)
    }
}

/// A `reqwest` error as text. The error itself is not passed on: `without_url` only takes the URL
/// off the outermost error, and an error nested in it may name the URL that a redirect led to.
fn request_error(error: reqwest::Error) -> BoxError {
    let cause = if error.is_timeout() {
        ": timed out"
    } else if error.is_connect() {
        ": could not connect"
    } else {
        ""
    };

    format!("{}{cause}", error.without_url()).into()
}

fn current_time_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

/// The archive as it is downloaded. No header is trusted to say how large it gets.
struct LimitedFile {
    file: File,
    written: u64,
    max_bytes: u64,
}

impl LimitedFile {
    async fn append(&mut self, bytes: &[u8]) -> Result<(), BoxError> {
        self.written += bytes.len() as u64;

        if self.written > self.max_bytes {
            return Err(format!(
                "Refusing to download an archive of more than {} bytes",
                self.max_bytes
            )
            .into());
        }

        self.file.write_all(bytes).await?;

        Ok(())
    }
}

/// The start of what a server sent in place of an archive, made fit for a log line: short,
/// without control characters, and without the token in case the server echoes the request
fn printable_message(body: &[u8], token: &str) -> String {
    let is_cut_off = body.len() >= MESSAGE_WINDOW_BYTES;
    let body = &body[..body.len().min(MESSAGE_WINDOW_BYTES)];
    let mut message = String::from_utf8_lossy(body).into_owned();

    for secret in [token, &percent_encode(token)] {
        if secret.is_empty() {
            continue;
        }

        message = message.replace(secret, "<redacted>");

        // The cut may be in the middle of the token
        let cut_off_secret = (1..secret.len())
            .rev()
            .filter(|&len| secret.is_char_boundary(len))
            .find(|&len| message.ends_with(&secret[..len]));

        if is_cut_off && let Some(len) = cut_off_secret {
            message.truncate(message.len() - len);
        }
    }

    let message: String = message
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

/// The UTC date of a Unix time as `YYYYMMDD`, `None` past the year 9999: version directories are
/// compared as text, so the date always has eight digits
fn utc_date(epoch_secs: u64) -> Option<String> {
    // Days to a date of the Gregorian calendar, after Howard Hinnant's `civil_from_days`.
    // The year starts in March here, so a leap day is the last day of a year.
    let days = epoch_secs / 86_400 + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;

    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = era * 400 + year_of_era + u64::from(month <= 2);

    (year <= 9999).then(|| format!("{year:04}{month:02}{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::{
        MESSAGE_MAX_CHARS, MESSAGE_WINDOW_BYTES, printable_message, request_error, utc_date,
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

    #[test]
    fn test_utc_date() {
        for (epoch_secs, date) in [
            (0, "19700101"),
            (86_399, "19700101"),
            (86_400, "19700102"),
            (951_782_400, "20000229"),
            (951_868_800, "20000301"),
            (1_704_067_199, "20231231"),
            (1_704_067_200, "20240101"),
            (1_709_164_800, "20240229"),
            (1_709_251_199, "20240229"),
            (1_709_251_200, "20240301"),
            (1_714_435_200, "20240430"),
            (1_740_787_199, "20250228"),
            (1_740_787_200, "20250301"),
            (4_107_456_000, "21000228"),
            (4_107_542_400, "21000301"),
            (253_402_300_799, "99991231"),
        ] {
            assert_eq!(utc_date(epoch_secs).as_deref(), Some(date), "{epoch_secs}");
        }

        for epoch_secs in [253_402_300_800, u64::MAX / 2, u64::MAX] {
            assert_eq!(utc_date(epoch_secs), None, "{epoch_secs}");
        }
    }

    #[test]
    fn test_printable_message() {
        for (body, message) in [
            (&b"NO PERMISSION"[..], "NO PERMISSION"),
            (b"  NO\r\n\tPERMISSION\n", "NO PERMISSION"),
            (b"", "nothing"),
            (b"\n \x00", "nothing"),
            (b"\x1b[31mred\x1b[0m \x07bell", "[31mred [0m bell"),
            (b"caf\xc3\xa9 \xff", "caf\u{e9} \u{fffd}"),
            (
                b"<p>/download?token=s3cret&amp;file=DB1</p>",
                "<p>/download?token=<redacted>&amp;file=DB1</p>",
            ),
        ] {
            assert_eq!(printable_message(body, "s3cret"), message);
        }

        // As it is in the URL
        assert_eq!(
            printable_message(b"bad token a%2Fb%20c, bad token a/b c", "a/b c"),
            "bad token <redacted>, bad token <redacted>"
        );
        // Nothing to hide, and nothing to put between every two characters
        assert_eq!(printable_message(b"NO PERMISSION", ""), "NO PERMISSION");

        let long = printable_message("\u{e9}".repeat(1000).as_bytes(), "s3cret");

        assert_eq!(long.chars().count(), MESSAGE_MAX_CHARS);
    }

    /// What is read of a long response may end in the middle of the token
    #[test]
    fn test_printable_message_hides_a_cut_off_token() {
        const TOKEN: &str = "s3cret/t0ken";
        const ENCODED: &str = "s3cret%2Ft0ken";

        for secret in [TOKEN, ENCODED] {
            for cut in 0..=secret.len() {
                // Mostly white space, so the end of the window is within what is reported
                let mut body = b"token=".to_vec();
                body.resize(MESSAGE_WINDOW_BYTES - cut, b' ');
                body.extend_from_slice(secret.as_bytes());
                body.extend_from_slice(b" and more");

                let message = printable_message(&body, TOKEN);

                assert!(message.starts_with("token="), "{message}");
                for len in 3..=secret.len() {
                    assert!(!message.contains(&secret[..len]), "{cut}: {message}");
                }
            }
        }

        // A short response is not cut, so nothing of it is taken for a part of the token
        assert_eq!(printable_message(b"NO PERMISSIONS", "S3"), "NO PERMISSIONS");
    }
}
