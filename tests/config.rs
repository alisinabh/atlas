use atlas_rs::config::{Config, DEFAULT_DB_URL, MaxmindConfig, ProviderConfig};
use std::collections::HashMap;

fn config_from(vars: &[(&str, &str)]) -> Result<Config, String> {
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Config::from_lookup(|key| vars.get(key).cloned())
}

fn maxmind(config: &Config) -> &MaxmindConfig {
    match &config.provider {
        ProviderConfig::Maxmind(maxmind) => maxmind,
    }
}

/// Everything a configuration holds, the license key included
fn fields(config: &Config) -> String {
    let maxmind = maxmind(config);

    format!("{config:?} {:?}", maxmind.license_key)
}

#[test]
fn test_defaults() {
    let config = config_from(&[]).unwrap();
    let maxmind = maxmind(&config);

    assert_eq!(maxmind.variant, "GeoLite2-City");
    assert_eq!(config.db_path, "/opt/atlas/db");
    assert!(!config.db_remove_old_versions);
    assert_eq!(config.update_interval, 86400);
    assert_eq!(config.host, "0.0.0.0");
    assert_eq!(config.port, 8080);
    assert!(!config.swagger_ui_enabled);
    assert_eq!(config.lookup_cache_max_age, 3600);
    assert_eq!(maxmind.url_template, DEFAULT_DB_URL);
    assert!(!maxmind.allow_http);
    assert_eq!(maxmind.account_id, None);
    assert_eq!(maxmind.license_key, None);
}

#[test]
fn test_maxmind_is_the_default_provider() {
    for vars in [
        vec![],
        vec![
            ("MAXMIND_DB_VARIANT", "GeoLite2-ASN"),
            (
                "MAXMIND_DB_DOWNLOAD_URL",
                "http://mirror.internal/{VARIANT}",
            ),
            ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "true"),
            ("MAXMIND_ACCOUNT_ID", "42"),
            ("MAXMIND_LICENSE_KEY", "key"),
            ("DB_PATH", "/tmp/db"),
            ("PORT", "9000"),
        ],
    ] {
        let implicit = config_from(&vars).unwrap();
        let explicit = config_from(&[vars.as_slice(), &[("DB_PROVIDER", "maxmind")]].concat());

        assert_eq!(fields(&implicit), fields(&explicit.unwrap()));
    }
}

#[test]
fn test_rejects_unknown_provider() {
    for provider in ["ip2location", "MaxMind", "maxmind ", ""] {
        let err = config_from(&[("DB_PROVIDER", provider)]).err().unwrap();

        assert_eq!(
            err,
            format!("Invalid DB_PROVIDER value: {provider:?}, expected \"maxmind\"")
        );
    }
}

/// The first invalid variable is reported: the provider, then its own settings, then the rest
#[test]
fn test_error_precedence() {
    const INVALID_ALLOW_HTTP: (&str, &str) = ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "yes");
    const INVALID_URL: (&str, &str) = ("MAXMIND_DB_DOWNLOAD_URL", "ftp://mirror/{VARIANT}");
    const INVALID_PORT: (&str, &str) = ("PORT", "http");

    for (vars, reported) in [
        (vec![("DB_PROVIDER", "x"), INVALID_PORT], "DB_PROVIDER"),
        (vec![("DB_PROVIDER", "x"), INVALID_URL], "DB_PROVIDER"),
        (
            vec![("DB_PROVIDER", "x"), INVALID_ALLOW_HTTP],
            "DB_PROVIDER",
        ),
        (
            vec![INVALID_URL, INVALID_ALLOW_HTTP],
            "MAXMIND_DB_DOWNLOAD_ALLOW_HTTP",
        ),
        (vec![INVALID_PORT, INVALID_URL], "MAXMIND_DB_DOWNLOAD_URL"),
        (
            vec![INVALID_PORT, INVALID_ALLOW_HTTP],
            "MAXMIND_DB_DOWNLOAD_ALLOW_HTTP",
        ),
    ] {
        let err = config_from(&vars).err().unwrap();

        assert!(
            err.starts_with(&format!("Invalid {reported} value: ")),
            "{err}"
        );
    }
}

