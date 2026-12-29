//! Cookies that scripts cannot read and other sites cannot set.

use axum::http::{header, HeaderMap};
use chrono::TimeDelta;
use tradinx_core::Secret;

use crate::random::is_secret;

pub struct Cookie {
    name: String,
    attributes: &'static str,
    lasts: TimeDelta,
}

impl Cookie {
    pub fn new(name: &str, lasts: TimeDelta, is_secure: bool) -> Self {
        // With `__Host-` a browser takes it only from this host itself, over
        // HTTPS. Without that another host of the same domain could set it.
        let (prefix, attributes) = if is_secure {
            ("__Host-", "HttpOnly; Secure; SameSite=Lax; Path=/")
        } else {
            ("", "HttpOnly; SameSite=Lax; Path=/")
        };
        Cookie {
            name: format!("{prefix}{name}"),
            attributes,
            lasts,
        }
    }

    pub fn set(&self, value: &Secret) -> String {
        self.line(value.expose(), self.lasts.num_seconds())
    }

    /// Makes the browser forget it.
    pub fn unset(&self) -> String {
        self.line("", 0)
    }

    fn line(&self, value: &str, seconds: i64) -> String {
        let Cookie {
            name, attributes, ..
        } = self;
        format!("{name}={value}; {attributes}; Max-Age={seconds}")
    }

    /// None also for a value that this service cannot have given out.
    pub fn read<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let lines = headers.get_all(header::COOKIE).iter();
        let pairs = lines
            .filter_map(|line| line.to_str().ok())
            .flat_map(|line| line.split(';'))
            .filter_map(|pair| pair.trim().split_once('='));
        let mut own = pairs.filter(|(name, _)| *name == self.name);
        let value = own.next().map(|(_, value)| value);
        value.filter(|value| is_secret(value))
    }
}
