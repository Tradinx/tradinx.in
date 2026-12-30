//! One refresh of one user, from the first look to the saved pair.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::watch;
use tradinx_cirrus::{Need, OAuthError, Pass, TokenPair};
use tradinx_core::Secret;

use super::memory::{Claim, Verdict};
use super::plan::{age, is_good, may_repeat, next_step, Seen, Step, Try};
use super::turns::Turn;
use super::{Kind, Outcome, Shared, TokenError};
use crate::store::{Connection, Marks, SealedTokens, StoreError};

/// How often to look whether another process has the new pair.
const LOOK_EVERY: Duration = Duration::from_millis(250);
const SAVE_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// How long new tokens are kept in memory while they cannot be saved. Cirrus
/// gives them only once, so losing them would end the connection.
const SAVE_FOR: Duration = Duration::from_secs(60 * 60);
/// The refusal that is about the keys of this app.
const WRONG_KEYS: &str = "invalid_client";

type Tell = watch::Sender<Option<Outcome>>;

/// Runs to its end whatever the callers do, and tells them the outcome.
/// `refused` is an access token that Cirrus did not take, if there is one.
pub(super) async fn run(shared: Arc<Shared>, user: String, refused: Option<Secret>, tell: Tell) {
    let refresh = Refresh {
        shared: &shared,
        user: &user,
        refused: refused.as_ref(),
        tell: &tell,
    };
    let outcome = refresh.until_known().await;
    tell.send_replace(Some(outcome));
}

struct Refresh<'a> {
    shared: &'a Shared,
    user: &'a str,
    refused: Option<&'a Secret>,
    tell: &'a Tell,
}

/// What one call of `run` has done so far.
#[derive(Default)]
struct Progress {
    /// The first try of the series that this call takes part in.
    series: Option<DateTime<Utc>>,
    /// While it is held, no login can get new tokens.
    turn: Option<Turn>,
}

/// What a try needs besides the refresh token.
struct Leave {
    claim: Claim,
    pass: Pass,
}

/// An answer, and what was saved when it was asked for.
struct Answer {
    result: Result<TokenPair, OAuthError>,
    marked: Connection,
    asked_at: DateTime<Utc>,
}

/// An answer about the refresh token itself means that the keys were taken.
fn verdict(result: &Result<TokenPair, OAuthError>) -> Verdict {
    match result {
        Ok(_) | Err(OAuthError::Ended) => Verdict::Right,
        Err(OAuthError::OurFault(WRONG_KEYS)) => Verdict::Wrong,
        Err(_) => Verdict::Unclear,
    }
}

