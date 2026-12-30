//! How often somebody may do something in a minute.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};

const MINUTE: i64 = 60;
/// Keeps the memory small when there are very many. Until the next minute no more
/// are let in, but the known ones are.
const MOST_KNOWN: usize = 10_000;

/// Counts in memory, minute by minute, so it never grows for long.
pub struct PerMinute<K> {
    most: u32,
    counts: Mutex<Counts<K>>,
}

struct Counts<K> {
    minute: i64,
    done: HashMap<K, u32>,
}

impl<K: Eq + Hash> PerMinute<K> {
    pub fn new(most: u32) -> Self {
        PerMinute {
            most,
            counts: Mutex::new(Counts {
                minute: 0,
                done: HashMap::new(),
            }),
        }
    }

    /// Counts one more and says whether it is allowed.
    pub fn allows(&self, who: K, now: DateTime<Utc>) -> bool {
        let minute = now.timestamp().div_euclid(MINUTE);
        let counts = self.counts.lock();
        let mut counts = counts.unwrap_or_else(PoisonError::into_inner);
        if counts.minute != minute {
            *counts = Counts {
                minute,
                done: HashMap::new(),
            };
        }
        if !counts.done.contains_key(&who) && counts.done.len() >= MOST_KNOWN {
            return false;
        }
        let done = counts.done.entry(who).or_insert(0);
        *done = done.saturating_add(1);
        *done <= self.most
    }
}

/// How long to wait until the next minute begins.
pub fn seconds_left(now: DateTime<Utc>) -> i64 {
    MINUTE - now.timestamp().rem_euclid(MINUTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn very_many_do_not_fill_the_memory() {
        let now = Utc::now();
        let limit = PerMinute::new(1);
        for who in 0..MOST_KNOWN {
            assert!(limit.allows(who, now));
        }
        assert!(!limit.allows(MOST_KNOWN, now));
        assert!(limit.allows(MOST_KNOWN, now + chrono::TimeDelta::minutes(1)));
    }
}
