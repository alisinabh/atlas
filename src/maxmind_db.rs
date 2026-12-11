use crate::{
    BoxError,
    config::DownloadConfig,
    db_refresher::UpdatableDB,
    download_utils::{ARCHIVE_EXT, AlreadyDownloaded, download_with_basic_auth, extract_db},
    network_utils::SpecialIPCheck,
};
use arc_swap::ArcSwap;
use maxminddb::{MaxMindDbError, Reader};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAXMIND_EXT: &str = "mmdb";
/// Downloads are extracted and verified here before being moved next to the other databases
const STAGING_DIR: &str = ".staging";

#[derive(Debug)]
pub struct MaxmindDB {
    db: ArcSwap<MaxmindDBInner>,
    pub variant: String,
    base_path: PathBuf,
    download: DownloadConfig,
    remove_old_versions: bool,
}

#[derive(Debug)]
pub struct MaxmindDBInner {
    pub reader: Reader<Vec<u8>>,
    pub filename: String,
    pub base_path: PathBuf,
}

impl MaxmindDB {
    pub async fn init(
        variant: &str,
        base_path: &str,
        download: DownloadConfig,
        remove_old_versions: bool,
    ) -> Result<Self, BoxError> {
        let base_path = PathBuf::from(base_path);
        tokio::fs::create_dir_all(&base_path).await?;

        let inner_db = match Self::get_latest_variant(variant, &base_path).await? {
            Some(db_path) => match MaxmindDBInner::load_async(db_path.clone(), variant).await {
                Ok(db) => db,
                Err(load_error) => {
                    println!(
                        "Failed to load database at {}: {load_error}. Fetching a replacement...",
                        db_path.display()
                    );
                    // The broken database is only removed once its replacement is in place
                    Self::fetch_latest_db(variant, &base_path, &download, Some(&db_path))
                        .await
                        .map_err(|fetch_error| {
                            format!(
                                "Failed to load database at {}: {load_error}. \
                                 Fetching a replacement failed too: {fetch_error}",
                                db_path.display()
                            )
                        })?
                }
            },
            None => {
                println!("No database found! Fetching latest from upstream...");
                Self::fetch_latest_db(variant, &base_path, &download, None).await?
            }
        };

        if remove_old_versions {
            Self::remove_other_versions(variant, &base_path, &inner_db.base_path).await;
        }

        Ok(Self {
            db: ArcSwap::from_pointee(inner_db),
            variant: variant.to_string(),
            base_path,
            download,
            remove_old_versions,
        })
    }

    /// Returns the currently active database. Lookups keep working on it even if it gets swapped.
    pub fn current(&self) -> Arc<MaxmindDBInner> {
        self.db.load_full()
    }

    /// Downloads, verifies and installs the latest database.
    ///
    /// `broken_db` is an unusable database directory to replace. It is left untouched unless the
    /// download succeeds. Without it, `AlreadyDownloaded` is returned if the latest database is
    /// already installed.
    async fn fetch_latest_db(
        variant: &str,
        base_path: &Path,
        download: &DownloadConfig,
        broken_db: Option<&Path>,
    ) -> Result<MaxmindDBInner, BoxError> {
        let staging_path = base_path.join(STAGING_DIR);

        if tokio::fs::try_exists(&staging_path).await? {
            tokio::fs::remove_dir_all(&staging_path).await?;
        }
        tokio::fs::create_dir(&staging_path).await?;

        let result =
            Self::fetch_into_staging(variant, base_path, &staging_path, download, broken_db).await;

        if let Err(reason) = tokio::fs::remove_dir_all(&staging_path).await {
            println!("Failed to clean up {}: {reason}", staging_path.display());
        }

        result
    }

    async fn fetch_into_staging(
        variant: &str,
        base_path: &Path,
        staging_path: &Path,
        download: &DownloadConfig,
        broken_db: Option<&Path>,
    ) -> Result<MaxmindDBInner, BoxError> {
        let account_id = download
            .account_id
            .as_deref()
            .ok_or("MAXMIND_ACCOUNT_ID env var not set")?;
        let license_key = download
            .license_key
            .as_deref()
            .ok_or("MAXMIND_LICENSE_KEY env var not set")?;

        let archive_filename = download_with_basic_auth(
            &download.url_for(variant),
            download.allow_http,
            staging_path,
            // The latest database may carry the same name as the broken one, download it anyway
            broken_db.is_none().then_some(base_path),
            account_id,
            Some(license_key),
        )
        .await?;

        extract_db(staging_path, &archive_filename).await?;

        let db_dir_name = archive_filename.trim_end_matches(ARCHIVE_EXT);
        let staged_db_path = staging_path.join(db_dir_name);

        // Make sure the database is usable before it replaces anything
        let mut db = MaxmindDBInner::load_async(staged_db_path.clone(), variant).await?;

        let db_full_path = base_path.join(db_dir_name);

        // Only reachable while replacing a broken database, see `AlreadyDownloaded`
        if broken_db.is_some() && tokio::fs::try_exists(&db_full_path).await? {
            tokio::fs::remove_dir_all(&db_full_path).await?;
        }

        tokio::fs::rename(&staged_db_path, &db_full_path).await?;

        if let Some(broken_db) = broken_db
            && broken_db != db_full_path
        {
            println!("Removing broken database at {}", broken_db.display());

            if let Err(reason) = tokio::fs::remove_dir_all(broken_db).await {
                println!("Failed to remove broken database: {reason}");
            }
        }

        db.base_path = db_full_path;

        Ok(db)
    }

