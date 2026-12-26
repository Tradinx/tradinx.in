//! When a refresh token may be sent. Only rules, no network and no database.
//!
//! Cirrus takes a refresh token once and gives the same answer again for 30
//! seconds. Shown later it ends the user's whole connection.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_cirrus::OAuthError;

use crate::store::Marks;

/// A token that lasts at least two hours is refreshed when this is left, a
/// shorter one when half of it is over.
const REFRESH_BELOW: TimeDelta = TimeDelta::hours(1);
/// An access token with less time left is not given out: a request on its way
/// would arrive too late.
const LEAST_LEFT: TimeDelta = TimeDelta::seconds(10);
/// How long after the first try the same refresh token may be sent again. The
/// rest of the 30 seconds is for clocks that do not agree.
const RETRY_FOR: TimeDelta = TimeDelta::seconds(15);
/// Nothing leaves this computer later than this after the first try.
const LAST_BYTE: TimeDelta = TimeDelta::seconds(18);
/// How long one try may take.
const TRY_LIMIT: TimeDelta = TimeDelta::seconds(8);
/// For how long others keep away from a try. If it is still not over then, the
/// process that made it is gone.
const TRY_IS_MINE_FOR: TimeDelta = TimeDelta::seconds(10);
/// How often a user's token may be replaced because Cirrus did not take it.
const FORCED_ONCE_IN: TimeDelta = TimeDelta::minutes(1);

const PAUSE: TimeDelta = TimeDelta::seconds(1);
const PAUSE_WITHOUT_CONNECTION: TimeDelta = TimeDelta::seconds(5);
const PAUSE_AFTER_OUR_FAULT: TimeDelta = TimeDelta::minutes(1);
const PAUSE_AFTER_SLOW_DOWN: TimeDelta = TimeDelta::seconds(30);
const LONGEST_PAUSE: TimeDelta = TimeDelta::minutes(5);

/// What is saved about the tokens of a user, and what is known about them now.
#[derive(Clone, Copy)]
pub struct Seen {
    pub expires_at: DateTime<Utc>,
    pub refresh_at: DateTime<Utc>,
    pub marks: Marks,
    /// Cirrus did not take this access token, however good it looks.
    pub is_refused: bool,
    /// The time since the first try, from `age`.
    pub age: Option<TimeDelta>,
    pub now: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Use the access token as it is.
    Use,
    /// Send the refresh token.
    Try(Try),
    /// Somebody else is trying, or the pause between two tries is not over.
    Wait,
    /// There is no good access token and nothing may be sent now.
    GiveUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Try {
    /// Of all the tries for which Cirrus gives the same answer.
    pub first_try_at: DateTime<Utc>,
    /// This is the first of them.
    pub is_first: bool,
    /// There is no good access token left.
    pub is_urgent: bool,
    /// The refresh token may have been sent before, now or long ago.
    is_repeated: bool,
    /// When a token that looked good was last replaced.
    forced_at: Option<DateTime<Utc>>,
}

/// When to refresh a token that Cirrus gave at `asked_at`.
pub fn refresh_at(asked_at: DateTime<Utc>, lasts: TimeDelta) -> DateTime<Utc> {
    asked_at + lasts - REFRESH_BELOW.min(lasts / 2)
}

pub fn is_good(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    expires_at - now > LEAST_LEFT
}

/// The time since the first try. `steady` is the same by a clock that nobody can
/// set, if this process made that try. It can stand still while the computer
/// sleeps, so the longer time counts. None: nobody knows, because the clock was
/// set back.
pub fn age(
    first_try_at: DateTime<Utc>,
    now: DateTime<Utc>,
    steady: Option<Duration>,
) -> Option<TimeDelta> {
    let by_clock = now - first_try_at;
    match steady {
        Some(steady) => TimeDelta::from_std(steady)
            .ok()
            .map(|age| age.max(by_clock)),
        None => (by_clock >= TimeDelta::zero()).then_some(by_clock),
    }
}

/// True while Cirrus surely still gives the same answer.
pub fn may_repeat(age: Option<TimeDelta>) -> bool {
    age.is_some_and(|age| age < RETRY_FOR)
}

pub fn next_step(seen: &Seen) -> Step {
    let (marks, now) = (seen.marks, seen.now);
    if !seen.is_refused && now <= seen.refresh_at {
        return Step::Use;
    }
    let looks_good = is_good(seen.expires_at, now);
    let is_good = looks_good && !seen.is_refused;
    let first = marks.first_try_at();
    let repeatable = first.filter(|_| may_repeat(seen.age));
    // If Cirrus got it, showing it again would end the connection. The access
    // token still works, so there is nothing to win yet.
    if first.is_some() && repeatable.is_none() && is_good {
        return Step::Use;
    }
    let is_forced = looks_good && seen.is_refused;
    let is_paused = marks.next_try_at().is_some_and(|next| next > now);
    let was_forced = is_forced && repeatable.is_none() && is_recent(marks.forced_at(), now);
    // Without a good access token there is nothing left to lose.
    if !is_paused && !was_forced {
        return Step::Try(Try {
            first_try_at: repeatable.unwrap_or(now),
            is_first: repeatable.is_none(),
            is_urgent: !is_good,
            is_repeated: first.is_some(),
            forced_at: is_forced.then_some(now).or(marks.forced_at()),
        });
    }
    match (repeatable, is_good) {
        (Some(_), _) => Step::Wait,
        (None, true) => Step::Use,
        (None, false) => Step::GiveUp,
    }
}

fn is_recent(forced_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    let is_recent = |at| (TimeDelta::zero()..FORCED_ONCE_IN).contains(&(now - at));
    forced_at.is_some_and(is_recent)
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
        let others_wait_until = now + TRY_IS_MINE_FOR;
        Marks::new(Some(self.first_try_at), others_wait_until, self.forced_at)
    }

    /// How long the request may take. None: it is too late to send it.
    pub fn limit(age: Option<TimeDelta>) -> Option<Duration> {
        let limit = (LAST_BYTE - age?).min(TRY_LIMIT).to_std().ok()?;
        (!limit.is_zero()).then_some(limit)
    }

    /// To save after a try without tokens.
    pub fn marks_after(&self, error: &OAuthError, now: DateTime<Utc>) -> Marks {
        // That this request did nothing says nothing about the ones before it.
        let is_unused = !self.is_repeated && did_nothing(error);
        let first_try_at = (!is_unused).then_some(self.first_try_at);
        let next_try_at = now + pause_after(error, is_unused);
        Marks::new(first_try_at, next_try_at, self.forced_at)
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
        // Asking again soon would give the same answer.
        OAuthError::OurFault(_) => PAUSE_AFTER_OUR_FAULT,
        // There are only a few seconds in which it can be repeated.
        _ if !is_unused => PAUSE,
        _ => PAUSE_WITHOUT_CONNECTION,
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
