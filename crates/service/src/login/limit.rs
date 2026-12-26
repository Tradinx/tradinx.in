//! How often one address may start a login. Each start writes a row before
//! anybody is known.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, PoisonError};

use axum::http::HeaderMap;
use chrono::{DateTime, Utc};

const STARTS_A_MINUTE: u32 = 20;
const MINUTE: i64 = 60;
/// How long to wait after a refusal.
pub const WAIT_SECONDS: &str = "60";

#[derive(Default)]
struct Counts {
    minute: i64,
    starts: HashMap<IpAddr, u32>,
}

/// Counts in memory, minute by minute, so it never grows for long.
#[derive(Default)]
pub struct StartLimit {
    counts: Mutex<Counts>,
}

impl StartLimit {
    /// Counts a start and says whether it is allowed.
    pub fn allows(&self, address: IpAddr, now: DateTime<Utc>) -> bool {
        let minute = now.timestamp().div_euclid(MINUTE);
        let counts = self.counts.lock();
        let mut counts = counts.unwrap_or_else(PoisonError::into_inner);
        if counts.minute != minute {
            *counts = Counts {
                minute,
                starts: HashMap::new(),
            };
        }
        let starts = counts.starts.entry(address).or_insert(0);
        *starts = starts.saturating_add(1);
        *starts <= STARTS_A_MINUTE
    }
}

/// The address to count for. Behind a proxy on this machine or on a private
/// network it is the last one in `X-Forwarded-For`, which that proxy wrote. The
/// ones before it are only what the caller says.
pub fn address_of(peer: Option<SocketAddr>, headers: &HeaderMap) -> IpAddr {
    let unknown = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    let peer = peer.map_or(unknown, |peer| peer.ip().to_canonical());
    let forwarded = headers.get_all("x-forwarded-for").iter().next_back();
    let forwarded = forwarded.and_then(|line| line.to_str().ok());
    let last = forwarded.and_then(|line| line.rsplit(',').next());
    let last = last.and_then(|address| address.trim().parse::<IpAddr>().ok());
    let address = last.filter(|_| is_near(peer)).unwrap_or(peer);
    one_customer(address.to_canonical())
}

fn is_near(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_loopback() || address.is_private(),
        IpAddr::V6(address) => address.is_loopback() || address.is_unique_local(),
    }
}

/// One customer has all the IPv6 addresses with the same first half.
fn one_customer(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(address) => {
            let network = u128::from(address) >> 64 << 64;
            IpAddr::V6(Ipv6Addr::from(network))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(peer: &str, forwarded: Option<&str>) -> String {
        let mut headers = HeaderMap::new();
        if let Some(line) = forwarded {
            headers.insert("x-forwarded-for", line.parse().unwrap());
        }
        address_of(Some(peer.parse().unwrap()), &headers).to_string()
    }

    #[test]
    fn only_a_near_proxy_may_name_the_address() {
        let named = Some("198.51.100.1, 203.0.113.5");
        for near in [
            "127.0.0.1:1",
            "[::1]:1",
            "172.18.0.2:1",
            "[::ffff:10.0.0.1]:1",
        ] {
            assert_eq!(address(near, named), "203.0.113.5", "{near}");
        }
        assert_eq!(address("192.0.2.1:1", named), "192.0.2.1");
    }

    #[test]
    fn without_a_usable_name_the_proxy_counts() {
        for line in [None, Some(""), Some("unknown"), Some("203.0.113.5, x")] {
            assert_eq!(address("127.0.0.1:1", line), "127.0.0.1");
        }
    }

    #[test]
    fn ipv6_is_counted_by_its_first_half() {
        let first = address("[2001:db8:1:2::1]:1", None);
        assert_eq!(first, address("[2001:db8:1:2:ffff::9]:1", None));
        assert_ne!(first, address("[2001:db8:1:3::1]:1", None));
    }
}