#[test]
fn test_overrides() {
    let config = config_from(&[
        ("MAXMIND_DB_VARIANT", "GeoLite2-ASN"),
        ("DB_PATH", "/tmp/db"),
        ("DB_REMOVE_OLD_VERSIONS", "true"),
        ("DB_UPDATE_INTERVAL_SECONDS", "60"),
        ("HOST", "127.0.0.1"),
        ("PORT", "9000"),
        ("SWAGGER_UI_ENABLED", "true"),
        ("LOOKUP_CACHE_MAX_AGE_SECONDS", "0"),
        (
            "MAXMIND_DB_DOWNLOAD_URL",
            "https://mirror.example/{VARIANT}.tar.gz",
        ),
        ("MAXMIND_ACCOUNT_ID", "42"),
        ("MAXMIND_LICENSE_KEY", "key"),
    ])
    .unwrap();

    let maxmind = maxmind(&config);

    assert_eq!(maxmind.variant, "GeoLite2-ASN");
    assert_eq!(config.db_path, "/tmp/db");
    assert!(config.db_remove_old_versions);
    assert_eq!(config.update_interval, 60);
    assert_eq!(config.host, "127.0.0.1");
    assert_eq!(config.port, 9000);
    assert!(config.swagger_ui_enabled);
    assert_eq!(config.lookup_cache_max_age, 0);
    assert_eq!(
        maxmind.download_url(),
        "https://mirror.example/GeoLite2-ASN.tar.gz"
    );
    assert_eq!(maxmind.account_id.as_deref(), Some("42"));
    assert_eq!(maxmind.license_key.as_deref(), Some("key"));
}

#[test]
fn test_invalid_values() {
    for (key, value) in [
        ("PORT", "http"),
        ("PORT", "70000"),
        ("DB_UPDATE_INTERVAL_SECONDS", "-1"),
        ("SWAGGER_UI_ENABLED", "yes"),
        ("DB_REMOVE_OLD_VERSIONS", "yes"),
        ("LOOKUP_CACHE_MAX_AGE_SECONDS", "-1"),
        ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "yes"),
    ] {
        let err = config_from(&[(key, value)]).err().unwrap();
        assert!(err.contains(key), "{err}");
    }
}

#[test]
fn test_rejects_insecure_download_url() {
    for url in [
        "http://download.example/{VARIANT}",
        "ftp://download.example/{VARIANT}",
        "not a url",
    ] {
        let err = config_from(&[("MAXMIND_DB_DOWNLOAD_URL", url)])
            .err()
            .unwrap();
        assert!(err.contains("MAXMIND_DB_DOWNLOAD_URL"), "{err}");
    }
}

#[test]
fn test_invalid_download_url_messages() {
    for (url, message) in [
        (
            "http://download.example/{VARIANT}",
            "Invalid MAXMIND_DB_DOWNLOAD_URL value: insecure URL scheme \"http\", \
             use https or set MAXMIND_DB_DOWNLOAD_ALLOW_HTTP=true",
        ),
        (
            "ftp://download.example/{VARIANT}",
            "Invalid MAXMIND_DB_DOWNLOAD_URL value: unsupported URL scheme \"ftp\", use https",
        ),
        (
            "not a url",
            "Invalid MAXMIND_DB_DOWNLOAD_URL value: relative URL without a base",
        ),
    ] {
        for provider in [None, Some(("DB_PROVIDER", "maxmind"))] {
            let vars: Vec<_> = [Some(("MAXMIND_DB_DOWNLOAD_URL", url)), provider]
                .into_iter()
                .flatten()
                .collect();

            assert_eq!(config_from(&vars).err().unwrap(), message);
        }
    }
}

#[test]
fn test_allow_http_lifts_the_https_requirement() {
    let url = (
        "MAXMIND_DB_DOWNLOAD_URL",
        "http://mirror.internal/{VARIANT}",
    );

    assert!(config_from(&[url]).is_err());
    assert!(config_from(&[url, ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "false")]).is_err());

    let config = config_from(&[url, ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "true")]).unwrap();
    assert!(maxmind(&config).allow_http);

    // Other schemes stay rejected
    assert!(
        config_from(&[
            ("MAXMIND_DB_DOWNLOAD_URL", "ftp://mirror.internal/{VARIANT}"),
            ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "true"),
        ])
        .is_err()
    );
}

#[test]
fn test_allows_http_for_loopback() {
    for url in [
        "http://localhost:8000/{VARIANT}",
        "http://127.0.0.1:8000/{VARIANT}",
        "http://[::1]:8000/{VARIANT}",
    ] {
        assert!(
            config_from(&[("MAXMIND_DB_DOWNLOAD_URL", url)]).is_ok(),
            "{url}"
        );
    }
}

#[test]
fn test_debug_redacts_license_key() {
    let maxmind = MaxmindConfig {
        license_key: Some("super-secret".to_string()),
        ..MaxmindConfig::default()
    };

    assert!(!format!("{maxmind:?}").contains("super-secret"));

    let config = config_from(&[("MAXMIND_LICENSE_KEY", "super-secret")]).unwrap();

    assert!(!format!("{config:?}").contains("super-secret"));
}
