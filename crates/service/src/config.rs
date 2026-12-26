//! Settings from environment variables.

use std::net::SocketAddr;
use std::{env, fmt};

use axum::http::HeaderName;
use tradinx_core::Secret;
use url::Url;

use crate::crypto::Sealer;

const DEFAULT_MONGODB_DB: &str = "tradinx";
const DEFAULT_CIRRUS_API: &str = "https://api.cirrus.trade/";
const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

#[derive(Clone, Debug)]
pub struct Config {
    pub mongodb_uri: Secret,
    pub mongodb_db: String,
    pub cirrus_api: Url,
    pub cirrus_client_id: String,
    pub cirrus_client_secret: Secret,
    pub public_url: Url,
    pub site_url: Url,
    /// 64 hex characters, for `Sealer::from_hex`.
    pub token_key: Secret,
    pub listen: SocketAddr,
    /// The header that the proxy in front always sets to the address of the
    /// client.
    pub client_ip_header: Option<HeaderName>,
}

impl Config {
    pub fn from_env() -> Result<Config, ConfigError> {
        Config::from_lookup(|name| env::var(name).ok())
    }

    /// Reads the settings from any source. An empty value counts as missing.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
        let read = |name| lookup(name).filter(|value| !value.trim().is_empty());
        let required = |name| read(name).ok_or(ConfigError::Missing(name));
        let or_default = |name, default: &str| read(name).unwrap_or_else(|| default.to_string());
        let mongodb_uri = "TRADINX_MONGODB_URI";
        let cirrus_api = "TRADINX_CIRRUS_API";
        let public_url = "TRADINX_PUBLIC_URL";
        let site_url = "TRADINX_SITE_URL";
        let token_key = "TRADINX_TOKEN_KEY";
        let listen = "TRADINX_LISTEN";
        let client_ip_header = "TRADINX_CLIENT_IP_HEADER";
        Ok(Config {
            mongodb_uri: checked(mongodb_uri, required(mongodb_uri)?, is_mongodb_uri)?,
            mongodb_db: or_default("TRADINX_MONGODB_DB", DEFAULT_MONGODB_DB),
            cirrus_api: web_address(cirrus_api, &or_default(cirrus_api, DEFAULT_CIRRUS_API))?,
            cirrus_client_id: required("TRADINX_CIRRUS_CLIENT_ID")?,
            cirrus_client_secret: Secret::new(required("TRADINX_CIRRUS_CLIENT_SECRET")?),
            public_url: web_address(public_url, &required(public_url)?)?,
            site_url: web_address(site_url, &required(site_url)?)?,
            token_key: checked(token_key, required(token_key)?, is_token_key)?,
            listen: or_default(listen, DEFAULT_LISTEN)
                .parse()
                .map_err(|_| ConfigError::Bad(listen))?,
            client_ip_header: read(client_ip_header)
                .map(|name| name.parse())
                .transpose()
                .map_err(|_| ConfigError::Bad(client_ip_header))?,
        })
    }
}

fn checked(
    name: &'static str,
    value: String,
    is_valid: fn(&str) -> bool,
) -> Result<Secret, ConfigError> {
    if is_valid(&value) {
        Ok(Secret::new(value))
    } else {
        Err(ConfigError::Bad(name))
    }
}

fn is_mongodb_uri(value: &str) -> bool {
    value.starts_with("mongodb://") || value.starts_with("mongodb+srv://")
}

fn is_token_key(value: &str) -> bool {
    Sealer::from_hex(value).is_ok()
}

/// An http or https address. One with a password in it is refused, because
/// these addresses are printed.
fn web_address(name: &'static str, value: &str) -> Result<Url, ConfigError> {
    let url = Url::parse(value).map_err(|_| ConfigError::Bad(name))?;
    let is_web = matches!(url.scheme(), "http" | "https");
    let has_login = !url.username().is_empty() || url.password().is_some();
    if is_web && !has_login {
        Ok(url)
    } else {
        Err(ConfigError::Bad(name))
    }
}

/// Names the variable and never shows its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    Bad(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(name) => write!(f, "{name} is not set."),
            ConfigError::Bad(name) => write!(f, "The value of {name} is not valid."),
        }
    }
}

impl std::error::Error for ConfigError {}
