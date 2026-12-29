//! A good access token for each user.
//!
//! The rules for a refresh are in `plan`. Every step is saved before it is
//! taken, so another process can go on after a crash.

mod memory;
mod plan;
mod refresh;
mod turns;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::oid::ObjectId;
use tokio::sync::watch;
use tokio::time::{timeout_at, Instant};
use tradinx_cirrus::{Budget, OAuth, TokenPair};
use tradinx_core::Secret;

use crate::clock::Clock;
use crate::crypto::Sealer;
use crate::random::hash;
use crate::store::{Connection, Marks, SealedTokens, Store, StoreError};
use memory::{FirstTries, Keys};
use plan::{is_good, refresh_at};
use turns::{Turn, Turns};

/// How long a caller waits for a refresh while the old access token is good.
const SHORT_WAIT: Duration = Duration::from_secs(2);
/// The same when it is not.
const LONG_WAIT: Duration = Duration::from_secs(30);
const LONGEST_LIFE: TimeDelta = TimeDelta::days(90);
/// Of an access token for which Cirrus does not say it.
const UNKNOWN_LIFE: TimeDelta = TimeDelta::minutes(5);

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
    /// The hash of the access token that Cirrus did not take, if this is why.
    refused: Option<String>,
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

    /// Waits until it is over. False when that takes longer than this.
    async fn wait_for_end(mut self, end: Instant) -> bool {
        let over = async { while self.outcome.changed().await.is_ok() {} };
        timeout_at(end, over).await.is_ok()
    }
}

/// Part of the seal, so that neither opens in the place of the other.
#[derive(Clone, Copy)]
enum Kind {
    Access,
    Refresh,
}

impl Kind {
    fn of(self, user: &str) -> String {
        match self {
            Kind::Access => format!("access token of {user}"),
            Kind::Refresh => format!("refresh token of {user}"),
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
    /// A login has its turn while it has tokens that are not saved yet.
    turns: Turns,
    first_tries: FirstTries,
    keys: Keys,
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
                turns: Turns::default(),
                first_tries: FirstTries::default(),
                keys: Keys::default(),
            }),
        }
    }

    /// The user's access token. When less than an hour of it is left, it is
    /// refreshed first, but a good one is never held up for long by that. If
    /// Cirrus does not take it, ask `renew`.
    pub async fn get(&self, user: &str) -> Result<Secret, TokenError> {
        let shared = &self.shared;
        let connection = shared.connection(user).await?;
        let tokens = connection.tokens.as_ref();
        let tokens = tokens.ok_or(TokenError::AccessRemoved)?;
        let now = shared.clock.now();
        let access = shared.open(user, &tokens.access, Kind::Access);
        if now <= tokens.refresh_at() {
            return access;
        }
        let running = self.running(user, None);
        if !is_good(tokens.expires_at(), now) {
            return running.wait(LONG_WAIT).await;
        }
        match running.wait(SHORT_WAIT).await {
            Err(TokenError::Unavailable) => access,
            outcome => outcome,
        }
    }

    /// Another access token for one that Cirrus answered with 401: a newer one
    /// if there is one, or else a new one, at most once a minute for each user.
    pub async fn renew(&self, user: &str, refused: &Secret) -> Result<Secret, TokenError> {
        let end = Instant::now() + LONG_WAIT;
        loop {
            let connection = self.shared.connection(user).await?;
            let tokens = connection.tokens.as_ref();
            let tokens = tokens.ok_or(TokenError::AccessRemoved)?;
            if self.shared.open(user, &tokens.access, Kind::Access)? != *refused {
                return self.get(user).await;
            }
            let running = self.running(user, Some(refused));
            if running.refused == Some(hash(refused.expose())) {
                return running.wait(LONG_WAIT).await;
            }
            // It began for another reason. Two at once are not allowed: it may
            // have new tokens that the old refresh token would end.
            if !running.wait_for_end(end).await {
                return Err(TokenError::Unavailable);
            }
        }
    }

    /// The refresh under way, or a new one. It is a task of its own, so it goes
    /// on when the caller goes away: an answer that nobody takes is lost.
    fn running(&self, user: &str, refused: Option<&Secret>) -> Running {
        let all = self.shared.running.lock();
        let mut all = all.unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = all.get(user).filter(|running| !running.is_over()) {
            return running.clone();
        }
        all.retain(|_, running| !running.is_over());
        let (tell, outcome) = watch::channel(None);
        let running = Running {
            since: Instant::now(),
            refused: refused.map(|token| hash(token.expose())),
            outcome,
        };
        all.insert(user.to_string(), running.clone());
        let (shared, user) = (self.shared.clone(), user.to_string());
        tokio::spawn(refresh::run(shared, user, refused.cloned(), tell));
        running
    }

    /// What all calls of this service to Cirrus have in common.
    pub fn budget(&self) -> &Budget {
        self.shared.oauth.budget()
    }

    /// To hold from before a code is exchanged until its tokens are saved.
    pub(crate) async fn login_turn(&self) -> Turn {
        self.shared.turns.login().await
    }

    /// The access of a user as it is saved, with its token. It is not said that
    /// Cirrus still takes it.
    pub(crate) async fn saved(&self, user: &str) -> Result<Option<(ObjectId, Secret)>, StoreError> {
        let connection = self.shared.store.connection(user).await?;
        let saved = connection.and_then(|saved| saved.access.zip(saved.tokens));
        let now = self.shared.clock.now();
        let saved = saved.filter(|(_, tokens)| is_good(tokens.expires_at(), now));
        Ok(saved.and_then(|(access, tokens)| {
            let token = self.shared.open(user, &tokens.access, Kind::Access).ok()?;
            Some((access, token))
        }))
    }

    /// Saves the tokens of a login, in place of any the user had.
    /// `asked_at` is the time before Cirrus was asked for them. `kept` is the access
    /// that goes on with them, if one does. Returns the one of the new session.
    pub(crate) async fn save(
        &self,
        user: &str,
        pair: &TokenPair,
        asked_at: DateTime<Utc>,
        kept: Option<ObjectId>,
    ) -> Result<ObjectId, StoreError> {
        let connection = self.shared.seal(user, pair, asked_at, Marks::default());
        self.shared.store.save_connection(&connection, kept).await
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

    fn open(&self, user: &str, sealed: &str, kind: Kind) -> Outcome {
        let opened = self.sealer.open(sealed, &kind.of(user));
        // Older versions sealed both kinds with the user alone.
        let opened = opened.or_else(|_| self.sealer.open(sealed, user));
        opened.map_err(|error| {
            tracing::error!(user, %error, "saved tokens do not open, was TRADINX_TOKEN_KEY changed?");
            TokenError::Unavailable
        })
    }

    fn seal(
        &self,
        user: &str,
        pair: &TokenPair,
        asked_at: DateTime<Utc>,
        marks: Marks,
    ) -> Connection {
        let lasts = pair.lasts.map(|lasts| {
            let lasts = TimeDelta::from_std(lasts).unwrap_or(LONGEST_LIFE);
            lasts.min(LONGEST_LIFE)
        });
        let lasts = lasts.unwrap_or_else(|| {
            tracing::warn!(user, "tokens without a usable expires_in");
            UNKNOWN_LIFE
        });
        let tokens = SealedTokens::new(
            self.sealer
                .seal(pair.access.expose(), &Kind::Access.of(user)),
            self.sealer
                .seal(pair.refresh.expose(), &Kind::Refresh.of(user)),
            asked_at + lasts,
            refresh_at(asked_at, lasts),
        );
        Connection::new(user, tokens, marks)
    }
}