    pub async fn get_latest_variant(
        variant: &str,
        db_path: &Path,
    ) -> Result<Option<PathBuf>, BoxError> {
        Ok(Self::list_versions(variant, db_path)
            .await?
            .into_iter()
            .max())
    }

    /// Lists the `{variant}_*` database directories in `db_path`
    async fn list_versions(variant: &str, db_path: &Path) -> Result<Vec<PathBuf>, BoxError> {
        let prefix = format!("{variant}_");
        let mut entries = tokio::fs::read_dir(db_path).await?;
        let mut db_versions: Vec<PathBuf> = Vec::new();

        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_dir()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(&prefix))
            {
                db_versions.push(entry.path())
            }
        }

        Ok(db_versions)
    }

    /// Removes every database directory of `variant` except `active_db`.
    ///
    /// Opt-in (`DB_REMOVE_OLD_VERSIONS`) and only called once `active_db` is loaded: leftovers
    /// of failed updates otherwise pile up until the disk is full. Failures are logged, they
    /// must not take the service down.
    async fn remove_other_versions(variant: &str, base_path: &Path, active_db: &Path) {
        let versions = match Self::list_versions(variant, base_path).await {
            Ok(versions) => versions,
            Err(reason) => {
                println!("Failed to look for old databases: {reason}");
                return;
            }
        };

        for version in versions {
            if version.file_name() == active_db.file_name() {
                continue;
            }

            println!("Removing old database at {}", version.display());

            if let Err(reason) = tokio::fs::remove_dir_all(&version).await {
                println!("Failed to remove old database: {reason}");
            }
        }
    }
}

impl UpdatableDB for MaxmindDB {
    async fn update_db(&self, db_min_age_secs: u64) -> Result<(), BoxError> {
        let stale_db = self.current();

        if stale_db.build_epoch().saturating_add(db_min_age_secs) > current_time_unix() {
            println!("Database is too new to update");
            return Ok(());
        }

        let latest_db =
            match Self::fetch_latest_db(&self.variant, &self.base_path, &self.download, None).await
            {
                Ok(db) => db,
                Err(error) => match error.downcast_ref::<AlreadyDownloaded>() {
                    Some(AlreadyDownloaded) => return Ok(()),
                    None => return Err(error),
                },
            };

        println!(
            "Database updated successfully. {}",
            latest_db.base_path.display()
        );

        let latest_db_path = latest_db.base_path.clone();
        self.db.store(Arc::new(latest_db));

        // Lookups in flight keep the stale database in memory, its files are no longer needed
        if self.remove_old_versions {
            Self::remove_other_versions(&self.variant, &self.base_path, &latest_db_path).await;
        } else {
            println!(
                "Removing stale database at {}",
                stale_db.base_path.display()
            );

            if let Err(reason) = tokio::fs::remove_dir_all(&stale_db.base_path).await {
                println!("Failed to remove stale database {reason:?}");
            }
        }

        Ok(())
    }
}

impl MaxmindDBInner {
    fn load(base_path: &Path, variant: &str) -> Result<Self, MaxMindDbError> {
        let mut path = base_path.join(variant);
        path.set_extension(MAXMIND_EXT);

        println!("Loading database from {}", path.display());
        let reader = Reader::open_readfile(&path)?;

        Ok(Self {
            reader,
            filename: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            base_path: base_path.to_path_buf(),
        })
    }

    /// Reads the database file on a blocking thread
    async fn load_async(base_path: PathBuf, variant: &str) -> Result<Self, BoxError> {
        let variant = variant.to_string();

        Ok(tokio::task::spawn_blocking(move || Self::load(&base_path, &variant)).await??)
    }

    /// Special addresses (private, loopback, ...) are never looked up and are returned as `None`,
    /// just like records without any data for the requested type (e.g. an `isp` lookup on a City
    /// database)
    pub fn lookup<'de, T>(&'de self, ip_addresses: &[IpAddr]) -> HashMap<IpAddr, Option<T>>
    where
        T: Deserialize<'de> + Serialize,
    {
        ip_addresses
            .iter()
            .map(|&ip| {
                if ip.is_special_ip() {
                    return (ip, None);
                }

                let result = self
                    .reader
                    .lookup(ip)
                    .and_then(|lookup_result| lookup_result.decode())
                    .ok()
                    .flatten()
                    .filter(|record| !is_empty_record(record));

                (ip, result)
            })
            .collect()
    }

    pub fn build_epoch(&self) -> u64 {
        self.reader.metadata().build_epoch
    }
}

/// Whether the record serializes to `{}`, which is what a record of another type decodes to.
///
/// Serialization is aborted as soon as a first field shows up, so this costs next to nothing.
fn is_empty_record<T: Serialize>(record: &T) -> bool {
    const EMPTY: &[u8] = b"{}";

    struct EmptyObjectOnly(usize);

    impl io::Write for EmptyObjectOnly {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if !EMPTY[self.0..].starts_with(buf) {
                return Err(io::ErrorKind::InvalidData.into());
            }

            self.0 += buf.len();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut writer = EmptyObjectOnly(0);

    serde_json::to_writer(&mut writer, record).is_ok() && writer.0 == EMPTY.len()
}

fn current_time_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}