impl Refresh<'_> {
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
                    if !series.is_some_and(|first| self.may_repeat(first)) {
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

    fn age(&self, first_try_at: DateTime<Utc>) -> Option<TimeDelta> {
        let (clock, tries) = (&self.shared.clock, &self.shared.first_tries);
        let steady = tries.since(self.user, first_try_at, clock.steady());
        age(first_try_at, clock.now(), steady)
    }

    fn may_repeat(&self, first_try_at: DateTime<Utc>) -> bool {
        may_repeat(self.age(first_try_at))
    }

    fn seen(&self, tokens: &SealedTokens, marks: Marks, access: &Secret) -> Seen {
        Seen {
            expires_at: tokens.expires_at(),
            refresh_at: tokens.refresh_at(),
            marks,
            is_refused: self.refused == Some(access),
            age: marks.first_try_at().and_then(|first| self.age(first)),
            now: self.now(),
        }
    }

    /// The saved access token, if it is good.
    async fn what_there_is(&self) -> Outcome {
        let connection = self.shared.connection(self.user).await?;
        let tokens = connection.tokens.ok_or(TokenError::AccessRemoved)?;
        let access = self.shared.open(self.user, &tokens.access, Kind::Access)?;
        let is_good = is_good(tokens.expires_at(), self.now()) && self.refused != Some(&access);
        is_good.then_some(access).ok_or(TokenError::Unavailable)
    }

    /// Reads what is saved and takes one step. None: look again.
    async fn next(&self, progress: &mut Progress) -> Result<Option<Outcome>, StoreError> {
        let connection = self.shared.store.connection(self.user).await?;
        let tokens = connection.as_ref().and_then(|seen| seen.tokens.as_ref());
        let (Some(connection), Some(tokens)) = (&connection, tokens) else {
            return Ok(Some(Err(TokenError::AccessRemoved)));
        };
        let opened = |sealed, kind| self.shared.open(self.user, sealed, kind);
        let access = opened(&tokens.access, Kind::Access);
        let refresh = opened(&tokens.refresh, Kind::Refresh);
        let (Ok(access), Ok(refresh)) = (access, refresh) else {
            return Ok(Some(Err(TokenError::Unavailable)));
        };
        match next_step(&self.seen(tokens, connection.marks, &access)) {
            Step::Use => Ok(Some(Ok(access))),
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
                progress.turn = Some(self.shared.turns.late_try().await);
                Ok(None)
            }
            Step::Try(this) => match self.leave(&this).await {
                Some(leave) => {
                    let tried = self.try_once(progress, connection, &refresh, &this, leave);
                    tried.await
                }
                None if this.is_urgent => Ok(Some(Err(TokenError::Unavailable))),
                None => Ok(Some(Ok(access))),
            },
        }
    }

    /// None when Cirrus may not be asked now. A second try always may be: when it
    /// comes too late, the access is lost.
    async fn leave(&self, this: &Try) -> Option<Leave> {
        let need = match this.is_first {
            true => Need::Renewal,
            false => Need::Exit,
        };
        let pass = self.shared.oauth.budget().begin(need, None).await.ok()?;
        let steady = self.shared.clock.steady();
        let claim = self.shared.keys.may_try(steady, !this.is_first)?;
        Some(Leave { claim, pass })
    }

    async fn try_once(
        &self,
        progress: &mut Progress,
        connection: &Connection,
        refresh: &Secret,
        this: &Try,
        leave: Leave,
    ) -> Result<Option<Outcome>, StoreError> {
        let before = progress.series.replace(this.first_try_at);
        let answer = self.ask(connection, refresh, this).await;
        progress.turn = None;
        let (keys, steady) = (&self.shared.keys, self.shared.clock.steady());
        let Leave { claim, mut pass } = leave;
        let result = answer.as_ref().ok().and_then(Option::as_ref);
        let error = result.and_then(|answer| answer.result.as_ref().err());
        if error.is_some_and(OAuthError::is_counted) {
            pass.refused();
        }
        match &answer {
            Ok(Some(answer)) => keys.tried(steady, verdict(&answer.result)),
            Ok(None) | Err(_) => keys.not_tried(steady, claim),
        }
        match answer? {
            Some(answer) => self.settle(answer, this).await,
            None => {
                progress.series = before;
                Ok(None)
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
        let shared = self.shared;
        if this.is_first {
            let steady = shared.clock.steady();
            shared
                .first_tries
                .begin(self.user, this.first_try_at, steady);
        }
        let marks = this.marks(self.now());
        if !shared.store.change_marks(seen, marks).await? {
            return Ok(None);
        }
        // Looked at again, because saving took time.
        let asked_at = self.now();
        let Some(limit) = Try::limit(self.age(this.first_try_at)) else {
            return Ok(None);
        };
        let result = shared.oauth.refresh(refresh, limit).await;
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
        if let Some(access) = marked.access {
            let deleted = self.shared.store.delete_sessions(self.user, access);
            if let Err(error) = deleted.await {
                tracing::warn!(%error, "sessions that are over were not deleted");
            }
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
        let marks = old.marks.of_next_pair();
        let new = self.shared.seal(self.user, pair, asked_at, marks);
        let since = self.shared.clock.steady();
        loop {
            match self.save(old, &new, &pair.access).await {
                Ok(outcome) => return outcome,
                Err(error) => {
                    tracing::error!(user = self.user, %error, "new tokens cannot be saved");
                }
            }
            if self.shared.clock.steady().saturating_sub(since) > SAVE_FOR {
                return Some(Err(TokenError::Unavailable));
            }
            if !self.may_repeat(this.first_try_at) {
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
