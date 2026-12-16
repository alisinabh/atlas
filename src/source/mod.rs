mod ip2location;
mod last_check;
mod maxmind;

pub use ip2location::{Ip2LocationSource, MAX_DATABASE_BYTES};
pub use maxmind::MaxmindSource;

use crate::{BoxError, config::ProviderConfig};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{error::Error, fmt};

/// Where a database comes from: how it is downloaded, unpacked and versioned.
///
/// One variant per provider. Only used when a database is loaded or updated, never by a lookup.
#[derive(Debug)]
pub enum Source {
    Maxmind(MaxmindSource),
    Ip2Location(Ip2LocationSource),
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
    /// The prefix of the version directories of this database: `{name}_{version}`
    pub fn name(&self) -> &str {
        match self {
            Self::Maxmind(source) => source.name(),
            Self::Ip2Location(source) => source.name(),
        }
    }

    /// The database file of a version directory
    pub fn db_file(&self, version_dir: &Path) -> PathBuf {
        match self {
            Self::Maxmind(source) => source.db_file(version_dir),
            Self::Ip2Location(source) => source.db_file(version_dir),
        }
    }

    /// How old the installed database has to be, by its build time, before an update asks for a
    /// new one. A provider that publishes on fixed days and counts downloads gives one.
    pub fn min_age_secs(&self) -> u64 {
        match self {
            Self::Maxmind(_) => 0,
            Self::Ip2Location(source) => source.min_age_secs(),
        }
    }

    /// The least time between two attempts of an update to fetch a database, whether they
    /// succeed or not. A provider whose every attempt is a counted download gives one.
    pub fn min_fetch_interval_secs(&self) -> u64 {
        match self {
            Self::Maxmind(_) => 0,
            Self::Ip2Location(source) => source.min_fetch_interval_secs(),
        }
    }

    /// Whether an update that `min_fetch_interval_secs` holds back is made as soon as that
    /// time is over, and not only when the next update is due. A provider whose update can be
    /// held back for the rest of a day after a restart asks for it.
    pub fn updates_when_fetch_is_allowed(&self) -> bool {
        matches!(self, Self::Ip2Location(_))
    }

    /// How long ago the server was last asked for a database, if `version_dir`, the version
    /// that is loaded at startup, holds that time. `min_fetch_interval_secs` then counts from
    /// it, so a restart does not ask again at once. A provider whose check is not a counted
    /// download keeps no such time.
    pub async fn last_fetch_age(&self, version_dir: &Path) -> Option<Duration> {
        match self {
            Self::Maxmind(_) => None,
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
        }
    }
}
