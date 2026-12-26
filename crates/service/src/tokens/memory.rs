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

/// What an answer says about the keys of this app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Right,
    Wrong,
    /// There was no answer, or it says nothing about the keys.
    Unclear,
}

/// The right to try, for one caller. None while there is no pause, when
/// everybody may.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claim(Option<u64>);

struct Pause {
    until: Duration,
    /// The claim of the one caller who may try in it.
    claim: Option<u64>,
}

#[derive(Default)]
struct KeyState {
    /// None while nothing says that the keys are wrong.
    pause: Option<Pause>,
    last_claim: u64,
}

/// Whether Cirrus takes the keys of this app. While it does not, only one
/// caller a minute may ask. Many can be asking when the pause starts, so what
/// comes of those tries must not end it.
#[derive(Default)]
pub struct Keys(Mutex<KeyState>);

impl Keys {
    /// None: not now. `own` is what the caller got before. With it, it may ask
    /// again after a lost answer, for which it has only seconds.
    pub fn may_try(&self, now: Duration, own: Option<Claim>) -> Option<Claim> {
        let mut state = locked(&self.0);
        let Some(pause) = &state.pause else {
            return Some(Claim(None));
        };
        if pause.until > now {
            let is_own = pause.claim.is_some() && own == Some(Claim(pause.claim));
            return own.filter(|_| is_own);
        }
        let claim = Some(state.last_claim + 1);
        *state = KeyState {
            pause: Some(Pause {
                until: now + PAUSE_AFTER_WRONG_KEYS,
                claim,
            }),
            last_claim: state.last_claim + 1,
        };
        Some(Claim(claim))
    }

    /// Somebody who was allowed to try did, and learned this.
    pub fn tried(&self, now: Duration, verdict: Verdict) {
        let mut state = locked(&self.0);
        match verdict {
            Verdict::Right => state.pause = None,
            Verdict::Wrong => {
                state.pause = Some(Pause {
                    until: now + PAUSE_AFTER_WRONG_KEYS,
                    claim: None,
                });
            }
            Verdict::Unclear => {}
        }
    }

    /// The caller with this claim did not send anything, so the next may.
    pub fn not_tried(&self, now: Duration, claim: Claim) {
        let mut state = locked(&self.0);
        let own = state.pause.as_mut();
        let own = own.filter(|pause| pause.claim.is_some() && Claim(pause.claim) == claim);
        if let Some(pause) = own {
            *pause = Pause {
                until: now,
                claim: None,
            };
        }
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
        let may_try = |seconds| keys.may_try(at(seconds), None);
        assert!(may_try(0).is_some() && may_try(0).is_some());
        keys.tried(at(1), Verdict::Wrong);

        assert_eq!(may_try(60), None);
        let first = may_try(61).expect("the minute is over");
        assert_eq!(may_try(61), None, "the first one has no answer yet");
        keys.not_tried(at(62), first);
        assert!(may_try(62).is_some(), "the first one did not ask");

        keys.tried(at(63), Verdict::Right);
        let free = may_try(63).expect("the keys are right");
        assert!(may_try(63).is_some());
        keys.not_tried(at(64), free);
        assert!(may_try(64).is_some() && may_try(64).is_some());
    }

    #[test]
    fn an_older_try_does_not_end_the_pause() {
        let keys = Keys::default();
        let older = keys.may_try(at(0), None).expect("no pause yet");
        keys.tried(at(1), Verdict::Wrong);

        keys.tried(at(2), Verdict::Unclear);
        assert_eq!(keys.may_try(at(3), None), None, "no answer proves nothing");
        keys.not_tried(at(4), older);
        assert_eq!(keys.may_try(at(5), None), None, "it had no claim to undo");
        assert_eq!(keys.may_try(at(60), Some(older)), None);

        // A claim that a newer refusal has replaced, in the same second.
        let claim = keys.may_try(at(61), None).expect("the minute is over");
        keys.tried(at(61), Verdict::Wrong);
        keys.not_tried(at(61), claim);
        assert_eq!(keys.may_try(at(120), Some(claim)), None);
        assert!(keys.may_try(at(121), None).is_some());
    }

    #[test]
    fn who_got_no_answer_may_ask_again_but_nobody_else() {
        let keys = Keys::default();
        keys.tried(at(0), Verdict::Wrong);
        let claim = keys.may_try(at(60), None).expect("the minute is over");

        keys.tried(at(61), Verdict::Unclear);

        assert_eq!(keys.may_try(at(62), None), None);
        assert_eq!(keys.may_try(at(62), Some(claim)), Some(claim));
        assert!(keys.may_try(at(120), None).is_some());
        assert_eq!(keys.may_try(at(120), Some(claim)), None, "it is over");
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
