use crate::{
    BoxError,
    db_refresher::UpdatableDB,
    download_utils::AlreadyDownloaded,
    engine::Engine,
    source::{Fetched, ServerNotReached, Source},
};
use arc_swap::ArcSwap;
use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// Downloads are extracted and verified here before being moved next to the other databases
const STAGING_DIR: &str = ".staging";

#[derive(Debug)]
pub struct Database {
    db: ArcSwap<LoadedDatabase>,
    source: Source,
    base_path: PathBuf,
    remove_old_versions: bool,
    /// When the source was last asked for a database, see `Source::min_fetch_interval_secs`.
    /// After a restart it is what the source kept of it, see `Source::last_fetch_age`.
    last_fetch_attempt: Mutex<Option<FetchAttempt>>,
}

/// A time at which the source was asked for a database
#[derive(Debug, Clone, Copy)]
struct FetchAttempt {
    /// When it was noted here
    noted_at: Instant,
    /// How long ago the source had been asked by then: no time, unless it was asked before a
    /// restart
    age: Duration,
}

impl FetchAttempt {
    fn now() -> Self {
        Self::aged(Duration::ZERO)
    }

    fn aged(age: Duration) -> Self {
        Self {
            noted_at: Instant::now(),
            age,
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        now.duration_since(self.noted_at).saturating_add(self.age)
    }
}

#[derive(Debug)]
pub struct LoadedDatabase {
    pub engine: Engine,
    pub filename: String,
    pub base_path: PathBuf,
}

impl Database {
    pub async fn init(
        source: Source,
        base_path: &str,
        remove_old_versions: bool,
    ) -> Result<Self, BoxError> {
        let base_path = PathBuf::from(base_path);
        tokio::fs::create_dir_all(&base_path).await?;

        // Startup fetches whenever there is nothing to serve. What it fetched counts as an
        // attempt, so the first update does not download the same archive again. So does what
        // the source says it asked for before the restart.
        let last_fetch_attempt;

        let inner_db = match Self::latest_version(source.name(), &base_path).await? {
            Some(db_path) => {
                match LoadedDatabase::load_async(db_path.clone(), source.db_file(&db_path)).await {
                    Ok(db) => {
                        last_fetch_attempt = source
                            .last_fetch_age(&db_path)
                            .await
                            .map(FetchAttempt::aged);
                        db
                    }
                    Err(load_error) => {
                        println!(
                            "Failed to load database at {}: {load_error}. Fetching a replacement...",
                            db_path.display()
                        );
                        last_fetch_attempt = Some(FetchAttempt::now());
                        // The broken database is only removed once its replacement is in place
                        Self::fetch_latest_db(&source, &base_path, Some(&db_path))
                            .await
                            .and_then(|db| db.ok_or_else(|| AlreadyDownloaded.into()))
                            .map_err(|fetch_error| {
                                format!(
                                    "Failed to load database at {}: {load_error}. \
                                     Fetching a replacement failed too: {fetch_error}",
                                    db_path.display()
                                )
                            })?
                    }
                }
            }
            None => {
                println!("No database found! Fetching latest from upstream...");
                last_fetch_attempt = Some(FetchAttempt::now());
                // Nothing is loaded, so a database that is said to be installed is of no use
                Self::fetch_latest_db(&source, &base_path, None)
                    .await?
                    .ok_or(AlreadyDownloaded)?
            }
        };

        if remove_old_versions {
            Self::remove_other_versions(source.name(), &base_path, &inner_db.base_path).await;
        }

        Ok(Self {
            db: ArcSwap::from_pointee(inner_db),
            source,
            base_path,
            remove_old_versions,
            last_fetch_attempt: Mutex::new(last_fetch_attempt),
        })
    }

    /// Notes that the source is asked for a database now and returns the attempt that was
    /// noted before, unless the source was asked less than `Source::min_fetch_interval_secs`
    /// ago. Then the time that is left is returned.
    fn begin_fetch_attempt(&self) -> Result<Option<FetchAttempt>, Duration> {
        let min_interval = Duration::from_secs(self.source.min_fetch_interval_secs());
        let mut last_attempt = self
            .last_fetch_attempt
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();

        if let Some(last_attempt) = *last_attempt
            && let Some(left) = min_interval.checked_sub(last_attempt.elapsed(now))
            && !left.is_zero()
        {
            return Err(left);
        }

        Ok(last_attempt.replace(FetchAttempt::now()))
    }

