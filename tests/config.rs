use atlas_rs::config::{
    Config, DEFAULT_DB_URL, DEFAULT_IP2LOCATION_DB_URL, Ip2LocationConfig, MaxmindConfig,
    ProviderConfig,
};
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
        provider => panic!("not MaxMind: {provider:?}"),
    }
}

fn ip2location(config: &Config) -> &Ip2LocationConfig {
    match &config.provider {
        ProviderConfig::Ip2Location(ip2location) => ip2location,
        provider => panic!("not IP2Location: {provider:?}"),
    }
}

/// The configuration of `vars` with `DB_PROVIDER=ip2location`
fn ip2location_config_from(vars: &[(&str, &str)]) -> Result<Config, String> {
    config_from(&[vars, &[("DB_PROVIDER", "ip2location")]].concat())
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
    for provider in [
        "url",
        "MaxMind",
        "maxmind ",
        "IP2Location",
        "ip2location ",
        "",
    ] {
        let err = config_from(&[("DB_PROVIDER", provider)]).err().unwrap();

        assert_eq!(
            err,
            format!(
                "Invalid DB_PROVIDER value: {provider:?}, expected \"maxmind\" or \"ip2location\""
            )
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

#[test]
fn test_ip2location_defaults() {
    let config = ip2location_config_from(&[]).unwrap();
    let ip2location = ip2location(&config);

    assert_eq!(ip2location.code, "DB11LITEMMDB");
    assert_eq!(ip2location.url_template, DEFAULT_IP2LOCATION_DB_URL);
    assert_eq!(
        ip2location.url_template,
        "https://www.ip2location.com/download?token={TOKEN}&file={CODE}"
    );
    assert_eq!(ip2location.token, None);
    assert_eq!(
        ip2location.download_url("abc"),
        "https://www.ip2location.com/download?token=abc&file=DB11LITEMMDB"
    );

    // What is not the provider's is as it is for MaxMind
    let maxmind = config_from(&[]).unwrap();

    assert_eq!(config.db_path, maxmind.db_path);
    assert_eq!(
        config.db_remove_old_versions,
        maxmind.db_remove_old_versions
    );
    assert_eq!(config.update_interval, maxmind.update_interval);
    assert_eq!(config.host, maxmind.host);
    assert_eq!(config.port, maxmind.port);
    assert_eq!(config.swagger_ui_enabled, maxmind.swagger_ui_enabled);
    assert_eq!(config.lookup_cache_max_age, maxmind.lookup_cache_max_age);
}

#[test]
fn test_ip2location_overrides() {
    let config = ip2location_config_from(&[
        ("IP2LOCATION_TOKEN", "abc"),
        ("IP2LOCATION_DB_CODE", "DB1LITEMMDB"),
        (
            "IP2LOCATION_DB_DOWNLOAD_URL",
            "https://mirror.example/{CODE}.zip?key={TOKEN}",
        ),
        ("DB_PATH", "/tmp/db"),
        ("PORT", "9000"),
    ])
    .unwrap();
    let ip2location = ip2location(&config);

    assert_eq!(ip2location.code, "DB1LITEMMDB");
    assert_eq!(ip2location.token.as_deref(), Some("abc"));
    assert_eq!(
        ip2location.download_url("abc"),
        "https://mirror.example/DB1LITEMMDB.zip?key=abc"
    );
    assert_eq!(config.db_path, "/tmp/db");
    assert_eq!(config.port, 9000);
}

/// A token stays one query value whatever it holds, and cannot bring a placeholder of its own
#[test]
fn test_ip2location_download_url_encodes_the_token() {
    let config = Ip2LocationConfig::default();

    for (token, encoded) in [
        ("AZaz09-._~", "AZaz09-._~"),
        ("a b", "a%20b"),
        ("a&file=DB26", "a%26file%3DDB26"),
        ("a/b?c#d%e+f", "a%2Fb%3Fc%23d%25e%2Bf"),
        ("{CODE}", "%7BCODE%7D"),
        ("\u{e9}", "%C3%A9"),
        ("", ""),
    ] {
        assert_eq!(
            config.download_url(token),
            format!("https://www.ip2location.com/download?token={encoded}&file=DB11LITEMMDB")
        );
    }
}

/// A variable that is set to nothing is a token that is not set
#[test]
fn test_ip2location_empty_token_is_no_token() {
    let config = ip2location_config_from(&[("IP2LOCATION_TOKEN", "")]).unwrap();

    assert_eq!(ip2location(&config).token, None);
}

/// The code is a directory name and a part of the URL
#[test]
fn test_ip2location_rejects_an_invalid_code() {
    for code in [
        "",
        " ",
        "DB11 LITE",
        "DB11-LITE",
        "DB11_LITE",
        "DB11.LITE",
        "DB11/LITE",
        "DB11\\LITE",
        "../DB11LITEMMDB",
        "/DB11LITEMMDB",
        ".",
        "..",
        "DB11LITEMMDB&token=x",
        "DB11LITEMMDB\n",
        "{TOKEN}",
        "DB\u{ff11}LITE",
    ] {
        let err = ip2location_config_from(&[("IP2LOCATION_DB_CODE", code)])
            .err()
            .unwrap();

        assert_eq!(
            err,
            format!(
                "Invalid IP2LOCATION_DB_CODE value: {code:?}, \
                 a package code has letters and digits only"
            )
        );
    }

    for code in [
        "DB11LITEMMDB",
        "DB1LITEMMDB",
        "DB9LITEMMDB",
        "DB26MMDB",
        "DB11LITEBIN",
        "DB11LITEBINIPV6",
        "DB1LITEBIN",
        "DBASNLITEBIN",
        "DBASNLITEBINIPV6",
        "PX11LITEBIN",
        "PX12LITEBINIPV6",
        "DB26BIN",
        "DB26BINIPV6",
        "PX12BIN",
    ] {
        let config = ip2location_config_from(&[("IP2LOCATION_DB_CODE", code)]).unwrap();

        assert_eq!(ip2location(&config).code, code);
    }
}

/// A file system may not tell two spellings of a version directory apart, so there is one
#[test]
fn test_ip2location_code_is_upper_case() {
    for code in ["db11litemmdb", "Db11LiteMmdb", "DB11LITEMMDB"] {
        let config = ip2location_config_from(&[("IP2LOCATION_DB_CODE", code)]).unwrap();
        let ip2location = ip2location(&config);

        assert_eq!(ip2location.code, "DB11LITEMMDB");
        assert_eq!(
            ip2location.download_url("abc"),
            "https://www.ip2location.com/download?token=abc&file=DB11LITEMMDB"
        );
    }

    for code in ["px11litebinipv6", "Px11LiteBinIpv6", "PX11LITEBINIPV6"] {
        let config = ip2location_config_from(&[("IP2LOCATION_DB_CODE", code)]).unwrap();
        let ip2location = ip2location(&config);

        assert_eq!(ip2location.code, "PX11LITEBINIPV6");
        assert_eq!(
            ip2location.download_url("abc"),
            "https://www.ip2location.com/download?token=abc&file=PX11LITEBINIPV6"
        );
    }
}

/// There is an engine for MMDB and for BIN files. A package of another format, which is CSV,
/// cannot be loaded and is not to be downloaded at every start.
#[test]
fn test_ip2location_rejects_a_code_that_is_not_an_mmdb_or_a_bin_package() {
    for code in [
        "DBASNLITE",
        "DB11LITE",
        "db11lite",
        "DB11LITECSV",
        "DB11LITECSVIPV6",
        "DB11LITEIPV6",
        "DB26",
        "DB26IPV6",
        "PX11LITE",
        "PX11LITECSV",
        "MMDBDB11LITE",
        "BINDB11LITE",
        "DB11LITEBINIPV4",
        "DB11LITEBINARY",
    ] {
        let err = ip2location_config_from(&[("IP2LOCATION_DB_CODE", code)])
            .err()
            .unwrap();

        assert_eq!(
            err,
            format!(
                "Invalid IP2LOCATION_DB_CODE value: {code:?}, \
                 only MMDB and BIN packages can be served, such as DB11LITEMMDB or DB11LITEBIN"
            )
        );
    }
}

/// https only, there is no variable that allows plain http. The message does not quote the URL,
/// which may hold a token.
#[test]
fn test_ip2location_invalid_download_url_messages() {
    for (url, message) in [
        (
            "http://mirror.example/{CODE}?token=s3cret",
            "Invalid IP2LOCATION_DB_DOWNLOAD_URL value: insecure URL scheme \"http\", use https",
        ),
        (
            "ftp://mirror.example/{CODE}?token=s3cret",
            "Invalid IP2LOCATION_DB_DOWNLOAD_URL value: unsupported URL scheme \"ftp\", use https",
        ),
        (
            "s3cret",
            "Invalid IP2LOCATION_DB_DOWNLOAD_URL value: relative URL without a base",
        ),
    ] {
        for allow_http in [None, Some(("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "true"))] {
            let vars: Vec<_> = [Some(("IP2LOCATION_DB_DOWNLOAD_URL", url)), allow_http]
                .into_iter()
                .flatten()
                .collect();

            assert_eq!(ip2location_config_from(&vars).err().unwrap(), message);
        }
    }
}

#[test]
fn test_ip2location_allows_http_for_loopback() {
    for url in [
        "http://localhost:8000/download?token={TOKEN}&file={CODE}",
        "http://127.0.0.1:8000/download?token={TOKEN}&file={CODE}",
        "http://[::1]:8000/{CODE}",
    ] {
        assert!(
            ip2location_config_from(&[("IP2LOCATION_DB_DOWNLOAD_URL", url)]).is_ok(),
            "{url}"
        );
    }
}

/// The variables of the provider that is not selected are neither read nor validated
#[test]
fn test_only_the_selected_provider_is_validated() {
    const INVALID_MAXMIND: [(&str, &str); 2] = [
        ("MAXMIND_DB_DOWNLOAD_ALLOW_HTTP", "yes"),
        ("MAXMIND_DB_DOWNLOAD_URL", "ftp://mirror/{VARIANT}"),
    ];
    const INVALID_IP2LOCATION: [(&str, &str); 2] = [
        ("IP2LOCATION_DB_CODE", "../x"),
        ("IP2LOCATION_DB_DOWNLOAD_URL", "ftp://mirror/{CODE}"),
    ];

    let config = ip2location_config_from(&INVALID_MAXMIND).unwrap();

    assert_eq!(ip2location(&config).code, "DB11LITEMMDB");

    for provider in [None, Some(("DB_PROVIDER", "maxmind"))] {
        let vars: Vec<_> = INVALID_IP2LOCATION.into_iter().chain(provider).collect();
        let config = config_from(&vars).unwrap();

        assert_eq!(fields(&config), fields(&config_from(&[]).unwrap()));
    }

    for var in INVALID_MAXMIND {
        assert!(config_from(&[var]).is_err(), "{var:?}");
    }
    for var in INVALID_IP2LOCATION {
        assert!(ip2location_config_from(&[var]).is_err(), "{var:?}");
    }
}

/// The first invalid variable is reported: the provider, then the code, then the URL, then the
/// rest
#[test]
fn test_ip2location_error_precedence() {
    const INVALID_CODE: (&str, &str) = ("IP2LOCATION_DB_CODE", "a/b");
    const INVALID_URL: (&str, &str) = ("IP2LOCATION_DB_DOWNLOAD_URL", "ftp://mirror/{CODE}");
    const INVALID_PORT: (&str, &str) = ("PORT", "http");

    for (vars, reported) in [
        (
            vec![("DB_PROVIDER", "ip2locatio"), INVALID_CODE],
            "DB_PROVIDER",
        ),
        (
            vec![("DB_PROVIDER", "ip2location"), INVALID_URL, INVALID_CODE],
            "IP2LOCATION_DB_CODE",
        ),
        (
            vec![("DB_PROVIDER", "ip2location"), INVALID_PORT, INVALID_CODE],
            "IP2LOCATION_DB_CODE",
        ),
        (
            vec![("DB_PROVIDER", "ip2location"), INVALID_PORT, INVALID_URL],
            "IP2LOCATION_DB_DOWNLOAD_URL",
        ),
        (vec![("DB_PROVIDER", "ip2location"), INVALID_PORT], "PORT"),
    ] {
        let err = config_from(&vars).err().unwrap();

        assert!(
            err.starts_with(&format!("Invalid {reported} value: ")),
            "{err}"
        );
    }
}

#[test]
fn test_ip2location_debug_redacts_the_token() {
    let ip2location = Ip2LocationConfig {
        token: Some("super-secret".to_string()),
        ..Ip2LocationConfig::default()
    };
    let debug = format!("{ip2location:?}");

    assert!(!debug.contains("super-secret"), "{debug}");
    assert!(debug.contains("DB11LITEMMDB"), "{debug}");
    assert!(debug.contains(DEFAULT_IP2LOCATION_DB_URL), "{debug}");

    // A URL of a mirror may hold the token itself
    let config = ip2location_config_from(&[
        ("IP2LOCATION_TOKEN", "super-secret"),
        (
            "IP2LOCATION_DB_DOWNLOAD_URL",
            "https://mirror.example/other-secret/{CODE}?token=third-secret",
        ),
    ])
    .unwrap();
    let debug = format!("{config:?}");

    assert!(!debug.contains("secret"), "{debug}");
    assert!(debug.contains("DB11LITEMMDB"), "{debug}");
}
