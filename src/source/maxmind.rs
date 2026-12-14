use super::Fetched;
use crate::{
    BoxError,
    config::{MAXMIND_ALLOW_HTTP_VAR, MaxmindConfig},
    download_utils::{ARCHIVE_EXT, AlreadyDownloaded, download_with_basic_auth, extract_db},
};
use std::path::{Path, PathBuf};

const MAXMIND_EXT: &str = "mmdb";

/// MaxMind's GeoIP2 and GeoLite2 databases: a `.tar.gz` archive behind basic auth, whose name
/// carries the version (`GeoLite2-City_20240430.tar.gz`)
#[derive(Debug)]
pub struct MaxmindSource {
    config: MaxmindConfig,
}

impl MaxmindSource {
    pub fn new(config: MaxmindConfig) -> Self {
        Self { config }
    }

    pub fn name(&self) -> &str {
        &self.config.variant
    }

    pub fn db_file(&self, version_dir: &Path) -> PathBuf {
        let mut path = version_dir.join(&self.config.variant);
        path.set_extension(MAXMIND_EXT);

        path
    }

    /// The version is known from the archive name, so an installed version is noticed before the
    /// archive itself is downloaded
    pub async fn fetch(
        &self,
        staging_path: &Path,
        versions_path: Option<&Path>,
    ) -> Result<Option<Fetched>, BoxError> {
        let account_id = self
            .config
            .account_id
            .as_deref()
            .ok_or("MAXMIND_ACCOUNT_ID env var not set")?;
        let license_key = self
            .config
            .license_key
            .as_deref()
            .ok_or("MAXMIND_LICENSE_KEY env var not set")?;

        let download = download_with_basic_auth(
            &self.config.download_url(),
            self.config.allow_http,
            MAXMIND_ALLOW_HTTP_VAR,
            staging_path,
            versions_path,
            account_id,
            Some(license_key),
        )
        .await;

        let archive_filename = match download {
            Ok(archive_filename) => archive_filename,
            Err(error) if error.is::<AlreadyDownloaded>() => return Ok(None),
            Err(error) => return Err(error),
        };

        extract_db(staging_path, &archive_filename).await?;

        let version_dir = archive_filename.trim_end_matches(ARCHIVE_EXT);

        Ok(Some(Fetched {
            db_file: self.db_file(&staging_path.join(version_dir)),
            version_dir: version_dir.to_string(),
        }))
    }
}