    /// Takes back what `begin_fetch_attempt` noted: the source was not asked after all
    fn cancel_fetch_attempt(&self, attempt_before: Option<FetchAttempt>) {
        *self
            .last_fetch_attempt
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = attempt_before;
    }

    /// The name of the database, the prefix of its version directories: `{name}_{version}`
    pub fn name(&self) -> &str {
        self.source.name()
    }

    /// The value of `DB_PROVIDER` that the database comes from
    pub fn provider(&self) -> &'static str {
        self.source.provider()
    }

    /// The `host:port` that the database is downloaded from, for `DB_PROVIDER=url` only
    pub fn server(&self) -> Option<&str> {
        self.source.server()
    }

    /// Returns the currently active database. Lookups keep working on it even if it gets swapped.
    pub fn current(&self) -> Arc<LoadedDatabase> {
        self.db.load_full()
    }

    /// Downloads, verifies and installs the latest database.
    ///
    /// `broken_db` is an unusable database directory to replace. It is left untouched unless the
    /// download succeeds. Without it, `None` is returned if the latest database is already
    /// installed.
    async fn fetch_latest_db(
        source: &Source,
        base_path: &Path,
        broken_db: Option<&Path>,
    ) -> Result<Option<LoadedDatabase>, BoxError> {
        let staging_path = base_path.join(STAGING_DIR);

        if tokio::fs::try_exists(&staging_path).await? {
            tokio::fs::remove_dir_all(&staging_path).await?;
        }
        tokio::fs::create_dir(&staging_path).await?;

        let result = Self::fetch_into_staging(source, base_path, &staging_path, broken_db).await;

        if let Err(reason) = tokio::fs::remove_dir_all(&staging_path).await {
            println!("Failed to clean up {}: {reason}", staging_path.display());
        }

        result
    }

    async fn fetch_into_staging(
        source: &Source,
        base_path: &Path,
        staging_path: &Path,
        broken_db: Option<&Path>,
    ) -> Result<Option<LoadedDatabase>, BoxError> {
        let fetched = source
            .fetch(
                staging_path,
                // The latest database may carry the same name as the broken one, download it anyway
                broken_db.is_none().then_some(base_path),
            )
            .await?;

        match fetched {
            Some(fetched) => {
                Self::install(source, base_path, staging_path, fetched, broken_db).await
            }
            None => Ok(None),
        }
    }

