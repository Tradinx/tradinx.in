//! When a refresh token may be sent. Only rules, no network and no database.
//!
//! Cirrus takes a refresh token once and gives the same answer again for 30
//! seconds. Shown later it ends the user's whole connection.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_cirrus::OAuthError;

use crate::store::Marks;

const REFRESH_BELOW: TimeDelta = TimeDelta::hours(1);
/// An access token with less time left is not given out: a request on its way
/// would arrive too late.
const LEAST_LEFT: TimeDelta = TimeDelta::seconds(10);
/// How long after the first try the same refresh token may be sent again.
const RETRY_FOR: TimeDelta = TimeDelta::seconds(25);
/// Nothing leaves this computer later than this after the first try.
const LAST_BYTE: TimeDelta = TimeDelta::seconds(28);
/// How long one try may take.
const TRY_LIMIT: TimeDelta = TimeDelta::seconds(8);
/// For how long others keep away from a try. If it is still not over then, the
/// process that made it is gone.
const TRY_IS_MINE_FOR: TimeDelta = TimeDelta::seconds(10);

const PAUSE: TimeDelta = TimeDelta::seconds(1);
const PAUSE_WITHOUT_CONNECTION: TimeDelta = TimeDelta::seconds(5);
const PAUSE_AFTER_OUR_FAULT: TimeDelta = TimeDelta::minutes(1);
const PAUSE_AFTER_SLOW_DOWN: TimeDelta = TimeDelta::seconds(30);
const LONGEST_PAUSE: TimeDelta = TimeDelta::minutes(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Use the access token as it is.
    Use,
    /// Send the refresh token.
    Try(Try),
    /// Somebody else is trying, or the pause between two tries is not over.
    Wait,
    /// The access token is over and nothing may be sent now.
    GiveUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Try {
    /// Of all the tries for which Cirrus gives the same answer.
    pub first_try_at: DateTime<Utc>,
    /// The refresh token may have been sent before.
    is_repeated: bool,
    /// There is no good access token left.
    is_urgent: bool,
}

pub fn is_good(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    expires_at - now > LEAST_LEFT
}

/// True while Cirrus still gives the same answer. A clock that was set back
/// counts as too late, because then nobody knows.
pub fn may_repeat(first_try_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    (TimeDelta::zero()..RETRY_FOR).contains(&(now - first_try_at))
}

pub fn next_step(expires_at: DateTime<Utc>, marks: Marks, now: DateTime<Utc>) -> Step {
    if expires_at - now >= REFRESH_BELOW {
        return Step::Use;
    }
    let is_good = is_good(expires_at, now);
    let first = marks.first_try_at();
    let repeatable = first.filter(|first| may_repeat(*first, now));
    // If Cirrus got it, showing it again would end the connection. The access
    // token still works, so there is nothing to win yet.
    if first.is_some() && repeatable.is_none() && is_good {
        return Step::Use;
    }
    // Without a good access token there is nothing left to lose.
    if marks.next_try_at().is_none_or(|next| next <= now) {
        return Step::Try(Try {
            first_try_at: repeatable.unwrap_or(now),
            is_repeated: first.is_some(),
            is_urgent: !is_good,
        });
    }
    match (repeatable, is_good) {
        (Some(_), _) => Step::Wait,
        (None, true) => Step::Use,
        (None, false) => Step::GiveUp,
    }
}

impl Try {
    /// A repeated refresh token can end the connection, and with it the tokens
    /// that a login is getting at this moment. While the access token is good
    /// this cannot happen, because then it is repeated only in time.
    pub fn must_wait_for_logins(&self) -> bool {
        self.is_repeated && self.is_urgent
    }

    /// To save before the refresh token is sent.
    pub fn marks(&self, now: DateTime<Utc>) -> Marks {
        Marks::new(Some(self.first_try_at), now + TRY_IS_MINE_FOR)
    }

    /// How long the request may take. None: it is too late to send it.
    pub fn limit(&self, now: DateTime<Utc>) -> Option<Duration> {
        let left = self.first_try_at + LAST_BYTE - now;
        let limit = left.min(TRY_LIMIT).to_std().ok()?;
        (!limit.is_zero()).then_some(limit)
    }

    /// To save after a try without tokens.
    pub fn marks_after(&self, error: &OAuthError, now: DateTime<Utc>) -> Marks {
        // That this request did nothing says nothing about the ones before it.
        let is_unused = !self.is_repeated && did_nothing(error);
        let first_try_at = (!is_unused).then_some(self.first_try_at);
        Marks::new(first_try_at, now + pause_after(error, is_unused))
    }
}

/// Is it certain that Cirrus did not use the refresh token?
fn did_nothing(error: &OAuthError) -> bool {
    match error {
        OAuthError::NotSent(_) | OAuthError::OurFault(_) | OAuthError::SlowDown { .. } => true,
        OAuthError::NoAnswer(_) | OAuthError::Ended => false,
    }
}

fn pause_after(error: &OAuthError, is_unused: bool) -> TimeDelta {
    match error {
        OAuthError::SlowDown { wait } => wait
            .and_then(|wait| TimeDelta::from_std(wait).ok())
            .unwrap_or(PAUSE_AFTER_SLOW_DOWN)
            .clamp(PAUSE, LONGEST_PAUSE),
        // There are only a few seconds in which it can be repeated.
        _ if !is_unused => PAUSE,
        OAuthError::OurFault(_) => PAUSE_AFTER_OUR_FAULT,
        _ => PAUSE_WITHOUT_CONNECTION,
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
