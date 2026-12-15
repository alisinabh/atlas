use crate::download_utils::validate_download_url;
use std::{env, fmt, str::FromStr};

pub const DEFAULT_DB_URL: &str =
    "https://download.maxmind.com/geoip/databases/{VARIANT}/download?suffix=tar.gz";

/// The variable behind `MaxmindConfig::allow_http`, download errors name it
pub const MAXMIND_ALLOW_HTTP_VAR: &str = "MAXMIND_DB_DOWNLOAD_ALLOW_HTTP";

pub const DEFAULT_IP2LOCATION_DB_URL: &str =
    "https://www.ip2location.com/download?token={TOKEN}&file={CODE}";

pub const DEFAULT_IP2LOCATION_DB_CODE: &str = "DB11LITEMMDB";

/// The variable behind `UrlConfig::allow_http`, download errors name it
pub const URL_ALLOW_HTTP_VAR: &str = "DB_DOWNLOAD_ALLOW_HTTP";

const DB_NAME_MAX_CHARS: usize = 64;

#[derive(Debug, Clone)]
pub struct Config {
    pub provider: ProviderConfig,
    pub db_path: String,
    /// Remove every other version of the database once a database is loaded
    pub db_remove_old_versions: bool,
    pub update_interval: u64,
    pub host: String,
    pub port: u16,
    pub swagger_ui_enabled: bool,
    /// `max-age` of the `Cache-Control` header on lookup responses, `0` disables the header
    pub lookup_cache_max_age: u32,
    /// The port that `/metrics` is served on, `None` unless `METRICS_ENABLED=true`
    pub metrics_port: Option<u16>,
}

/// The provider that `DB_PROVIDER` selects, with the settings only it has
#[derive(Debug, Clone)]
pub enum ProviderConfig {
    Maxmind(MaxmindConfig),
    Ip2Location(Ip2LocationConfig),
    Url(UrlConfig),
}

#[derive(Clone)]
pub struct MaxmindConfig {
    pub variant: String,
    /// Download URL, `{VARIANT}` is replaced by the database variant
    pub url_template: String,
    /// Allows plain `http` download URLs for hosts other than loopback
    pub allow_http: bool,
    pub account_id: Option<String>,
    pub license_key: Option<String>,
}

#[derive(Clone)]
pub struct Ip2LocationConfig {
    /// The package code in upper case, e.g. `DB11LITEMMDB`. It names the database and its version
    /// directories, so it is letters and digits only.
    pub code: String,
    /// Download URL, `{TOKEN}` is replaced by the download token and `{CODE}` by the package code
    pub url_template: String,
    pub token: Option<String>,
}

#[derive(Clone)]
pub struct UrlConfig {
    /// The name the database is installed under, in lower case. It names the version directories
    /// and the database file, so it is letters, digits and hyphens only.
    pub name: String,
    /// Where the database file, or an archive of it, is downloaded from. It may hold a token, so
    /// it is never printed.
    pub url: String,
    /// Allows a plain `http` download URL for hosts other than loopback
    pub allow_http: bool,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| env::var(key).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |key: &str, default: &str| get(key).unwrap_or_else(|| default.to_string());

        let provider = match var("DB_PROVIDER", "maxmind").as_str() {
            "maxmind" => ProviderConfig::Maxmind(MaxmindConfig::from_lookup(&get)?),
            "ip2location" => ProviderConfig::Ip2Location(Ip2LocationConfig::from_lookup(&get)?),
            "url" => ProviderConfig::Url(UrlConfig::from_lookup(&get)?),
            provider => {
                return Err(format!(
                    "Invalid DB_PROVIDER value: {provider:?}, \
                     expected \"maxmind\", \"ip2location\" or \"url\""
                ));
            }
        };

        let port = parse(&get, "PORT", "8080")?;

        Ok(Self {
            provider,
            db_path: var("DB_PATH", "/opt/atlas/db"),
            db_remove_old_versions: parse(&get, "DB_REMOVE_OLD_VERSIONS", "false")?,
            update_interval: parse(&get, "DB_UPDATE_INTERVAL_SECONDS", "86400")?,
            host: var("HOST", "0.0.0.0"),
            port,
            swagger_ui_enabled: parse(&get, "SWAGGER_UI_ENABLED", "false")?,
            lookup_cache_max_age: parse(&get, "LOOKUP_CACHE_MAX_AGE_SECONDS", "3600")?,
            metrics_port: metrics_port(&get, port)?,
        })
    }
}

