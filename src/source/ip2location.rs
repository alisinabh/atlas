use super::{
    DOWNLOAD_TIMEOUT, Fetched, MAX_DATABASE_BYTES, ServerNotReached, build_date, current_time_unix,
    last_check,
    validators::{Validators, fingerprint},
};
use crate::{
    BoxError,
    config::{Ip2LocationConfig, normalize_package_code, percent_encode, validate_package_code},
    database::Database,
    download_utils::{
        self, CONNECT_TIMEOUT, LimitedFile, MESSAGE_WINDOW_BYTES, READ_TIMEOUT, ZIP_SIGNATURE,
        extract_db_from_zip, request_error, validate_download_url,
    },
    engine::{BIN_EXT, MMDB_EXT},
};
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The LITE geolocation and ASN packages are refreshed on the 1st and the 15th of a month, and
/// downloads are limited per account. A check may download the whole archive, so a database that
/// cannot have a successor yet is not checked.
const LITE_MIN_AGE_SECS: u64 = 13 * 24 * 60 * 60;

/// An update may download the whole archive, whether it can be installed or not, and asks with a
/// request that may count as a download in any case. Once a day keeps a failure that repeats from
/// using up the downloads of the account.
const MIN_FETCH_INTERVAL_SECS: u64 = 24 * 60 * 60;

const ARCHIVE_FILE: &str = "download.zip";

/// Holds the database until its build date, and with it its version directory, is known
const UNVERSIONED_DIR: &str = "extracted";

/// IP2Location's packages: a ZIP archive behind a download token that is part of the URL.
///
/// Neither the response nor the archive names a version, so the version is the build date of the
/// database (`DB11LITEMMDB_20240501`), which is only known once it is downloaded. The storage
/// host that sends the archive identifies it with an `ETag` and a `Last-Modified` header, so an
/// update asks with a conditional request and an unchanged archive is not downloaded again.
#[derive(Debug)]
pub struct Ip2LocationSource {
    config: Ip2LocationConfig,
    max_database_bytes: u64,
    download_timeout: Duration,
}

/// An archive that is saved
struct Download {
    /// When the server was asked for it
    checked_at: u64,
    validators: Validators,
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
    /// package code gives: `{CODE}.mmdb` for an MMDB package and `{CODE}.bin` for a BIN package.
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

    /// Asks for the archive if it is not the one that the installed version was downloaded as. A
    /// server that cannot tell sends it, and an installed version is then noticed by the build
    /// date of the database.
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

        let url_fingerprint = self.url_fingerprint();

        // Without the installed versions a broken database is replaced, so the archive is
        // needed whether it has changed or not
        let installed = match &installed_dir {
            Some(installed_dir) => Validators::read(installed_dir, &url_fingerprint).await,
            None => Validators::default(),
        };

        let archive_path = staging_path.join(ARCHIVE_FILE);
        let Some(Download {
            checked_at,
            validators,
        }) = self
            .download(token, &archive_path, installed_dir.as_deref(), &installed)
            .await?
        else {
            println!("Database has not changed since it was downloaded");

            return Ok(None);
        };

        let unversioned_dir = staging_path.join(UNVERSIONED_DIR);
        tokio::fs::create_dir(&unversioned_dir).await?;
        let db_file = self.db_file(&unversioned_dir);

        extract_db_from_zip(&archive_path, &db_file, self.max_database_bytes).await?;
        tokio::fs::remove_file(&archive_path).await?;

        let build_date = build_date(db_file.clone()).await?;
        let version_dir = format!("{}_{build_date}", self.name());

        if let Some(versions_path) = versions_path
            && tokio::fs::try_exists(versions_path.join(&version_dir)).await?
        {
            let installed_dir = versions_path.join(&version_dir);
            let installed_file = self.db_file(&installed_dir);

            validators
                .note_installed_version(&installed_dir, installed_file, db_file, &url_fingerprint)
                .await;
            tokio::fs::remove_dir_all(&unversioned_dir).await?;

            return Ok(None);
        }

        // The new version is the one that a restart loads from now on
        last_check::store(&unversioned_dir, checked_at).await;

        if !validators.is_empty() {
            validators.write(&unversioned_dir, &url_fingerprint).await?;
        }

        let staged_db_path = staging_path.join(&version_dir);
        tokio::fs::rename(&unversioned_dir, &staged_db_path).await?;

        Ok(Some(Fetched {
            db_file: self.db_file(&staged_db_path),
            version_dir,
        }))
    }

    /// Tells the URL that validators were stored for from another one. The placeholders are
    /// not filled in: the archive does not depend on the token, and nothing of the token is to
    /// be in a file. The package code is in the name of the version directory. The URL of a
    /// mirror may hold a secret in place of `{TOKEN}`: whoever reads the file can then test a
    /// guess of the whole URL against it, as with the URL source.
    fn url_fingerprint(&self) -> String {
        fingerprint(&self.config.url_template)
    }

    /// Saves the archive in `archive_path` and returns the time at which the server was asked
    /// for it, with the validators it was sent with. `None` if the server says that the archive
    /// is the one that `installed` describes.
    ///
    /// That time is stored in `installed_dir` before the request is sent, so a download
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
        installed: &Validators,
    ) -> Result<Option<Download>, BoxError> {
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

        let response = match installed.ask_with(client.get(url)).send().await {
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

        // Only an answer if something was asked
        if response.status() == reqwest::StatusCode::NOT_MODIFIED && !installed.is_empty() {
            return Ok(None);
        }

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

        let validators =
            Validators::from_headers(response.headers()).without(&[token, &percent_encode(token)]);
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

        let mut archive =
            LimitedFile::create(archive_path, self.max_database_bytes, "an archive").await?;

        archive.append(&head).await?;

        while let Some(chunk) = body.next().await {
            archive.append(&chunk.map_err(request_error)?).await?;
        }

        archive.flush().await?;

        Ok(Some(Download {
            checked_at,
            validators,
        }))
    }
}

/// The start of what the server sent in place of an archive, made fit for a log line and without
/// the token, as it is and as it is in the URL
fn printable_message(body: &[u8], token: &str) -> String {
    download_utils::printable_message(body, &[token, &percent_encode(token)])
}

#[cfg(test)]
mod tests {
    use super::{Ip2LocationSource, MESSAGE_WINDOW_BYTES, printable_message};
    use crate::config::Ip2LocationConfig;
    use crate::download_utils::MESSAGE_MAX_CHARS;

    /// The URL as it is configured is what is told from another one: not the token, which the
    /// archive does not depend on and of which nothing is to be in a file
    #[test]
    fn test_url_fingerprint_is_the_one_of_the_template() {
        let fingerprint = |url_template: &str, token: Option<&str>| {
            Ip2LocationSource::new(Ip2LocationConfig {
                url_template: url_template.to_string(),
                token: token.map(str::to_string),
                ..Ip2LocationConfig::default()
            })
            .url_fingerprint()
        };
        let default = Ip2LocationConfig::default().url_template;

        // A file that another build wrote must stay readable
        for token in [None, Some("abc"), Some("another")] {
            assert_eq!(fingerprint(&default, token), "482bccd2fb25a875");
        }
        assert_ne!(
            fingerprint("https://mirror.example/{CODE}.zip?key={TOKEN}", None),
            fingerprint("https://mirror.example/v2/{CODE}.zip?key={TOKEN}", None)
        );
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
