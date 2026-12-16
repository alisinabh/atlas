mod ip2location;
mod last_check;
mod maxmind;
mod url;
mod validators;

pub use ip2location::Ip2LocationSource;
pub use maxmind::MaxmindSource;
pub use url::UrlSource;

use crate::{BoxError, config::ProviderConfig, engine::Engine};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{error::Error, fmt, io};
use tokio::io::AsyncWriteExt;

/// The largest archive that is downloaded and the largest database that is extracted from it.
///
/// The commercial BIN packages with every column are a few GB, so this leaves room for them to
/// grow. It only keeps a broken or hostile server from filling the volume: a deflate stream can
/// expand to a thousand times its size.
pub const MAX_DATABASE_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// For the whole download. The connect and the read timeout bound single steps, so a server that
/// sends a byte a minute would hold the update task for good. A package of a few GB takes this
/// long at about 10 Mbit/s.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// How far ahead of the clock a build time may be. A database from the future would sort above
/// every real version and be too new to update for as long.
const MAX_BUILD_AHEAD_SECS: u64 = 24 * 60 * 60;

/// Where a database comes from: how it is downloaded, unpacked and versioned.
///
/// One variant per provider. Only used when a database is loaded or updated, never by a lookup.
#[derive(Debug)]
pub enum Source {
    Maxmind(MaxmindSource),
    Ip2Location(Ip2LocationSource),
    Url(UrlSource),
}

/// The error of a fetch that could not connect to the download server. No request was sent, so
/// it is no attempt that `Source::min_fetch_interval_secs` counts: the next update tries again.
#[derive(Debug)]
pub struct ServerNotReached(pub(crate) String);

impl fmt::Display for ServerNotReached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ServerNotReached {}

/// A database that `Source::fetch` left in the staging directory
#[derive(Debug)]
pub struct Fetched {
    /// The version directory, `{name}_{version}`. It is in the staging directory and gets
    /// installed under this name, so it must be a plain directory name.
    pub version_dir: String,
    /// The database file in the staged version directory, the one that `Source::db_file` names
    pub db_file: PathBuf,
}

impl Source {
    /// The value of `DB_PROVIDER` that selects this source
    pub fn provider(&self) -> &'static str {
        match self {
            Self::Maxmind(_) => "maxmind",
            Self::Ip2Location(_) => "ip2location",
            Self::Url(_) => "url",
        }
    }

    /// The host and the port that the database is downloaded from, as `host:port`. Only the URL
    /// source gives them, see `UrlSource::server`.
    pub fn server(&self) -> Option<&str> {
        match self {
            Self::Maxmind(_) | Self::Ip2Location(_) => None,
            Self::Url(source) => source.server(),
        }
    }

    /// The prefix of the version directories of this database: `{name}_{version}`
    pub fn name(&self) -> &str {
        match self {
            Self::Maxmind(source) => source.name(),
            Self::Ip2Location(source) => source.name(),
            Self::Url(source) => source.name(),
        }
    }

    /// The database file of a version directory
    pub fn db_file(&self, version_dir: &Path) -> PathBuf {
        match self {
            Self::Maxmind(source) => source.db_file(version_dir),
            Self::Ip2Location(source) => source.db_file(version_dir),
            Self::Url(source) => source.db_file(version_dir),
        }
    }

    /// How old the installed database has to be, by its build time, before an update asks for a
    /// new one. A provider that publishes on fixed days and counts downloads gives one.
    pub fn min_age_secs(&self) -> u64 {
        match self {
            Self::Maxmind(_) | Self::Url(_) => 0,
            Self::Ip2Location(source) => source.min_age_secs(),
        }
    }

    /// The least time between two attempts of an update to fetch a database, whether they
    /// succeed or not. A provider whose attempt may be a counted download gives one.
    pub fn min_fetch_interval_secs(&self) -> u64 {
        match self {
            Self::Maxmind(_) => 0,
            Self::Ip2Location(source) => source.min_fetch_interval_secs(),
            Self::Url(source) => source.min_fetch_interval_secs(),
        }
    }

    /// Whether an update that `min_fetch_interval_secs` holds back is made as soon as that
    /// time is over, and not only when the next update is due. A provider whose update can be
    /// held back for the rest of a day asks for it: IP2Location after a restart, a URL after a
    /// download.
    pub fn updates_when_fetch_is_allowed(&self) -> bool {
        match self {
            Self::Maxmind(_) => false,
            Self::Ip2Location(_) | Self::Url(_) => true,
        }
    }

    /// How long ago the server was last asked for a database, if `version_dir`, the version
    /// that is loaded at startup, holds that time. `min_fetch_interval_secs` then counts from
    /// it, so a restart does not ask again at once. A provider whose check is not a counted
    /// download keeps no such time.
    pub async fn last_fetch_age(&self, version_dir: &Path) -> Option<Duration> {
        match self {
            Self::Maxmind(_) | Self::Url(_) => None,
            Self::Ip2Location(source) => source.last_fetch_age(version_dir).await,
        }
    }

    /// Downloads the latest database into `staging_path`, an empty directory that the caller
    /// removes afterwards.
    ///
    /// `versions_path` is where the installed version directories are. If the latest version is
    /// one of them, `None` is returned. Without it, the latest version is fetched in any case.
    pub async fn fetch(
        &self,
        staging_path: &Path,
        versions_path: Option<&Path>,
    ) -> Result<Option<Fetched>, BoxError> {
        match self {
            Self::Maxmind(source) => source.fetch(staging_path, versions_path).await,
            Self::Ip2Location(source) => source.fetch(staging_path, versions_path).await,
            Self::Url(source) => source.fetch(staging_path, versions_path).await,
        }
    }
}

impl From<ProviderConfig> for Source {
    fn from(provider: ProviderConfig) -> Self {
        match provider {
            ProviderConfig::Maxmind(config) => Self::Maxmind(MaxmindSource::new(config)),
            ProviderConfig::Ip2Location(config) => {
                Self::Ip2Location(Ip2LocationSource::new(config))
            }
            ProviderConfig::Url(config) => Self::Url(UrlSource::new(config)),
        }
    }
}

/// Writes `text` into the file `name` of `dir`. A reader never sees half of the file: it is
/// written next to its place, as `temporary_name`, and moved there.
///
/// The temporary file is always a new one. One that is left of a write that was cut short is
/// removed first, and so is a link in its place, which is never written through: it may lead
/// out of the directory. A link in the place of the file is replaced by the move.
async fn replace_file(dir: &Path, temporary_name: &str, name: &str, text: &str) -> io::Result<()> {
    let temporary_path = dir.join(temporary_name);
    let _ = tokio::fs::remove_file(&temporary_path).await;

    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary_path)
        .await?;

    let mut written = file.write_all(text.as_bytes()).await;

    if written.is_ok() {
        written = file.flush().await;
    }
    drop(file);

    if written.is_ok() {
        written = tokio::fs::rename(&temporary_path, dir.join(name)).await;
    }

    if written.is_err() {
        let _ = tokio::fs::remove_file(&temporary_path).await;
    }

    written
}

/// The version of a database whose download names none: the UTC date of its build time as
/// `YYYYMMDD`, read from `db_file`.
///
/// The lifecycle loads the file again to verify it. The engine that reads it here is dropped
/// before that, so two copies of the new database are never in memory.
async fn build_date(db_file: PathBuf) -> Result<String, BoxError> {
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

    utc_date(build_epoch)
        .ok_or_else(|| format!("Unusable database build time {build_epoch}").into())
}

fn current_time_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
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
    use super::utc_date;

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
}