    /// Verifies a fetched database and moves its version directory out of the staging directory.
    ///
    /// Returns `None` if that version is already installed and no broken database is replaced.
    async fn install(
        source: &Source,
        base_path: &Path,
        staging_path: &Path,
        fetched: Fetched,
        broken_db: Option<&Path>,
    ) -> Result<Option<LoadedDatabase>, BoxError> {
        // The source chose this name, and what it is joined onto gets renamed and removed
        if !is_version_dir_name(&fetched.version_dir, source.name()) {
            return Err(format!("Invalid version directory {:?}", fetched.version_dir).into());
        }

        let staged_db_path = staging_path.join(&fetched.version_dir);
        let expected_db_file = source.db_file(&staged_db_path);

        // Otherwise the file verified here is not the one that is loaded after a restart
        if fetched.db_file != expected_db_file {
            return Err(format!(
                "Unexpected database file {}, its version directory is loaded from {}",
                fetched.db_file.display(),
                expected_db_file.display()
            )
            .into());
        }

        let db_full_path = base_path.join(&fetched.version_dir);

        let is_installed = version_dir_exists(base_path, &fetched.version_dir).await?;

        // A source may only know the version once it is downloaded
        if broken_db.is_none() && is_installed {
            return Ok(None);
        }

        // Make sure the database is usable before it replaces anything
        let mut db = LoadedDatabase::load_async(staged_db_path.clone(), fetched.db_file).await?;

        // Only reachable while replacing a broken database, see above
        if broken_db.is_some() && is_installed {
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

        Ok(Some(db))
    }

    pub async fn latest_version(name: &str, db_path: &Path) -> Result<Option<PathBuf>, BoxError> {
        Ok(Self::list_versions(name, db_path).await?.into_iter().max())
    }

    /// Lists the `{name}_*` database directories in `db_path`
    async fn list_versions(name: &str, db_path: &Path) -> Result<Vec<PathBuf>, BoxError> {
        let prefix = format!("{name}_");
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

    /// Removes every database directory of `name` except `active_db`.
    ///
    /// Opt-in (`DB_REMOVE_OLD_VERSIONS`) and only called once `active_db` is loaded: leftovers
    /// of failed updates otherwise pile up until the disk is full. Failures are logged, they
    /// must not take the service down.
    async fn remove_other_versions(name: &str, base_path: &Path, active_db: &Path) {
        let versions = match Self::list_versions(name, base_path).await {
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

impl UpdatableDB for Database {
    async fn update_db(&self, db_min_age_secs: u64) -> Result<Option<Duration>, BoxError> {
        let stale_db = self.current();

        // The update interval, or more if the source knows that nothing newer can be out yet
        let min_age_secs = db_min_age_secs.max(self.source.min_age_secs());

        if stale_db.build_epoch().saturating_add(min_age_secs) > current_time_unix() {
            println!("Database is too new to update");
            return Ok(None);
        }

        // An attempt that failed counts too, so the retry of the updater waits as well
        let attempt_before = match self.begin_fetch_attempt() {
            Ok(attempt_before) => attempt_before,
            Err(left) => {
                println!(
                    "Database was checked less than {}s ago, the next check is allowed in {}s",
                    self.source.min_fetch_interval_secs(),
                    left.as_secs().max(1)
                );

                return Ok(self.source.updates_when_fetch_is_allowed().then_some(left));
            }
        };

        let latest_db = Self::fetch_latest_db(&self.source, &self.base_path, None)
            .await
            .inspect_err(|error| {
                // Unless the server was not asked at all: the retry of the updater asks it
                if error.is::<ServerNotReached>() {
                    self.cancel_fetch_attempt(attempt_before);
                }
            })?;

        let Some(latest_db) = latest_db else {
            return Ok(None);
        };

        println!(
            "Database updated successfully. {}",
            latest_db.base_path.display()
        );

        let latest_db_path = latest_db.base_path.clone();
        self.db.store(Arc::new(latest_db));

        // Lookups in flight keep the stale database in memory, its files are no longer needed.
        // If its directory was gone, the same version may have been installed again: it stays.
        if self.remove_old_versions {
            Self::remove_other_versions(self.name(), &self.base_path, &latest_db_path).await;
        } else if stale_db.base_path != latest_db_path {
            println!(
                "Removing stale database at {}",
                stale_db.base_path.display()
            );

            if let Err(reason) = tokio::fs::remove_dir_all(&stale_db.base_path).await {
                println!("Failed to remove stale database: {reason}");
            }
        }

        Ok(None)
    }
}

impl LoadedDatabase {
    /// Loads the database file `path` of the version directory `base_path`
    fn load(base_path: PathBuf, path: &Path) -> Result<Self, BoxError> {
        println!("Loading database from {}", path.display());
        let engine = Engine::open(path)?;

        Ok(Self {
            engine,
            filename: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            base_path,
        })
    }

    /// Reads the database file on a blocking thread
    async fn load_async(base_path: PathBuf, path: PathBuf) -> Result<Self, BoxError> {
        tokio::task::spawn_blocking(move || Self::load(base_path, &path)).await?
    }

    pub fn build_epoch(&self) -> u64 {
        self.engine.build_epoch()
    }
}

/// Whether `name` is a version directory of the database `db_name`: `{db_name}_{version}` as one
/// plain directory name, so a path it is joined onto stays its parent
fn is_version_dir_name(name: &str, db_name: &str) -> bool {
    let mut components = Path::new(name).components();
    let is_plain_name = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(component)), None) if component == name
    );
    let version = name
        .strip_prefix(db_name)
        .and_then(|rest| rest.strip_prefix('_'));

    is_plain_name && version.is_some_and(|version| !version.is_empty())
}

/// Whether `base_path` holds the version directory `version_dir`, under that very name.
///
/// A filesystem that ignores case also finds the directory of another database whose name is
/// written in other case (`GeoIP2-City_20240108` for `geoip2-city_20240108`). That one is not
/// the version that is asked for, and it is not to be taken for it or replaced by it: an error.
pub(crate) async fn version_dir_exists(
    base_path: &Path,
    version_dir: &str,
) -> Result<bool, BoxError> {
    if !tokio::fs::try_exists(base_path.join(version_dir)).await? {
        return Ok(false);
    }

    let mut names = Vec::new();
    let mut entries = tokio::fs::read_dir(base_path).await?;

    while let Some(entry) = entries.next_entry().await? {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }

    match name_in_other_case(names.iter().map(String::as_str), version_dir) {
        Some(existing) => Err(format!(
            "{} holds {existing:?}, which is the database directory {version_dir:?} in other \
             upper and lower case and the same directory on this filesystem. Remove it or choose \
             another database name.",
            base_path.display()
        )
        .into()),
        None => Ok(true),
    }
}

/// The one of `names` that is `name` in other ASCII upper and lower case, unless `name` itself
/// is among them
fn name_in_other_case<'a>(names: impl IntoIterator<Item = &'a str>, name: &str) -> Option<&'a str> {
    let mut other_case = None;

