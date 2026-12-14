mod maxmind;

pub use maxmind::MaxmindSource;

use crate::{BoxError, config::ProviderConfig};
use std::path::{Path, PathBuf};

/// Where a database comes from: how it is downloaded, unpacked and versioned.
///
/// One variant per provider. Only used when a database is loaded or updated, never by a lookup.
#[derive(Debug)]
pub enum Source {
    Maxmind(MaxmindSource),
}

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
        }
    }

    /// The database file of a version directory
    pub fn db_file(&self, version_dir: &Path) -> PathBuf {
        match self {
            Self::Maxmind(source) => source.db_file(version_dir),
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
        }
    }
}

impl From<ProviderConfig> for Source {
    fn from(provider: ProviderConfig) -> Self {
        match provider {
            ProviderConfig::Maxmind(config) => Self::Maxmind(MaxmindSource::new(config)),
        }
    }
}
