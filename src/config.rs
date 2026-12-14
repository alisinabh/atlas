use crate::download_utils::validate_download_url;
use std::{env, fmt, str::FromStr};

pub const DEFAULT_DB_URL: &str =
    "https://download.maxmind.com/geoip/databases/{VARIANT}/download?suffix=tar.gz";

/// The variable behind `MaxmindConfig::allow_http`, download errors name it
pub const MAXMIND_ALLOW_HTTP_VAR: &str = "MAXMIND_DB_DOWNLOAD_ALLOW_HTTP";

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
}

/// The provider that `DB_PROVIDER` selects, with the settings only it has
#[derive(Debug, Clone)]
pub enum ProviderConfig {
    Maxmind(MaxmindConfig),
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

impl Config {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| env::var(key).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |key: &str, default: &str| get(key).unwrap_or_else(|| default.to_string());

        let provider = match var("DB_PROVIDER", "maxmind").as_str() {
            "maxmind" => ProviderConfig::Maxmind(MaxmindConfig::from_lookup(&get)?),
            provider => {
                return Err(format!(
                    "Invalid DB_PROVIDER value: {provider:?}, expected \"maxmind\""
                ));
            }
        };

        Ok(Self {
            provider,
            db_path: var("DB_PATH", "/opt/atlas/db"),
            db_remove_old_versions: parse(&get, "DB_REMOVE_OLD_VERSIONS", "false")?,
            update_interval: parse(&get, "DB_UPDATE_INTERVAL_SECONDS", "86400")?,
            host: var("HOST", "0.0.0.0"),
            port: parse(&get, "PORT", "8080")?,
            swagger_ui_enabled: parse(&get, "SWAGGER_UI_ENABLED", "false")?,
            lookup_cache_max_age: parse(&get, "LOOKUP_CACHE_MAX_AGE_SECONDS", "3600")?,
        })
    }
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
            MAXMIND_ALLOW_HTTP_VAR,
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
