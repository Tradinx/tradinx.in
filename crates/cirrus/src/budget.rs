//! Cirrus counts the calls that it refuses, those of all users of this computer
//! together. After 30 in a minute it answers nothing from here any more, exits
//! included. So few users whose access has ended could stop the exits of all.
//!
//! Every call asks here first and says afterwards whether it was refused. A token
//! that was refused is tried once more, by one caller, and then never again. When
//! many calls were refused, what can wait does: reads and logins first, then
//! entries, then new tokens. An exit with a token that nobody has refused always
//! goes.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio::time::{timeout_at, Instant};
use tradinx_core::Secret;

use crate::error::CirrusError;

/// Cirrus counts for 60 seconds. The rest is for the way there.
pub const WINDOW: Duration = Duration::from_secs(65);
/// An exit that has to wait any longer ends, and only the user can go on with it. One that
/// asks too early is told so without a call.
const LONGEST_FOR_EXIT: Duration = Duration::from_secs(60);
/// Of logins alone. Anybody can send made-up codes.
const MOST_LOGINS: usize = 10;
/// Of calls that are refused often, with those under way.
const MOST_DOUBTFUL: usize = 22;
/// How long a call waits for the answer of another one that decides about it.
const LONGEST_TURN: Duration = Duration::from_secs(5);
/// When nobody knows how long it takes.
const A_MOMENT: Duration = Duration::from_secs(1);
/// No access token lasts longer.
const KEPT: Duration = Duration::from_secs(25 * 60 * 60);

type Hash = [u8; 32];

/// What a call is for. It decides who waits first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// The code of a login.
    Login,
    /// What can be read later as well.
    Read,
    Entry,
    /// A refresh token.
    Renewal,
    /// The live feed.
    Stream,
    /// An exit, and what one can depend on.
    Exit,
}

impl Need {
    /// It waits once so many calls were refused.
    fn limit(self) -> usize {
        match self {
            Need::Login => 12,
            Need::Read => 15,
            Need::Entry => 18,
            Need::Renewal => MOST_DOUBTFUL,
            Need::Stream => 26,
            Need::Exit => usize::MAX,
        }
    }

    /// These are refused often, so one under way counts as if it were.
    fn is_doubtful(self) -> bool {
        matches!(self, Need::Login | Need::Renewal)
    }
}

/// Why a call is not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Cirrus has refused this token.
    Refused,
    /// Too many calls were refused. After this long there is room again.
    Later(Duration),
}

impl From<Held> for CirrusError {
    /// What Cirrus itself would answer. Nothing was sent.
    fn from(held: Held) -> Self {
        match held {
            Held::Refused => CirrusError::Unauthorized,
            Held::Later(wait) => CirrusError::Refused {
                status: 429,
                code: "rate_limited".into(),
                message: "TradinX waits, because Cirrus has refused too many calls".into(),
                reason: None,
                retry_after_ms: Some(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX)),
            },
        }
    }
}

/// What is known about a token that was refused.
#[derive(Clone, Copy)]
enum Doubt {
    /// A refusal can be wrong.
    Once,
    /// One caller tries it again now.
    Tried,
    Over,
}

struct Refusal {
    at: Instant,
    is_login: bool,
}

#[derive(Default)]
struct State {
    refusals: VecDeque<Refusal>,
    /// The hashes of tokens that were refused, and when. No token is kept.
    tokens: HashMap<Hash, (Doubt, Instant)>,
    doubtful: usize,
    doubtful_logins: usize,
}

struct Shared {
    /// Before a refused token is tried again.
    repeat_after: Duration,
    state: Mutex<State>,
    changed: Notify,
}

/// All copies are the same one. The whole program should have only one.
#[derive(Clone)]
pub struct Budget {
    shared: Arc<Shared>,
}

impl Default for Budget {
    /// For callers that wait by themselves before they use a refused token again.
    fn default() -> Self {
        Budget::new(Duration::ZERO)
    }
}

impl fmt::Debug for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Budget")
    }
}

enum Look {
    Go(Pass),
    No(Held),
    /// Another call decides about this one.
    Wait,
}

impl Budget {
    /// For `repeat_after` nobody uses a token that was refused.
    pub fn new(repeat_after: Duration) -> Self {
        Budget {
            shared: Arc::new(Shared {
                repeat_after,
                state: Mutex::default(),
                changed: Notify::new(),
            }),
        }
    }

