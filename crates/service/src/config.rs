//! Settings from environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::{env, fmt};

use axum::http::HeaderName;
use tradinx_core::Secret;
use url::Url;

use crate::crypto::Sealer;
use crate::login::is_this_machine;

const DEFAULT_MONGODB_DB: &str = "tradinx";
const DEFAULT_CIRRUS_API: &str = "https://api.cirrus.trade/";
/// Where the user adds broker accounts and logs in to them.
const DEFAULT_BROKERS_URL: &str = "https://cirrus.trade/manager";
const DEFAULT_LISTEN: &str = "127.0.0.1:8080";
const DEFAULT_CONTROL_SOCKET: &str = "data/control.sock";

#[derive(Clone, Debug)]
pub struct Config {
    pub mongodb_uri: Secret,
    pub mongodb_db: String,
    pub cirrus_api: Url,
    pub cirrus_client_id: String,
    pub cirrus_client_secret: Secret,
    pub public_url: Url,
    pub site_url: Url,
    /// The folder of the built site, when the service has its own pages.
    pub site_dir: Option<PathBuf>,
    /// The page of Cirrus to which the site sends a user for broker accounts.
    pub brokers_url: Url,
    /// 64 hex characters, for `Sealer::from_hex`.
    pub token_key: Secret,
    pub listen: SocketAddr,
    /// The header that the proxy in front always sets to the address of the
    /// client.
    pub client_ip_header: Option<HeaderName>,
    /// Copies go to paper accounts only.
    pub paper_only: bool,
    /// Where the commands reach the running service.
    pub control_socket: PathBuf,
    /// Where the messages of the live feed are written down, if they are.
    pub record_dir: Option<PathBuf>,
}

impl Config {
    pub fn from_env() -> Result<Config, ConfigError> {
        Config::from_lookup(variable)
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
        let brokers_url = "TRADINX_BROKERS_URL";
        let token_key = "TRADINX_TOKEN_KEY";
        let mongodb_uri = checked(mongodb_uri, required(mongodb_uri)?, is_mongodb_uri)?;
        let public_url = web_address(public_url, &required(public_url)?)?;
        Ok(Config {
            mongodb_uri,
            mongodb_db: or_default("TRADINX_MONGODB_DB", DEFAULT_MONGODB_DB),
            cirrus_api: web_address(cirrus_api, &or_default(cirrus_api, DEFAULT_CIRRUS_API))?,
            cirrus_client_id: required("TRADINX_CIRRUS_CLIENT_ID")?,
            cirrus_client_secret: Secret::new(required("TRADINX_CIRRUS_CLIENT_SECRET")?),
            site_url: web_address(site_url, &required(site_url)?)?,
            site_dir: read("TRADINX_SITE_DIR").map(PathBuf::from),
            brokers_url: web_address(brokers_url, &or_default(brokers_url, DEFAULT_BROKERS_URL))?,
            token_key: checked(token_key, required(token_key)?, is_token_key)?,
            listen: listen(&lookup)?,
            client_ip_header: client_ip_header(&lookup, &public_url)?,
            public_url,
            paper_only: is_paper_only("TRADINX_PAPER_ONLY", &lookup)?,
            control_socket: control_socket(&lookup),
            record_dir: read("TRADINX_RECORD_DIR").map(PathBuf::from),
        })
    }
}

/// The value of an environment variable. One that is no text is still a value,
/// so it is not taken for a missing one.
pub fn variable(name: &str) -> Option<String> {
    env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// All that a command needs to know to reach the running service.
pub fn control_socket(lookup: impl Fn(&str) -> Option<String>) -> PathBuf {
    let path = lookup("TRADINX_CONTROL_SOCKET").filter(|value| !value.trim().is_empty());
    path.map_or_else(|| PathBuf::from(DEFAULT_CONTROL_SOCKET), PathBuf::from)
}

/// The address of the web server.
pub fn listen(lookup: impl Fn(&str) -> Option<String>) -> Result<SocketAddr, ConfigError> {
    let name = "TRADINX_LISTEN";
    let address = lookup(name).filter(|value| !value.trim().is_empty());
    let address = address.unwrap_or_else(|| DEFAULT_LISTEN.to_string());
    address.parse().map_err(|_| ConfigError::Bad(name))
}

/// Behind a proxy all visitors come from its address. Whoever has a service that
/// others reach must say where theirs is.
fn client_ip_header(
    lookup: impl Fn(&str) -> Option<String>,
    public_url: &Url,
) -> Result<Option<HeaderName>, ConfigError> {
    let name = "TRADINX_CLIENT_IP_HEADER";
    match lookup(name).filter(|value| !value.trim().is_empty()) {
        Some(header) => {
            let header = header.parse().map_err(|_| ConfigError::Bad(name))?;
            Ok(Some(header))
        }
        None if is_this_machine(public_url) => Ok(None),
        None => Err(ConfigError::NoClientIpHeader),
    }
}

/// Real accounts need the exact word `false`. Without a value they are kept out,
/// and a value that is not understood is an error.
fn is_paper_only(
    name: &'static str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<bool, ConfigError> {
    match lookup(name).as_deref() {
        Some("false") => Ok(false),
        None | Some("true") => Ok(true),
        Some(value) if value.trim().is_empty() => Ok(true),
        Some(_) => Err(ConfigError::NotTrueOrFalse(name)),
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
    NotTrueOrFalse(&'static str),
    NoClientIpHeader,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(name) => write!(f, "{name} is not set."),
            ConfigError::Bad(name) => write!(f, "The value of {name} is not valid."),
            ConfigError::NotTrueOrFalse(name) => {
                write!(f, "The value of {name} must be exactly true or false.")
            }
            ConfigError::NoClientIpHeader => write!(
                f,
                "TRADINX_CLIENT_IP_HEADER is not set, but TRADINX_PUBLIC_URL is not this \
                 computer. Then one visitor could use up the logins of all. Name the header in \
                 which the proxy in front sends the address of each visitor: CF-Connecting-IP \
                 behind a Cloudflare Tunnel."
            ),
        }
    }
}

impl std::error::Error for ConfigError {}
