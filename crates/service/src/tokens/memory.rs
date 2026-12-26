//! What this process remembers about its tries. All times are of the steady
//! clock.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};

/// Wrong keys are the same for all users, so only one of them tries again.
const PAUSE_AFTER_WRONG_KEYS: Duration = Duration::from_secs(60);

struct FirstTry {
    /// As it is saved, to know which one is meant.
    saved_as: DateTime<Utc>,
    at: Duration,
}

/// When this process began to send the refresh token of each user. One entry
/// per user, so it does not grow with time.
#[derive(Default)]
pub struct FirstTries(Mutex<HashMap<String, FirstTry>>);

impl FirstTries {
    pub fn begin(&self, user: &str, saved_as: DateTime<Utc>, now: Duration) {
        let first = FirstTry { saved_as, at: now };
        locked(&self.0).insert(user.to_string(), first);
    }

    /// None when another process made this first try.
    pub fn since(&self, user: &str, saved_as: DateTime<Utc>, now: Duration) -> Option<Duration> {
        let all = locked(&self.0);
        let first = all.get(user).filter(|first| first.saved_as == saved_as);
        first.map(|first| now.saturating_sub(first.at))
    }
}

/// Whether Cirrus takes the keys of this app. Holds the time of the next try
/// while it does not.
#[derive(Default)]
pub struct Keys(Mutex<Option<Duration>>);

impl Keys {
    /// While the keys are wrong only one caller a minute gets true.
    pub fn may_try(&self, now: Duration) -> bool {
        let mut next = locked(&self.0);
        match *next {
            None => true,
            Some(at) if at > now => false,
            Some(_) => {
                *next = Some(now + PAUSE_AFTER_WRONG_KEYS);
                true
            }
        }
    }

    /// The one who was allowed to try got an answer, or none.
    pub fn tried(&self, now: Duration, are_wrong: bool) {
        *locked(&self.0) = are_wrong.then_some(now + PAUSE_AFTER_WRONG_KEYS);
    }

    /// The one who was allowed to try did not send anything, so the next may.
    pub fn not_tried(&self, now: Duration) {
        let mut next = locked(&self.0);
        *next = next.map(|_| now);
    }
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn with_wrong_keys_one_caller_a_minute_may_try() {
        let keys = Keys::default();
        assert!(keys.may_try(at(0)) && keys.may_try(at(0)));
        keys.tried(at(1), true);

        assert!(!keys.may_try(at(60)));
        assert!(keys.may_try(at(61)));
        assert!(!keys.may_try(at(61)), "the first one has no answer yet");
        keys.not_tried(at(62));
        assert!(keys.may_try(at(62)), "the first one did not ask");

        keys.tried(at(63), false);
        assert!(keys.may_try(at(63)) && keys.may_try(at(63)));
        keys.not_tried(at(64));
        assert!(keys.may_try(at(64)) && keys.may_try(at(64)));
    }

    #[test]
    fn only_the_own_first_try_is_known() {
        let tries = FirstTries::default();
        let saved_as = DateTime::UNIX_EPOCH;
        tries.begin("user-a", saved_as, at(5));

        assert_eq!(tries.since("user-a", saved_as, at(9)), Some(at(4)));
        assert_eq!(tries.since("user-b", saved_as, at(9)), None);
        let other = saved_as + chrono::TimeDelta::milliseconds(1);
        assert_eq!(tries.since("user-a", other, at(9)), None);
    }
}
