use std::collections::BTreeMap;
use std::path::PathBuf;

use tradinx::config::{Config, ConfigError};

const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn variables() -> BTreeMap<&'static str, String> {
    BTreeMap::from([
        (
            "TRADINX_MONGODB_URI",
            "mongodb://app:db-pass@db.example:27017".to_string(),
        ),
        ("TRADINX_CIRRUS_CLIENT_ID", "client-1".to_string()),
        ("TRADINX_CIRRUS_CLIENT_SECRET", "client-pass".to_string()),
        ("TRADINX_PUBLIC_URL", "http://localhost:8080/".to_string()),
        ("TRADINX_SITE_URL", "https://tradinx.example/".to_string()),
        ("TRADINX_TOKEN_KEY", KEY.to_string()),
    ])
}

fn read(variables: &BTreeMap<&'static str, String>) -> Result<Config, ConfigError> {
    Config::from_lookup(|name| variables.get(name).cloned())
}

fn with(name: &'static str, value: &str) -> BTreeMap<&'static str, String> {
    let mut variables = variables();
    variables.insert(name, value.to_string());
    variables
}

#[test]
fn starting_values_are_used() {
    let config = read(&variables()).unwrap();

    assert_eq!(config.mongodb_db, "tradinx");
    assert_eq!(config.cirrus_api.as_str(), "https://api.cirrus.trade/");
    assert_eq!(config.brokers_url.as_str(), "https://cirrus.trade/manager");
    assert_eq!(config.site_dir, None);
    assert_eq!(config.listen, "127.0.0.1:8080".parse().unwrap());
    assert_eq!(config.cirrus_client_id, "client-1");
    assert_eq!(config.token_key.expose(), KEY);
    assert_eq!(config.client_ip_header, None);
    assert!(config.paper_only);
    assert_eq!(config.control_socket, PathBuf::from("data/control.sock"));
    assert_eq!(config.record_dir, None);
}

/// Only the exact word lets real money in, and a slip of the pen stops the start
/// instead of being read as one of the two.
#[test]
fn only_the_exact_word_allows_real_accounts() {
    let paper_only = |value: &str| read(&with("TRADINX_PAPER_ONLY", value)).map(|it| it.paper_only);
    assert!(!paper_only("false").unwrap());
    for value in ["", "  ", "true"] {
        assert!(paper_only(value).unwrap(), "{value:?}");
    }
    for value in [
        "False", "FALSE", "false ", " false", "0", "no", "fasle", "True",
    ] {
        let error = paper_only(value).unwrap_err();
        assert_eq!(error, ConfigError::NotTrueOrFalse("TRADINX_PAPER_ONLY"));
        assert!(error.to_string().contains("true or false"));
    }
}

#[test]
fn own_values_win_over_the_starting_ones() {
    let mut variables = with("TRADINX_LISTEN", "0.0.0.0:9000");
    variables.insert("TRADINX_MONGODB_DB", "other".to_string());
    variables.insert("TRADINX_CLIENT_IP_HEADER", "X-Real-IP".to_string());
    variables.insert("TRADINX_CONTROL_SOCKET", "/run/one.sock".to_string());
    variables.insert("TRADINX_RECORD_DIR", "/feeds".to_string());
    variables.insert("TRADINX_CIRRUS_API", "https://broker.example/".to_string());

    let config = read(&variables).unwrap();

    assert_eq!(config.listen, "0.0.0.0:9000".parse().unwrap());
    assert_eq!(config.mongodb_db, "other");
    assert_eq!(config.control_socket, PathBuf::from("/run/one.sock"));
    assert_eq!(config.record_dir, Some(PathBuf::from("/feeds")));
    assert_eq!(config.cirrus_api.as_str(), "https://broker.example/");
    let header = config.client_ip_header.unwrap();
    assert_eq!(header.as_str(), "x-real-ip");
}

/// Behind a proxy all visitors come from one address. One of them could use up the
/// logins of all, so without the header there is no start.
#[test]
fn a_service_that_others_reach_needs_the_header_with_their_address() {
    let publicly = |url: &str, header: &str| {
        let mut variables = with("TRADINX_PUBLIC_URL", url);
        variables.insert("TRADINX_CLIENT_IP_HEADER", header.to_string());
        read(&variables).map(|config| config.client_ip_header.is_some())
    };
    for url in ["https://api.tradinx.example/", "http://192.0.2.7:8080/"] {
        for unset in ["", "  "] {
            let error = publicly(url, unset).unwrap_err();
            assert_eq!(error, ConfigError::NoClientIpHeader);
            let text = error.to_string();
            assert!(text.contains("TRADINX_CLIENT_IP_HEADER"), "{text}");
            assert!(text.contains("TRADINX_PUBLIC_URL"), "{text}");
        }
        assert_eq!(publicly(url, "CF-Connecting-IP"), Ok(true));
    }
    for url in [
        "http://127.0.0.1:8080/",
        "http://[::1]/",
        "https://localhost/",
    ] {
        assert_eq!(publicly(url, ""), Ok(false), "{url}");
    }
}

#[test]
fn missing_variable_is_named() {
    for name in variables().into_keys() {
        let mut missing = variables();
        missing.remove(name);

        for variables in [missing, with(name, ""), with(name, "  ")] {
            let error = read(&variables).unwrap_err();
            assert_eq!(error, ConfigError::Missing(name));
            assert!(error.to_string().contains(name));
        }
    }
}

#[test]
fn a_bad_value_is_named_but_not_shown() {
    let cases = [
        ("TRADINX_MONGODB_URI", "postgres://app:hunter2@db"),
        ("TRADINX_CIRRUS_API", "hunter2"),
        ("TRADINX_PUBLIC_URL", "https://app:hunter2@tradinx.example/"),
        ("TRADINX_SITE_URL", "file:///hunter2"),
        ("TRADINX_BROKERS_URL", "javascript:hunter2"),
        ("TRADINX_TOKEN_KEY", "hunter2"),
        ("TRADINX_LISTEN", "hunter2"),
        ("TRADINX_CLIENT_IP_HEADER", "hunter2 and more"),
    ];

    for (name, value) in cases {
        let error = read(&with(name, value)).unwrap_err();
        assert_eq!(error, ConfigError::Bad(name));
        let printed = format!("{error} {error:?}");
        assert!(printed.contains(name) && !printed.contains("hunter2"));
    }
}

#[test]
fn printed_settings_show_no_secret() {
    let printed = format!("{:?}", read(&variables()).unwrap());

    for secret in ["db-pass", "client-pass", KEY] {
        assert!(!printed.contains(secret));
    }
    assert!(printed.contains("client-1"));
}