    for existing in names {
        if existing == name {
            return None;
        }
        if existing.eq_ignore_ascii_case(name) {
            other_case = Some(existing);
        }
    }

    other_case
}

fn current_time_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{
        Database, STAGING_DIR, is_version_dir_name, name_in_other_case, version_dir_exists,
    };
    use crate::{
        config::MaxmindConfig,
        source::{Fetched, MaxmindSource, Source},
    };
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    const VARIANT: &str = "GeoIP2-City-Test";
    const STAGED_DIR: &str = "GeoIP2-City-Test_2";

    fn source() -> Source {
        Source::Maxmind(MaxmindSource::new(MaxmindConfig {
            variant: VARIANT.to_string(),
            ..MaxmindConfig::default()
        }))
    }

    /// `root/db` as it is when a source has fetched `{STAGED_DIR}/{staged_file}`, next to things
    /// that must survive whatever the source answers. Returns `root/db` and its staging directory.
    fn fetched_into(root: &Path, staged_file: &str) -> (PathBuf, PathBuf) {
        fetched_as(root, STAGED_DIR, staged_file)
    }

    fn fetched_as(root: &Path, staged_dir: &str, staged_file: &str) -> (PathBuf, PathBuf) {
        let base_path = root.join("db");
        let staging_path = base_path.join(STAGING_DIR);
        let staged_dir = staging_path.join(staged_dir);
        let mmdb = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests-data")
            .join(format!("{VARIANT}_1"))
            .join(format!("{VARIANT}.mmdb"));

        std::fs::create_dir_all(&staged_dir).unwrap();
        std::fs::copy(mmdb, staged_dir.join(staged_file)).unwrap();

        for dir in [root.join("abs"), base_path.join("unrelated")] {
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("keep"), b"not ours").unwrap();
        }
        std::fs::write(root.join("keep"), b"not ours").unwrap();

        (base_path, staging_path)
    }

    fn broken_db(base_path: &Path) -> PathBuf {
        let broken_db = base_path.join(format!("{VARIANT}_1"));
        std::fs::create_dir(&broken_db).unwrap();
        std::fs::write(broken_db.join(format!("{VARIANT}.mmdb")), b"garbage").unwrap();

        broken_db
    }

    /// Every path below `root`, relative to it
    fn tree(root: &Path) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, paths: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                paths.push(path.strip_prefix(root).unwrap().display().to_string());

                if path.is_dir() {
                    walk(&path, root, paths);
                }
            }
        }

        let mut paths = Vec::new();
        walk(root, root, &mut paths);
        paths.sort();

        paths
    }

    #[test]
    fn test_is_version_dir_name() {
        for (name, db_name) in [
            ("GeoLite2-City_20240430", "GeoLite2-City"),
            ("GeoLite2-City_1", "GeoLite2-City"),
            ("GeoLite2-City__", "GeoLite2-City"),
            ("a.b_1.", "a.b"),
            ("_1", ""),
        ] {
            assert!(is_version_dir_name(name, db_name), "{name:?}");
        }

        // Not one plain directory name, whatever the database is called
        for name in [
            "", ".", "..", "/", "/abs", "a/b", "a/", "a/.", "a/..", "./a", "../a", "../..", "a_/b",
            "a_/..", "a_1/",
        ] {
            for db_name in ["a", "", ".", "..", "/", "a/b", "../a"] {
                assert!(!is_version_dir_name(name, db_name), "{name:?} {db_name:?}");
            }
        }

        // Not a version of the database
        for name in [
            "unrelated",
            "lost+found",
            STAGING_DIR,
            "GeoLite2-City",
            "GeoLite2-City_",
            "GeoLite2-City-20240430",
            "GeoLite2-City-Extra_20240430",
            "GeoLite2-Country_20240430",
            "geolite2-city_20240430",
            "_GeoLite2-City_20240430",
            "20240430",
        ] {
            assert!(!is_version_dir_name(name, "GeoLite2-City"), "{name:?}");
        }
    }

    /// A name that leaves `DB_PATH` or the staging directory is refused before anything is
    /// renamed or removed, also while a broken database is replaced
    #[tokio::test]
    async fn test_install_rejects_an_invalid_version_dir() {
        let source = source();

        for replace_broken_db in [false, true] {
            let root = TempDir::new().unwrap();
            let (base_path, staging_path) = fetched_into(root.path(), &format!("{VARIANT}.mmdb"));
            let broken_db = replace_broken_db.then(|| broken_db(&base_path));
            let absolute = root.path().join("abs").display().to_string();
            let before = tree(root.path());

            let escaping = format!("{VARIANT}_/../unrelated");

            for version_dir in [
                "",
                ".",
                "..",
                "../unrelated",
                "sub/dir",
                &absolute,
                &escaping,
                VARIANT,
                "GeoIP2-City-Test_",
                "GeoIP2-City-Test-Extra_2",
            ] {
                let fetched = Fetched {
                    version_dir: version_dir.to_string(),
                    db_file: source.db_file(&staging_path.join(version_dir)),
                };

                let err = Database::install(
                    &source,
                    &base_path,
                    &staging_path,
                    fetched,
                    broken_db.as_deref(),
                )
                .await
                .unwrap_err();

                assert_eq!(
                    err.to_string(),
                    format!("Invalid version directory {version_dir:?}")
                );
                assert_eq!(tree(root.path()), before, "{version_dir:?}");
            }
        }
    }

    /// A database under the name of someone else's directory is not installed over it, which it
    /// would be while a broken database is replaced
    #[tokio::test]
    async fn test_install_rejects_a_version_dir_of_another_name() {
        let source = source();

        for replace_broken_db in [false, true] {
            let root = TempDir::new().unwrap();
            let (base_path, staging_path) =
                fetched_as(root.path(), "unrelated", &format!("{VARIANT}.mmdb"));
            let broken_db = replace_broken_db.then(|| broken_db(&base_path));
            let before = tree(root.path());
            let fetched = Fetched {
                version_dir: "unrelated".to_string(),
                db_file: source.db_file(&staging_path.join("unrelated")),
            };

            let err = Database::install(
                &source,
                &base_path,
                &staging_path,
                fetched,
                broken_db.as_deref(),
            )
            .await
            .unwrap_err();

            assert_eq!(err.to_string(), "Invalid version directory \"unrelated\"");
            assert_eq!(tree(root.path()), before);
        }
    }

    /// The file that is verified is the one a restart loads
    #[tokio::test]
    async fn test_install_rejects_another_database_file() {
        let source = source();
        let root = TempDir::new().unwrap();
        let (base_path, staging_path) = fetched_into(root.path(), "Other.mmdb");
        let before = tree(root.path());
        let fetched = Fetched {
            version_dir: STAGED_DIR.to_string(),
            db_file: staging_path.join(STAGED_DIR).join("Other.mmdb"),
        };

        let err = Database::install(&source, &base_path, &staging_path, fetched, None)
            .await
            .unwrap_err();

        assert!(
            err.to_string().starts_with("Unexpected database file "),
            "{err}"
        );
        assert_eq!(tree(root.path()), before);
    }

    #[tokio::test]
    async fn test_install_moves_the_version_dir() {
        let source = source();
        let root = TempDir::new().unwrap();
        let (base_path, staging_path) = fetched_into(root.path(), &format!("{VARIANT}.mmdb"));
        let fetched = Fetched {
            version_dir: STAGED_DIR.to_string(),
            db_file: source.db_file(&staging_path.join(STAGED_DIR)),
        };

        let db = Database::install(&source, &base_path, &staging_path, fetched, None)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(db.base_path, base_path.join(STAGED_DIR));
        assert!(db.build_epoch() > 0);
        assert_eq!(
            tree(&base_path),
            vec![
                STAGING_DIR.to_string(),
                STAGED_DIR.to_string(),
                format!("{STAGED_DIR}/{VARIANT}.mmdb"),
                "unrelated".to_string(),
                "unrelated/keep".to_string(),
            ]
        );
    }

    /// A version that is installed is only replaced together with a broken database
    #[tokio::test]
    async fn test_install_of_an_installed_version() {
        let source = source();

        for replace_broken_db in [false, true] {
            let root = TempDir::new().unwrap();
            let (base_path, staging_path) = fetched_into(root.path(), &format!("{VARIANT}.mmdb"));
            let installed = base_path.join(STAGED_DIR);
            std::fs::create_dir(&installed).unwrap();
            std::fs::write(installed.join("installed"), b"earlier").unwrap();
            let broken_db = replace_broken_db.then(|| broken_db(&base_path));
            let before = tree(root.path());
            let fetched = Fetched {
                version_dir: STAGED_DIR.to_string(),
                db_file: source.db_file(&staging_path.join(STAGED_DIR)),
            };

            let db = Database::install(
                &source,
                &base_path,
                &staging_path,
                fetched,
                broken_db.as_deref(),
            )
            .await
            .unwrap();

            if replace_broken_db {
                assert_eq!(db.unwrap().base_path, installed);
                assert_eq!(
                    tree(&base_path),
                    vec![
                        STAGING_DIR.to_string(),
                        STAGED_DIR.to_string(),
                        format!("{STAGED_DIR}/{VARIANT}.mmdb"),
                        "unrelated".to_string(),
                        "unrelated/keep".to_string(),
                    ]
                );
            } else {
                assert!(db.is_none());
                assert_eq!(tree(root.path()), before);
            }
        }
    }

    #[test]
    fn test_name_in_other_case() {
        for (names, other_case) in [
            (&[][..], None),
            (&["geo-db_20240108"][..], None),
            (&["Geo-DB_20240108"], Some("Geo-DB_20240108")),
            (&["GEO-DB_20240108", "unrelated"], Some("GEO-DB_20240108")),
            // The name itself is there, whatever else is
            (&["Geo-DB_20240108", "geo-db_20240108"], None),
            (&["geo-db_20240108", "Geo-DB_20240108"], None),
            (&["geo-db_20240107", "geo-db_202401080", "geo-db"], None),
            (&["geo_db_20240108", "ge\u{f6}-db_20240108"], None),
        ] {
            assert_eq!(
                name_in_other_case(names.iter().copied(), "geo-db_20240108"),
                other_case,
                "{names:?}"
            );
        }
    }

    /// Whether the filesystem of `dir` takes names in other case for the same name
    fn ignores_case(dir: &Path) -> bool {
        std::fs::write(dir.join("case-probe"), b"").unwrap();
        let ignores_case = dir.join("CASE-PROBE").exists();
        std::fs::remove_file(dir.join("case-probe")).unwrap();

        ignores_case
    }

    #[tokio::test]
    async fn test_version_dir_exists() {
        let root = TempDir::new().unwrap();
        std::fs::create_dir(root.path().join("Geo-DB_20240108")).unwrap();
        std::fs::create_dir(root.path().join("other_1")).unwrap();

        let exists = |name: &'static str| {
            let base_path = root.path().to_path_buf();
            async move { version_dir_exists(&base_path, name).await }
        };

        assert!(exists("Geo-DB_20240108").await.unwrap());
        assert!(exists("other_1").await.unwrap());
        assert!(!exists("Geo-DB_20240107").await.unwrap());

        if !ignores_case(root.path()) {
            assert!(!exists("geo-db_20240108").await.unwrap());
            return;
        }

        let message = exists("geo-db_20240108").await.unwrap_err().to_string();

        assert_eq!(
            message,
            format!(
                "{} holds \"Geo-DB_20240108\", which is the database directory \
                 \"geo-db_20240108\" in other upper and lower case and the same directory on this \
                 filesystem. Remove it or choose another database name.",
                root.path().display()
            )
        );
    }

    /// On a filesystem that ignores case, the directory of another database is neither taken
    /// for the fetched version nor replaced by it
    #[tokio::test]
    async fn test_install_refuses_a_version_dir_in_other_case() {
        let source = source();

        for replace_broken_db in [false, true] {
            let root = TempDir::new().unwrap();

            if !ignores_case(root.path()) {
                return;
            }

            let (base_path, staging_path) = fetched_into(root.path(), &format!("{VARIANT}.mmdb"));
            let other_db = base_path.join(STAGED_DIR.to_lowercase());
            std::fs::create_dir(&other_db).unwrap();
            std::fs::write(other_db.join("keep"), b"not ours").unwrap();
            let broken_db = replace_broken_db.then(|| broken_db(&base_path));
            let before = tree(root.path());
            let fetched = Fetched {
                version_dir: STAGED_DIR.to_string(),
                db_file: source.db_file(&staging_path.join(STAGED_DIR)),
            };

            let error = Database::install(
                &source,
                &base_path,
                &staging_path,
                fetched,
                broken_db.as_deref(),
            )
            .await
            .unwrap_err();

            assert!(
                error
                    .to_string()
                    .contains(&format!("holds {:?}", STAGED_DIR.to_lowercase())),
                "{error}"
            );
            assert_eq!(tree(root.path()), before);
        }
    }
}