/// `METRICS_PORT` is only read if metrics are enabled
fn metrics_port(get: &impl Fn(&str) -> Option<String>, port: u16) -> Result<Option<u16>, String> {
    if !parse::<bool>(get, "METRICS_ENABLED", "false")? {
        return Ok(None);
    }

    let metrics_port = parse(get, "METRICS_PORT", "9090")?;

    if metrics_port == port {
        return Err(format!(
            "Invalid METRICS_PORT value: {metrics_port:?}, it must differ from PORT"
        ));
    }

    Ok(Some(metrics_port))
}

fn parse<T: FromStr>(
    get: &impl Fn(&str) -> Option<String>,
    key: &str,
    default: &str,
) -> Result<T, String> {
    let value = get(key).unwrap_or_else(|| default.to_string());

    value
        .parse()
        .map_err(|_| format!("Invalid {key} value: {value:?}"))
}

impl MaxmindConfig {
    fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let default = Self::default();

        let config = Self {
            variant: get("MAXMIND_DB_VARIANT").unwrap_or(default.variant),
            url_template: get("MAXMIND_DB_DOWNLOAD_URL").unwrap_or(default.url_template),
            allow_http: parse(get, MAXMIND_ALLOW_HTTP_VAR, "false")?,
            account_id: get("MAXMIND_ACCOUNT_ID"),
            license_key: get("MAXMIND_LICENSE_KEY"),
        };

        validate_download_url(
            &config.url_template,
            config.allow_http,
            Some(MAXMIND_ALLOW_HTTP_VAR),
        )
        .map_err(|reason| format!("Invalid MAXMIND_DB_DOWNLOAD_URL value: {reason}"))?;

        Ok(config)
    }

    pub fn download_url(&self) -> String {
        self.url_template.replace("{VARIANT}", &self.variant)
    }
}

impl Default for MaxmindConfig {
    fn default() -> Self {
        Self {
            variant: "GeoLite2-City".to_string(),
            url_template: DEFAULT_DB_URL.to_string(),
            allow_http: false,
            account_id: None,
            license_key: None,
        }
    }
}

impl fmt::Debug for MaxmindConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaxmindConfig")
            .field("variant", &self.variant)
            .field("url_template", &self.url_template)
            .field("allow_http", &self.allow_http)
            .field("account_id", &self.account_id)
            .field(
                "license_key",
                &self.license_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl Ip2LocationConfig {
    fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let default = Self::default();

        let code = get("IP2LOCATION_DB_CODE").unwrap_or(default.code);
        validate_package_code(&code)?;

        let config = Self {
            code: normalize_package_code(&code),
            url_template: get("IP2LOCATION_DB_DOWNLOAD_URL").unwrap_or(default.url_template),
            // An empty token is what a compose file passes on for a variable that is not set
            token: get("IP2LOCATION_TOKEN").filter(|token| !token.is_empty()),
        };

        // The token is in the URL, so there is no way to allow plain http for other hosts.
        // The reason never quotes the URL, which may hold a token of its own.
        validate_download_url(&config.url_template, false, None)
            .map_err(|reason| format!("Invalid IP2LOCATION_DB_DOWNLOAD_URL value: {reason}"))?;

        Ok(config)
    }

    /// The download URL of the package for `token`. It holds the token, so it is never printed.
    pub fn download_url(&self, token: &str) -> String {
        self.url_template
            .replace("{TOKEN}", &percent_encode(token))
            .replace("{CODE}", &self.code)
    }
}

