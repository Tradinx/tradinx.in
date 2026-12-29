//! How often one address may start a login, and bring back a code that Cirrus
//! refuses. Each start writes a row before anybody is known, and each refused code
//! counts against all users of this service.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, MutexGuard, PoisonError};

use axum::http::{HeaderMap, HeaderName};
use chrono::{DateTime, Utc};

pub const STARTS_A_MINUTE: u32 = 20;
pub const REFUSED_CODES_A_MINUTE: u32 = 3;
/// Keeps the memory small when somebody has very many addresses. Until the next
/// minute no more addresses are let in, but the known ones are.
const MOST_ADDRESSES: usize = 10_000;
const MINUTE: i64 = 60;
/// How long to wait after a refusal.
pub const WAIT_SECONDS: &str = "60";

#[derive(Default)]
struct Counts {
    minute: i64,
    of: HashMap<IpAddr, u32>,
}

/// Counts in memory, minute by minute, so it never grows for long.
pub struct Limit {
    a_minute: u32,
    counts: Mutex<Counts>,
}

impl Limit {
    pub fn new(a_minute: u32) -> Self {
        Limit {
            a_minute,
            counts: Mutex::default(),
        }
    }

    /// Those of this minute.
    fn counts(&self, now: DateTime<Utc>) -> MutexGuard<'_, Counts> {
        let minute = now.timestamp().div_euclid(MINUTE);
        let counts = self.counts.lock();
        let mut counts = counts.unwrap_or_else(PoisonError::into_inner);
        if counts.minute != minute {
            *counts = Counts {
                minute,
                of: HashMap::new(),
            };
        }
        counts
    }

    /// Says whether one more is allowed, and counts it if so.
    pub fn allows(&self, address: IpAddr, now: DateTime<Utc>) -> bool {
        let mut counts = self.counts(now);
        let is_known = counts.of.contains_key(&address);
        if !is_known && counts.of.len() >= MOST_ADDRESSES {
            return false;
        }
        let count = counts.of.entry(address).or_insert(0);
        let is_allowed = *count < self.a_minute;
        *count += u32::from(is_allowed);
        is_allowed
    }

    /// One that was allowed does not count after all.
    pub fn take_back(&self, address: IpAddr, now: DateTime<Utc>) {
        if let Some(count) = self.counts(now).of.get_mut(&address) {
            *count = count.saturating_sub(1);
        }
    }
}

/// The address to count for: that of the connection, or the one that a proxy on
/// this machine or on a private network named in `header`. Anybody can write a
/// header, so only the one of the settings is read, and only from there.
pub fn address_of(
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    header: Option<&HeaderName>,
) -> IpAddr {
    let unknown = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    let peer = peer.map_or(unknown, |peer| peer.ip().to_canonical());
    let header = header.filter(|_| is_near(peer));
    let named = header.and_then(|header| only_address(headers, header));
    one_customer(named.unwrap_or(peer))
}

/// None when there is more than one, because then nobody knows who wrote which.
fn only_address(headers: &HeaderMap, header: &HeaderName) -> Option<IpAddr> {
    let mut values = headers.get_all(header).iter();
    let (value, None) = (values.next()?, values.next()) else {
        return None;
    };
    let address: IpAddr = value.to_str().ok()?.trim().parse().ok()?;
    Some(address.to_canonical())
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

    /// The counted address for a connection from `peer` with these headers. The
    /// setting names `x-real-ip`.
    fn address(peer: &str, named: &[&str]) -> String {
        let mut headers = HeaderMap::new();
        for value in named {
            headers.append("x-real-ip", value.parse().unwrap());
        }
        let header = HeaderName::from_static("x-real-ip");
        address_of(Some(peer.parse().unwrap()), &headers, Some(&header)).to_string()
    }

    #[test]
    fn only_a_near_proxy_may_name_the_address() {
        let near = [
            "127.0.0.1:1",
            "[::1]:1",
            "172.18.0.2:1",
            "[::ffff:10.0.0.1]:1",
            "[fd00::1]:1",
        ];
        for peer in near {
            assert_eq!(address(peer, &["203.0.113.5"]), "203.0.113.5", "{peer}");
        }
        assert_eq!(address("192.0.2.1:1", &["203.0.113.5"]), "192.0.2.1");
    }

    #[test]
    fn without_the_setting_no_header_is_read() {
        let mut headers = HeaderMap::new();
        for name in ["x-real-ip", "x-forwarded-for", "forwarded"] {
            headers.insert(name, "203.0.113.5".parse().unwrap());
        }
        let peer = Some("127.0.0.1:1".parse().unwrap());
        assert_eq!(address_of(peer, &headers, None).to_string(), "127.0.0.1");
    }

    #[test]
    fn without_one_usable_name_the_proxy_counts() {
        let unusable: [&[&str]; 5] = [
            &[],
            &[""],
            &["unknown"],
            &["198.51.100.1, 203.0.113.5"],
            &["198.51.100.1", "203.0.113.5"],
        ];
        for named in unusable {
            assert_eq!(address("127.0.0.1:1", named), "127.0.0.1", "{named:?}");
        }
    }

    #[test]
    fn ipv6_is_counted_by_its_first_half() {
        let first = address("[::1]:1", &["2001:db8:1:2::1"]);
        assert_eq!(first, address("[2001:db8:1:2:ffff::9]:1", &[]));
        assert_ne!(first, address("[2001:db8:1:3::1]:1", &[]));
    }

    #[test]
    fn very_many_addresses_do_not_fill_the_memory() {
        let limit = Limit::new(STARTS_A_MINUTE);
        let now = DateTime::UNIX_EPOCH;
        let address = |n: usize| IpAddr::V4(u32::try_from(n).unwrap().into());
        for n in 0..MOST_ADDRESSES {
            assert!(limit.allows(address(n), now));
        }

        assert!(!limit.allows(address(MOST_ADDRESSES), now));
        assert!(limit.allows(address(0), now), "a known one goes on");
        assert_eq!(limit.counts.lock().unwrap().of.len(), MOST_ADDRESSES);

        let next = now + chrono::TimeDelta::minutes(1);
        assert!(limit.allows(address(MOST_ADDRESSES), next));
    }
}
