//! A good access token for each user.
//!
//! The rules for a refresh are in `plan`. Every step is saved before it is
//! taken, so another process can go on after a crash.

mod plan;
mod refresh;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::{watch, RwLock, RwLockReadGuard};
use tokio::time::{timeout_at, Instant};
use tradinx_cirrus::{OAuth, TokenPair};
use tradinx_core::Secret;

use crate::clock::Clock;
use crate::crypto::Sealer;
use crate::store::{Connection, SealedTokens, Store, StoreError};
use plan::{is_good, next_step, Step};

/// How long a caller waits for a refresh while the old access token is good.
const SHORT_WAIT: Duration = Duration::from_secs(2);
/// The same when it is not.
const LONG_WAIT: Duration = Duration::from_secs(30);
const LONGEST_LIFE: TimeDelta = TimeDelta::days(90);

type Outcome = Result<Secret, TokenError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenError {
    /// The user must log in again.
    AccessRemoved,
    /// There is no token now. Later there may be one.
    Unavailable,
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenError::AccessRemoved => write!(f, "The access to Cirrus was removed."),
            TokenError::Unavailable => write!(f, "There is no access token at the moment."),
        }
    }
}

impl std::error::Error for TokenError {}

/// A refresh in this process. Everybody who needs it waits for the same one.
#[derive(Clone)]
struct Running {
    since: Instant,
    /// None until something is known.
    outcome: watch::Receiver<Option<Outcome>>,
}

impl Running {
    fn is_over(&self) -> bool {
        // The refresh holds the other end until it is done.
        self.outcome.has_changed().is_err()
    }

    async fn wait(mut self, limit: Duration) -> Outcome {
        let known = self.outcome.wait_for(Option::is_some);
        match timeout_at(self.since + limit, known).await {
            Ok(Ok(outcome)) => outcome.clone().unwrap_or(Err(TokenError::Unavailable)),
            _ => Err(TokenError::Unavailable),
        }
    }
}

struct Shared {
    store: Store,
    sealer: Arc<Sealer>,
    oauth: Arc<OAuth>,
    clock: Clock,
    /// The refresh of each user. At most one per user is under way.
    running: Mutex<HashMap<String, Running>>,
    /// Read by each login while it has tokens that are not saved yet.
    logins: RwLock<()>,
}

/// Gives out access tokens and refreshes them. All copies share their state.
#[derive(Clone)]
pub struct Tokens {
    shared: Arc<Shared>,
}

impl Tokens {
    pub fn new(store: Store, sealer: Arc<Sealer>, oauth: Arc<OAuth>, clock: Clock) -> Self {
        Tokens {
            shared: Arc::new(Shared {
                store,
                sealer,
                oauth,
                clock,
                running: Mutex::default(),
                logins: RwLock::default(),
            }),
        }
    }

    /// The user's access token. When less than an hour of it is left, it is
    /// refreshed first, but a good one is never held up for long by that.
    pub async fn get(&self, user: &str) -> Result<Secret, TokenError> {
        let shared = &self.shared;
        let connection = shared.connection(user).await?;
        let tokens = connection.tokens.as_ref();
        let tokens = tokens.ok_or(TokenError::AccessRemoved)?;
        let now = shared.clock.now();
        let access = shared.open(user, &tokens.access);
        if next_step(tokens.expires_at(), connection.marks, now) == Step::Use {
            return access;
        }
        let running = self.running(user);
        if !is_good(tokens.expires_at(), now) {
            return running.wait(LONG_WAIT).await;
        }
        match running.wait(SHORT_WAIT).await {
            Err(TokenError::Unavailable) => access,
            outcome => outcome,
        }
    }

    /// The refresh under way, or a new one. It is a task of its own, so it goes
    /// on when the caller goes away: an answer that nobody takes is lost.
    fn running(&self, user: &str) -> Running {
        let all = self.shared.running.lock();
        let mut all = all.unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = all.get(user).filter(|running| !running.is_over()) {
            return running.clone();
        }
        all.retain(|_, running| !running.is_over());
        let (tell, outcome) = watch::channel(None);
        let running = Running {
            since: Instant::now(),
            outcome,
        };
        all.insert(user.to_string(), running.clone());
        tokio::spawn(refresh::run(self.shared.clone(), user.to_string(), tell));
        running
    }

    /// To hold from before a code is exchanged until its tokens are saved.
    pub(crate) async fn login_turn(&self) -> RwLockReadGuard<'_, ()> {
        self.shared.logins.read().await
    }

    /// Saves the tokens of a login, in place of any the user had.
    /// `asked_at` is the time before Cirrus was asked for them.
    pub(crate) async fn save(
        &self,
        user: &str,
        pair: &TokenPair,
        asked_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let connection = self.shared.seal(user, pair, asked_at);
        self.shared.store.save_connection(&connection).await
    }
}

impl Shared {
    async fn connection(&self, user: &str) -> Result<Connection, TokenError> {
        match self.store.connection(user).await {
            Ok(connection) => connection.ok_or(TokenError::AccessRemoved),
            Err(error) => {
                tracing::error!(user, %error, "the tokens cannot be read");
                Err(TokenError::Unavailable)
            }
        }
    }

    fn open(&self, user: &str, sealed: &str) -> Outcome {
        self.sealer.open(sealed, user).map_err(|error| {
            tracing::error!(user, %error, "saved tokens do not open, was TRADINX_TOKEN_KEY changed?");
            TokenError::Unavailable
        })
    }

    fn seal(&self, user: &str, pair: &TokenPair, asked_at: DateTime<Utc>) -> Connection {
        let lasts = TimeDelta::from_std(pair.lasts).unwrap_or(LONGEST_LIFE);
        let tokens = SealedTokens::new(
            self.sealer.seal(pair.access.expose(), user),
            self.sealer.seal(pair.refresh.expose(), user),
            asked_at + lasts.min(LONGEST_LIFE),
        );
        Connection::new(user, tokens)
    }
}
