//! One refresh of one user, from the first look to the saved pair.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::{watch, RwLockWriteGuard};
use tradinx_cirrus::{OAuthError, TokenPair};
use tradinx_core::Secret;

use super::plan::{is_good, may_repeat, next_step, Step, Try};
use super::{Outcome, Shared, TokenError};
use crate::store::{Connection, StoreError};

/// How often to look whether another process has the new pair.
const LOOK_EVERY: Duration = Duration::from_millis(250);
const SAVE_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// How long new tokens are kept in memory while they cannot be saved. Cirrus
/// gives them only once, so losing them would end the connection.
const SAVE_FOR: TimeDelta = TimeDelta::hours(1);

type Tell = watch::Sender<Option<Outcome>>;

/// Runs to its end whatever the callers do, and tells them the outcome.
pub(super) async fn run(shared: Arc<Shared>, user: String, tell: Tell) {
    let refresh = Refresh {
        shared: &shared,
        user: &user,
        tell: &tell,
    };
    let outcome = refresh.until_known().await;
    tell.send_replace(Some(outcome));
}

struct Refresh<'a> {
    shared: &'a Shared,
    user: &'a str,
    tell: &'a Tell,
}

/// What one call of `run` has done so far.
#[derive(Default)]
struct Progress<'a> {
    /// The first try of the series that this call takes part in.
    series: Option<DateTime<Utc>>,
    /// While it is held, no login can get new tokens.
    turn: Option<RwLockWriteGuard<'a, ()>>,
}

/// An answer, and what was saved when it was asked for.
struct Answer {
    result: Result<TokenPair, OAuthError>,
    marked: Connection,
    asked_at: DateTime<Utc>,
}