    /// To be asked before each call that Cirrus can refuse. `token` is the access
    /// token that it takes along, if it does.
    pub async fn begin(&self, need: Need, token: Option<&Secret>) -> Result<Pass, Held> {
        let token = token.map(|token| Hash::from(Sha256::digest(token.expose())));
        let end = Instant::now() + LONGEST_TURN;
        loop {
            let mut changed = std::pin::pin!(self.shared.changed.notified());
            // From here on no change is missed.
            changed.as_mut().enable();
            match self.look(need, token) {
                Look::Go(pass) => return Ok(pass),
                Look::No(held) => return Err(held),
                Look::Wait => {}
            }
            if timeout_at(end, changed).await.is_err() {
                return Err(Held::Later(A_MOMENT));
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let state = self.shared.state.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    fn look(&self, need: Need, token: Option<Hash>) -> Look {
        let (now, mut state) = (Instant::now(), self.state());
        state.forget_old(now);
        let doubt = token.and_then(|token| state.tokens.get(&token).copied());
        let is_repeat = match doubt {
            None => false,
            Some((Doubt::Over, _)) => return Look::No(Held::Refused),
            Some((Doubt::Once, at)) if now < at + self.shared.repeat_after => {
                return Look::No(Held::Refused)
            }
            Some((Doubt::Once, _)) => true,
            Some((Doubt::Tried, _)) => return Look::Wait,
        };
        let is_doubtful = is_repeat || need.is_doubtful();
        if let Some(look) = state.has_no_room(need, is_doubtful, now) {
            return look;
        }
        if let Some(doubt) = token.and_then(|token| state.tokens.get_mut(&token)) {
            doubt.0 = Doubt::Tried;
        }
        let pass = Pass {
            budget: self.clone(),
            token,
            is_login: need == Need::Login,
            is_repeat,
            is_doubtful,
        };
        state.doubtful += usize::from(pass.is_doubtful);
        state.doubtful_logins += usize::from(pass.is_login);
        Look::Go(pass)
    }
}

impl State {
    fn forget_old(&mut self, now: Instant) {
        while (self.refusals.front()).is_some_and(|oldest| now >= oldest.at + WINDOW) {
            self.refusals.pop_front();
        }
    }

    /// None when there is room for another call.
    fn has_no_room(&self, need: Need, is_doubtful: bool, now: Instant) -> Option<Look> {
        let all: Vec<_> = self.refusals.iter().map(|refusal| refusal.at).collect();
        let logins = self.refusals.iter().filter(|refusal| refusal.is_login);
        let logins: Vec<_> = logins.map(|refusal| refusal.at).collect();
        let (most, most_logins) = match (is_doubtful, need) {
            (_, Need::Login) => (need.limit(), MOST_LOGINS),
            (true, _) => (need.limit().min(MOST_DOUBTFUL), usize::MAX),
            (false, _) => (need.limit(), usize::MAX),
        };
        let wait = wait_for_room(&all, most, now).max(wait_for_room(&logins, most_logins, now));
        if let Some(wait) = wait {
            let wait = match need {
                Need::Exit => wait.min(LONGEST_FOR_EXIT),
                _ => wait,
            };
            return Some(Look::No(Held::Later(wait)));
        }
        let is_full = is_doubtful && all.len() + self.doubtful >= MOST_DOUBTFUL;
        let has_logins = logins.len() + self.doubtful_logins >= most_logins;
        (is_full || has_logins).then_some(Look::Wait)
    }
}

/// None when fewer than `most` calls were refused.
fn wait_for_room(refused: &[Instant], most: usize, now: Instant) -> Option<Duration> {
    // Once this one is forgotten there are fewer.
    let last = refused[refused.len().checked_sub(most)?..].first()?;
    let wait = (*last + WINDOW).saturating_duration_since(now);
    Some(wait.max(A_MOMENT))
}

/// The leave for one call. When it is dropped, nobody knows what became of the
/// call.
pub struct Pass {
    budget: Budget,
    token: Option<Hash>,
    is_login: bool,
    is_repeat: bool,
    is_doubtful: bool,
}

impl Pass {
    /// Cirrus took the login.
    pub fn taken(&mut self) {
        self.end(|state, token, is_repeat| {
            // An answer from before the refusal says nothing about it.
            if let (Some(token), true) = (token, is_repeat) {
                state.tokens.remove(&token);
            }
        });
    }

    /// Cirrus did not take the login. A stream can still say so after it was taken.
    pub fn refused(&mut self) {
        let (now, is_login) = (Instant::now(), self.is_login);
        self.end(|state, token, is_repeat| {
            state.forget_old(now);
            let at = now;
            state.refusals.push_back(Refusal { at, is_login });
            if state.refusals.len() == Need::Read.limit() {
                tracing::warn!("Cirrus has refused many calls in a minute: reads wait now");
            }
            let Some(token) = token else {
                return;
            };
            state.tokens.retain(|_, (_, at)| now < *at + KEPT);
            match is_repeat {
                true => state.tokens.insert(token, (Doubt::Over, now)),
                false => Some(*state.tokens.entry(token).or_insert((Doubt::Once, now))),
            };
        });
    }

    fn end(&mut self, settle: impl FnOnce(&mut State, Option<Hash>, bool)) {
        let budget = self.budget.clone();
        let mut state = budget.state();
        settle(&mut state, self.token, self.is_repeat);
        state.doubtful -= usize::from(self.is_doubtful);
        state.doubtful_logins -= usize::from(self.is_login && self.is_doubtful);
        (self.is_repeat, self.is_doubtful) = (false, false);
        drop(state);
        budget.shared.changed.notify_waiters();
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        if !self.is_doubtful {
            return;
        }
        self.end(|state, token, is_repeat| {
            if let (Some(token), true) = (token, is_repeat) {
                // Somebody else tries it again.
                let doubt = state.tokens.get_mut(&token);
                doubt.into_iter().for_each(|doubt| doubt.0 = Doubt::Once);
            }
        });
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
