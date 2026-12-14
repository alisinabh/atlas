//! The time of the last update check, kept in a version directory so it outlasts a restart.

use std::io;
use std::path::Path;

/// When the download server was last asked for a database, as a Unix time. A source whose every
/// check is a counted download writes it into the version directory that a restart loads, so the
/// time between two checks holds across a restart. It is installed and removed with its version
/// directory. Without it, or with one that cannot be used, the first update after a restart asks
/// the server.
pub(super) const LAST_CHECK_FILE: &str = "last-check";
const TEMPORARY_FILE: &str = ".last-check.tmp";
const KEY: &str = "checked-at";

/// The time that `version_dir` holds. None if it has no such file or one that was not written
/// by `write`.
pub(super) async fn read(version_dir: &Path) -> Option<u64> {
    parse(&stored_text(&version_dir.join(LAST_CHECK_FILE)).await?)
}

/// Not more than `write` writes, and nothing that is not a file
async fn stored_text(path: &Path) -> Option<String> {
    let max_len = to_text(u64::MAX).len() as u64;

    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_file() && metadata.len() <= max_len => {
            tokio::fs::read_to_string(path).await.ok()
        }
        _ => None,
    }
}

/// A reader never sees half of the file: it is written next to its place and moved there
pub(super) async fn write(version_dir: &Path, checked_at: u64) -> io::Result<()> {
    let temporary_path = version_dir.join(TEMPORARY_FILE);
    tokio::fs::write(&temporary_path, to_text(checked_at)).await?;

    let moved = tokio::fs::rename(&temporary_path, version_dir.join(LAST_CHECK_FILE)).await;

    if moved.is_err() {
        let _ = tokio::fs::remove_file(&temporary_path).await;
    }

    moved
}

/// One line: `checked-at: 1704728164`
fn to_text(checked_at: u64) -> String {
    format!("{KEY}: {checked_at}\n")
}

/// `None` for anything that `to_text` does not write
fn parse(text: &str) -> Option<u64> {
    let (key, value) = text.strip_suffix('\n')?.split_once(": ")?;
    let checked_at: u64 = value.parse().ok()?;

    // A number is written in one way only: no sign, no leading zero
    (key == KEY && to_text(checked_at) == text).then_some(checked_at)
}

#[cfg(test)]
mod tests {
    use super::{LAST_CHECK_FILE, parse, read, to_text, write};
    use tempfile::TempDir;

    #[test]
    fn test_time_as_text() {
        for (checked_at, text) in [
            (0, "checked-at: 0\n"),
            (1_704_728_164, "checked-at: 1704728164\n"),
            (u64::MAX, "checked-at: 18446744073709551615\n"),
        ] {
            assert_eq!(to_text(checked_at), text);
            assert_eq!(parse(text), Some(checked_at));
        }
    }

    #[test]
    fn test_time_of_a_file_that_was_not_written_here() {
        for text in [
            "",
            "\n",
            "checked-at: 1704728164",
            "checked-at: 1704728164\n\n",
            "checked-at: 1704728164\r\n",
            "checked-at:1704728164\n",
            "checked-at:  1704728164\n",
            "checked-at: 1704728164 \n",
            "checked-at: +1704728164\n",
            "checked-at: 01704728164\n",
            "checked-at: -1\n",
            "checked-at: 1.5\n",
            "checked-at: \n",
            "checked-at: soon\n",
            // One more than a `u64` holds
            "checked-at: 18446744073709551616\n",
            "Checked-At: 1704728164\n",
            "checked: 1704728164\n",
            "etag: \"abc\"\n",
            "checked-at: 1704728164\nchecked-at: 1704728165\n",
            "garbage",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    fn names(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn test_write_and_read() {
        let dir = TempDir::new().unwrap();

        assert_eq!(read(dir.path()).await, None);

        for checked_at in [1_704_728_164, 0, u64::MAX] {
            write(dir.path(), checked_at).await.unwrap();

            assert_eq!(read(dir.path()).await, Some(checked_at));
            // Nothing is left of the temporary file
            assert_eq!(names(&dir), vec![LAST_CHECK_FILE]);
        }

        assert_eq!(
            std::fs::read_to_string(dir.path().join(LAST_CHECK_FILE)).unwrap(),
            "checked-at: 18446744073709551615\n"
        );
    }

    #[tokio::test]
    async fn test_read_takes_nothing_but_a_file_that_was_written_here() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join(LAST_CHECK_FILE);

        for content in [
            &b"garbage"[..],
            b"",
            b"checked-at: 12\xff\n",
            // Longer than any time
            b"checked-at: 000000000000000000001704728164\n",
        ] {
            std::fs::write(&file, content).unwrap();

            assert_eq!(read(dir.path()).await, None, "{content:?}");
        }

        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();

        assert_eq!(read(dir.path()).await, None);
        // A directory in its place is not replaced, and the temporary file does not stay
        assert!(write(dir.path(), 1).await.is_err());
        assert_eq!(names(&dir), vec![LAST_CHECK_FILE]);
        assert!(file.is_dir());

        // No directory to write into
        assert!(write(&dir.path().join("missing"), 1).await.is_err());
    }
}