/// Whether `code` is a package that can be served. The error names `IP2LOCATION_DB_CODE`.
///
/// A code becomes a directory name and a part of a URL, so it is letters and digits only. Only
/// the MMDB and the BIN packages can be loaded (`DB11LITEMMDB`, `DB11LITEBIN`,
/// `DB11LITEBINIPV6`). A package of another format, which is CSV, is refused before it is
/// downloaded: downloads are limited per account.
pub(crate) fn validate_package_code(code: &str) -> Result<(), String> {
    let normalized = normalize_package_code(code);

    let reason = if code.is_empty() || !code.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        "a package code has letters and digits only"
    } else if !["MMDB", "BIN", "BINIPV6"]
        .iter()
        .any(|format| normalized.ends_with(format))
    {
        "only MMDB and BIN packages can be served, such as DB11LITEMMDB or DB11LITEBIN"
    } else {
        return Ok(());
    };

    Err(format!(
        "Invalid IP2LOCATION_DB_CODE value: {code:?}, {reason}"
    ))
}

/// Package codes are upper case. A file system may or may not tell `db11litemmdb_20240501` from
/// `DB11LITEMMDB_20240501`, so the version directories are only ever named in one way.
pub(crate) fn normalize_package_code(code: &str) -> String {
    code.to_ascii_uppercase()
}

/// Encodes everything but the unreserved characters of RFC 3986, so `value` stays one value
/// wherever it is put into a URL
pub(crate) fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());

    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}

impl Default for Ip2LocationConfig {
    fn default() -> Self {
        Self {
            code: DEFAULT_IP2LOCATION_DB_CODE.to_string(),
            url_template: DEFAULT_IP2LOCATION_DB_URL.to_string(),
            token: None,
        }
    }
}

impl fmt::Debug for Ip2LocationConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The URL of a mirror may hold a token in place of `{TOKEN}`, so only the default is shown
        let url_template = if self.url_template == DEFAULT_IP2LOCATION_DB_URL {
            DEFAULT_IP2LOCATION_DB_URL
        } else {
            "<redacted>"
        };

        f.debug_struct("Ip2LocationConfig")
            .field("code", &self.code)
            .field("url_template", &url_template)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl UrlConfig {
    fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        // An empty value is what a compose file passes on for a variable that is not set
        let required = |key: &str| {
            get(key)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{key} env var not set, DB_PROVIDER=url requires it"))
        };

        let name = required("DB_NAME")?;
        validate_db_name(&name)?;

        let config = Self {
            name: normalize_db_name(&name),
            url: required("DB_DOWNLOAD_URL")?,
            allow_http: parse(
                &|key: &str| get(key).filter(|value| !value.is_empty()),
                URL_ALLOW_HTTP_VAR,
                "false",
            )?,
        };

        // The reason never quotes the URL, which may hold a token
        validate_download_url(&config.url, config.allow_http, Some(URL_ALLOW_HTTP_VAR))
            .map_err(|reason| format!("Invalid DB_DOWNLOAD_URL value: {reason}"))?;

        Ok(config)
    }

    /// The scheme, the host and the port of the URL. Everything else in it may be a token.
    fn printable_url(&self) -> String {
        const REDACTED: &str = "<redacted>";

        let Ok(url) = reqwest::Url::parse(&self.url) else {
            return REDACTED.to_string();
        };

        match (url.scheme(), url.host_str(), url.port()) {
            (scheme @ ("http" | "https"), Some(host), Some(port)) => {
                format!("{scheme}://{host}:{port}/{REDACTED}")
            }
            (scheme @ ("http" | "https"), Some(host), None) => {
                format!("{scheme}://{host}/{REDACTED}")
            }
            _ => REDACTED.to_string(),
        }
    }
}

/// Whether `name` can name a database. The error names `DB_NAME`.
///
/// A name becomes a directory name and a file name. A `_` is not allowed in it, because it ends
/// the name in a version directory: the versions of `a_b` would be taken for versions of `a`.
pub(crate) fn validate_db_name(name: &str) -> Result<(), String> {
    let is_valid = name.len() <= DB_NAME_MAX_CHARS
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');

    if is_valid {
        Ok(())
    } else {
        Err(format!(
            "Invalid DB_NAME value: {name:?}, a database name has at most {DB_NAME_MAX_CHARS} \
             letters, digits and hyphens and starts with a letter or a digit"
        ))
    }
}

/// Database names are lower case, for the reason that package codes are upper case: the version
/// directories are only ever named in one way.
pub(crate) fn normalize_db_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

impl fmt::Debug for UrlConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UrlConfig")
            .field("name", &self.name)
            .field("url", &self.printable_url())
            .field("allow_http", &self.allow_http)
            .finish()
    }
}
