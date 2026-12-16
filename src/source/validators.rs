//! What a server sends to identify a file, kept in a version directory so the next check can ask
//! for the file only if it has changed.

use super::replace_file;
use reqwest::header::{ETAG, HeaderMap, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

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

/// What `If-None-Match` has in place of an `ETag` to mean any
const ANY_ETAG: &str = "*";

const URL_FINGERPRINT_CHARS: usize = 16;

/// What a server said to identify the file it sent
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Validators {
    etag: Option<String>,
    last_modified: Option<String>,
}

impl Validators {
    pub(super) fn from_headers(headers: &HeaderMap) -> Self {
        let validator = |name| {
            headers
                .get(name)
                .and_then(|value| validator(value.as_bytes()))
        };

        Self {
            etag: validator(ETAG),
            last_modified: validator(LAST_MODIFIED),
        }
        .without_wildcard()
    }

    /// Without an `ETag` of `*`. `If-None-Match: *` does not ask for a file that has changed: a
    /// server answers it with a 304 as long as it has any file at all, so no update would ever be
    /// seen. A `Last-Modified` value next to it is still one.
    fn without_wildcard(mut self) -> Self {
        self.etag = self.etag.filter(|etag| etag != ANY_ETAG);
        self
    }

    /// Without a validator that holds one of `secrets`, for a server that echoes the request:
    /// they are stored in a file and sent to whichever host a later download is redirected to
    pub(super) fn without(self, secrets: &[&str]) -> Self {
        let is_kept = |value: &String| {
            !secrets
                .iter()
                .any(|secret| !secret.is_empty() && value.contains(secret))
        };

        Self {
            etag: self.etag.filter(is_kept),
            last_modified: self.last_modified.filter(is_kept),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }

    /// The validators that `version_dir` holds for the URL with this fingerprint. None if it
    /// has no file of them, one of another URL, or one that was not written by `write`: the
    /// file is then downloaded.
    pub(super) async fn read(version_dir: &Path, url_fingerprint: &str) -> Self {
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

    /// A reader never sees half of the file, and a link in the place of the file or of its
    /// temporary file is never written through, see `replace_file`. Most often the file is
    /// there already, when a server sends the file at every check.
    pub(super) async fn write(&self, version_dir: &Path, url_fingerprint: &str) -> io::Result<()> {
        let path = version_dir.join(VALIDATORS_FILE);
        let text = self.to_text(url_fingerprint);

        if Self::stored_text(&path).await.as_deref() == Some(text.as_str()) {
            return Ok(());
        }

        replace_file(
            version_dir,
            VALIDATORS_TEMPORARY_FILE,
            VALIDATORS_FILE,
            &text,
        )
        .await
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

    /// `None` for anything that `to_text` does not write for the URL with this fingerprint. An
    /// `ETag` of `*` was written by earlier builds: it is left out, see `without_wildcard`.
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

        Some(validators.without_wildcard())
    }

    /// Asks for the file only if it is not the one that these validators describe. The answer is
    /// then `304 Not Modified`, which is none to a request without validators.
    pub(super) fn ask_with(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(etag) = &self.etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = &self.last_modified {
            request = request.header(IF_MODIFIED_SINCE, last_modified);
        }

        request
    }

    /// The download has the build date of a version that is installed. If it is that very file,
    /// its validators are stored with the installed version: they were lost, they are those of
    /// another URL, or the server names the same file differently now. A download with other
    /// content is not installed, because a version is its build date.
    pub(super) async fn note_installed_version(
        &self,
        installed_dir: &Path,
        installed_file: PathBuf,
        db_file: PathBuf,
        url_fingerprint: &str,
    ) {
        let version_dir = installed_dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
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

            if !self.is_empty()
                && let Err(reason) = self.write(installed_dir, url_fingerprint).await
            {
                println!("Failed to store the validators of {version_dir}: {reason}");
            }
        }
    }
}

/// Tells the URL that validators were stored for from another one, as 16 hex digits.
///
/// It is the same in every build of Atlas, which the hasher of the standard library does not
/// promise. FNV-1a of 64 bits is enough to tell URLs apart, and it is no secret.
pub(super) fn fingerprint(url: &str) -> String {
    format!("{:016x}", fnv1a_64(url.as_bytes()))
}

pub(super) fn fnv1a_64(bytes: &[u8]) -> u64 {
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
    use super::{MAX_VALIDATOR_BYTES, Validators, validator};
    use reqwest::header::{ETAG, HeaderMap, LAST_MODIFIED};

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

    /// A server answers `If-None-Match: *` with a 304 whatever file it has
    #[test]
    fn test_an_etag_for_any_file_is_not_kept() {
        const DATE: &str = "Mon, 08 Jan 2024 15:36:04 GMT";

        let from_headers = |etag: &str, last_modified: Option<&str>| {
            let mut headers = HeaderMap::new();
            headers.insert(ETAG, etag.parse().unwrap());
            if let Some(last_modified) = last_modified {
                headers.insert(LAST_MODIFIED, last_modified.parse().unwrap());
            }
            Validators::from_headers(&headers)
        };
        let from_file = |lines: &str| {
            Validators::parse(&format!("url: {FINGERPRINT}\n{lines}"), FINGERPRINT).unwrap()
        };

        assert!(from_headers("*", None).is_empty());
        assert_eq!(from_headers("*", Some(DATE)), validators(None, Some(DATE)));
        assert!(from_file("etag: *\n").is_empty());
        assert_eq!(
            from_file(&format!("etag: *\nlast-modified: {DATE}\n")),
            validators(None, Some(DATE))
        );

        // Not only a quoted one is an `ETag`
        for etag in ["\"*\"", "W/\"*\"", "**", "a*", "5f3c-61a"] {
            assert_eq!(from_headers(etag, None), validators(Some(etag), None));
            assert_eq!(
                from_file(&format!("etag: {etag}\n")),
                validators(Some(etag), None)
            );
        }
    }

    #[test]
    fn test_validators_without_secrets() {
        let all = || validators(Some("\"abc\""), Some("Mon, 08 Jan 2024 15:36:04 GMT"));

        // An empty secret is none
        assert_eq!(all().without(&[]), all());
        assert_eq!(all().without(&["", "abcd"]), all());
        assert_eq!(
            all().without(&["x", "abc"]),
            validators(None, Some("Mon, 08 Jan 2024 15:36:04 GMT"))
        );
        assert_eq!(all().without(&["2024"]), validators(Some("\"abc\""), None));
        assert!(all().without(&["GMT", "\""]).is_empty());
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
}