impl<'a> Refresh<'a> {
    async fn until_known(&self) -> Outcome {
        // Addresses first: without them nothing can be sent, so nothing is
        // marked as sent.
        if let Err(error) = self.shared.oauth.prepare().await {
            tracing::warn!(user = self.user, %error, "Cirrus gives no token address");
            return self.what_there_is().await;
        }
        let mut progress = Progress::default();
        loop {
            match self.next(&mut progress).await {
                Ok(Some(outcome)) => return outcome,
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(user = self.user, %error, "a refresh cannot be saved or read");
                    // A lost answer must be asked for again in time, so it is
                    // not left to the next caller.
                    let series = progress.series;
                    if !series.is_some_and(|first| may_repeat(first, self.now())) {
                        return Err(TokenError::Unavailable);
                    }
                    self.shared.clock.pause(SAVE_AGAIN_AFTER).await;
                }
            }
        }
    }

    fn now(&self) -> DateTime<Utc> {
        self.shared.clock.now()
    }

    /// The saved access token, if it is good.
    async fn what_there_is(&self) -> Outcome {
        let connection = self.shared.connection(self.user).await?;
        let tokens = connection.tokens.ok_or(TokenError::AccessRemoved)?;
        if !is_good(tokens.expires_at(), self.now()) {
            return Err(TokenError::Unavailable);
        }
        self.shared.open(self.user, &tokens.access)
    }

    /// Reads what is saved and takes one step. None: look again.
    async fn next(&self, progress: &mut Progress<'a>) -> Result<Option<Outcome>, StoreError> {
        let connection = self.shared.store.connection(self.user).await?;
        let tokens = connection.as_ref().and_then(|seen| seen.tokens.as_ref());
        let (Some(connection), Some(tokens)) = (&connection, tokens) else {
            return Ok(Some(Err(TokenError::AccessRemoved)));
        };
        match next_step(tokens.expires_at(), connection.marks, self.now()) {
            Step::Use => Ok(Some(self.shared.open(self.user, &tokens.access))),
            Step::GiveUp => Ok(Some(Err(TokenError::Unavailable))),
            Step::Wait => {
                progress.turn = None;
                self.shared.clock.pause(LOOK_EVERY).await;
                Ok(None)
            }
            // One series is enough for one call.
            Step::Try(this) if progress.series.is_some_and(|at| at != this.first_try_at) => {
                Ok(Some(Err(TokenError::Unavailable)))
            }
            Step::Try(this) if this.must_wait_for_logins() && progress.turn.is_none() => {
                // Then look again: the login may have brought new tokens.
                progress.turn = Some(self.shared.logins.write().await);
                Ok(None)
            }
            Step::Try(this) => {
                let Ok(refresh) = self.shared.open(self.user, &tokens.refresh) else {
                    return Ok(Some(Err(TokenError::Unavailable)));
                };
                let before = progress.series.replace(this.first_try_at);
                let answer = self.ask(connection, &refresh, &this).await;
                progress.turn = None;
                match answer? {
                    Some(answer) => self.settle(answer, &this).await,
                    None => {
                        progress.series = before;
                        Ok(None)
                    }
                }
            }
        }
    }

    /// None when nothing was sent, because another process was faster or
    /// because it was too late.
    async fn ask(
        &self,
        seen: &Connection,
        refresh: &Secret,
        this: &Try,
    ) -> Result<Option<Answer>, StoreError> {
        let marks = this.marks(self.now());
        if !self.shared.store.change_marks(seen, marks).await? {
            return Ok(None);
        }
        // Asked again, because saving took time.
        let asked_at = self.now();
        let Some(limit) = this.limit(asked_at) else {
            return Ok(None);
        };
        let result = self.shared.oauth.refresh(refresh, limit).await;
        let marked = Connection {
            marks,
            ..seen.clone()
        };
        Ok(Some(Answer {
            result,
            marked,
            asked_at,
        }))
    }

    async fn settle(&self, answer: Answer, this: &Try) -> Result<Option<Outcome>, StoreError> {
        let Answer {
            result,
            marked,
            asked_at,
        } = answer;
        match result {
            Ok(pair) => Ok(self.keep(&marked, this, &pair, asked_at).await),
            Err(OAuthError::Ended) => self.remove(&marked).await,
            Err(error) => {
                self.log(&error);
                let marks = this.marks_after(&error, self.now());
                self.shared.store.change_marks(&marked, marks).await?;
                Ok(None)
            }
        }
    }

    fn log(&self, error: &OAuthError) {
        let user = self.user;
        match error {
            OAuthError::OurFault(code) => tracing::error!(
                user,
                code,
                "Cirrus refuses this app: check TRADINX_CIRRUS_CLIENT_ID and \
                 TRADINX_CIRRUS_CLIENT_SECRET. Tokens are kept but cannot be refreshed."
            ),
            error => tracing::warn!(user, %error, "a refresh did not work"),
        }
    }

    async fn remove(&self, marked: &Connection) -> Result<Option<Outcome>, StoreError> {
        if !self.shared.store.remove_tokens(marked).await? {
            // The user has logged in again in the meantime.
            return Ok(None);
        }
        tracing::warn!(user = self.user, "the access to Cirrus was removed");
        Ok(Some(Err(TokenError::AccessRemoved)))
    }

    /// Saves the new pair, and only then gives out its access token.
    async fn keep(
        &self,
        old: &Connection,
        this: &Try,
        pair: &TokenPair,
        asked_at: DateTime<Utc>,
    ) -> Option<Outcome> {
        let new = self.shared.seal(self.user, pair, asked_at);
        loop {
            match self.save(old, &new, &pair.access).await {
                Ok(outcome) => return outcome,
                Err(error) => {
                    tracing::error!(user = self.user, %error, "new tokens cannot be saved");
                }
            }
            let now = self.now();
            if now - asked_at > SAVE_FOR {
                return Some(Err(TokenError::Unavailable));
            }
            if !may_repeat(this.first_try_at, now) {
                // Nobody waits longer, but this goes on.
                self.tell.send_replace(Some(Err(TokenError::Unavailable)));
            }
            self.shared.clock.pause(SAVE_AGAIN_AFTER).await;
        }
    }

    /// None when other tokens were saved in the meantime.
    async fn save(
        &self,
        old: &Connection,
        new: &Connection,
        access: &Secret,
    ) -> Result<Option<Outcome>, StoreError> {
        let store = &self.shared.store;
        if store.replace_connection(old.pair, new).await? {
            return Ok(Some(Ok(access.clone())));
        }
        // An earlier write without an answer may have arrived after all.
        let saved = store.connection(self.user).await?;
        let is_saved = saved.is_some_and(|saved| saved.pair == new.pair);
        Ok(is_saved.then(|| Ok(access.clone())))
    }
}
