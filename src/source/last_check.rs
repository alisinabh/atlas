//! The time of the last update check, kept in a version directory so it outlasts a restart.

use std::io;
use std::path::Path;
use tokio::io::AsyncWriteExt;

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

/// Stores the time of an update check in a version directory. A failure is only reported: the
/// next restart then asks the server again, and neither an update nor an install is held back
/// by it.
pub(super) async fn store(version_dir: &Path, checked_at: u64) {
    if let Err(reason) = write(version_dir, checked_at).await {
        println!(
            "Failed to store the time of the update check in {}: {reason}",
            version_dir.display()
        );
    }
}

/// Puts back what `read` gave before a time was stored for a check that did not reach the
/// server: that time, or no file. A failure is only reported: a restart then waits for a check
/// that was none.
pub(super) async fn put_back(version_dir: &Path, checked_before: Option<u64>) {
    if let Err(reason) = restore(version_dir, checked_before).await {
        println!(
            "Failed to put back the time of the update check in {}: {reason}",
            version_dir.display()
        );
    }
}

/// A reader never sees half of the file: it is written next to its place and moved there.
///
/// The temporary file is always a new one. One that is left of a write that was cut short is
/// removed first, and so is a link in its place, which is never written through: it may lead
/// out of the version directory.
async fn write(version_dir: &Path, checked_at: u64) -> io::Result<()> {
    let temporary_path = version_dir.join(TEMPORARY_FILE);
    let _ = tokio::fs::remove_file(&temporary_path).await;

    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .await?;

    let mut written = file.write_all(to_text(checked_at).as_bytes()).await;

    if written.is_ok() {
        written = file.flush().await;
    }
    drop(file);

    if written.is_ok() {
        written = tokio::fs::rename(&temporary_path, version_dir.join(LAST_CHECK_FILE)).await;
    }

    if written.is_err() {
        let _ = tokio::fs::remove_file(&temporary_path).await;
    }

    written
}

/// The time that was there before, or no file
async fn restore(version_dir: &Path, checked_at: Option<u64>) -> io::Result<()> {
    match checked_at {
        Some(checked_at) => write(version_dir, checked_at).await,
        None => match tokio::fs::remove_file(version_dir.join(LAST_CHECK_FILE)).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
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
    use super::{
        LAST_CHECK_FILE, TEMPORARY_FILE, parse, put_back, read, restore, store, to_text, write,
    };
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

    #[tokio::test]
    async fn test_restore() {
        let dir = TempDir::new().unwrap();

        // Nothing to take away
        restore(dir.path(), None).await.unwrap();
        assert!(names(&dir).is_empty());

        write(dir.path(), 2).await.unwrap();
        restore(dir.path(), Some(1)).await.unwrap();
        assert_eq!(read(dir.path()).await, Some(1));

        restore(dir.path(), None).await.unwrap();
        assert!(names(&dir).is_empty());

        // A directory in the place of the file is not one that was written here
        std::fs::create_dir(dir.path().join(LAST_CHECK_FILE)).unwrap();
        assert!(restore(dir.path(), None).await.is_err());
        assert_eq!(names(&dir), vec![LAST_CHECK_FILE]);
    }

    /// A time that cannot be stored or put back is nothing that a download fails for
    #[tokio::test]
    async fn test_store_and_put_back_only_report_a_failure() {
        let dir = TempDir::new().unwrap();

        store(dir.path(), 1).await;
        assert_eq!(read(dir.path()).await, Some(1));

        put_back(dir.path(), Some(2)).await;
        assert_eq!(read(dir.path()).await, Some(2));

        put_back(dir.path(), None).await;
        assert!(names(&dir).is_empty());

        // A directory in the place of the file, and no directory to write into
        std::fs::create_dir(dir.path().join(LAST_CHECK_FILE)).unwrap();

        for version_dir in [dir.path().to_path_buf(), dir.path().join("missing")] {
            store(&version_dir, 1).await;
            put_back(&version_dir, Some(1)).await;
            put_back(&version_dir, None).await;
        }

        assert_eq!(names(&dir), vec![LAST_CHECK_FILE]);
        assert!(dir.path().join(LAST_CHECK_FILE).is_dir());
    }

    /// What is left of a write that was cut short is not in the way
    #[tokio::test]
    async fn test_write_replaces_a_leftover_temporary_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join(TEMPORARY_FILE), b"checked-at: 1").unwrap();

        write(dir.path(), 2).await.unwrap();

        assert_eq!(read(dir.path()).await, Some(2));
        assert_eq!(names(&dir), vec![LAST_CHECK_FILE]);

        // A directory is not removed, so nothing can be written
        std::fs::create_dir(dir.path().join(TEMPORARY_FILE)).unwrap();

        assert!(write(dir.path(), 3).await.is_err());
        assert_eq!(read(dir.path()).await, Some(2));
        assert!(dir.path().join(TEMPORARY_FILE).is_dir());
    }

    /// A link in the place of the temporary file or of the file is replaced, never followed:
    /// what it leads to may be outside of the version directory
    #[cfg(unix)]
    #[tokio::test]
    async fn test_write_does_not_follow_a_link() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let target = outside.path().join("target");

        for (name, dangling) in [
            (TEMPORARY_FILE, false),
            (TEMPORARY_FILE, true),
            (LAST_CHECK_FILE, false),
            (LAST_CHECK_FILE, true),
        ] {
            let link = dir.path().join(name);
            let _ = std::fs::remove_file(&link);
            let _ = std::fs::remove_file(dir.path().join(LAST_CHECK_FILE));
            let _ = std::fs::remove_file(&target);
            if !dangling {
                std::fs::write(&target, b"checked-at: 1\n").unwrap();
            }
            std::os::unix::fs::symlink(&target, &link).unwrap();

            // A link is no file that was written here, wherever it leads
            assert_eq!(read(dir.path()).await, None, "{name} {dangling}");

            write(dir.path(), 2).await.unwrap();

            assert_eq!(read(dir.path()).await, Some(2), "{name} {dangling}");
            assert_eq!(names(&dir), vec![LAST_CHECK_FILE], "{name} {dangling}");
            assert!(
                !dir.path()
                    .join(LAST_CHECK_FILE)
                    .symlink_metadata()
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );

            if dangling {
                assert!(!target.exists(), "{name}");
            } else {
                assert_eq!(
                    std::fs::read(&target).unwrap(),
                    b"checked-at: 1\n",
                    "{name}"
                );
            }
        }
    }
}
