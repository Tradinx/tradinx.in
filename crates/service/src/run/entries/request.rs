//! One request with entries, from its first try to its answer.

use std::time::Duration;

use futures_util::future::join_all;
use tradinx_cirrus::{CirrusError, EntryOrder, SliceResult};
use tradinx_core::{Copy, CopyKind, CopyState, Refused, Secret, SkipReason, AT_MARKET};

use super::super::gate::Permit;
use super::super::ids::entry_key;
use super::super::login::Login;
use super::super::texts;
use super::answer::{may_have_placed, text_of, Answer};
use super::check::Checked;
use super::count::count;
use super::save::{end_or_log, skip};
use super::send::{copies_of, divided, Prepared, Sending};
use crate::tokens::TokenError;

pub struct Request {
    /// All are saved as sent.
    entries: Vec<Checked>,
    /// Is in the key.
    attempt: u32,
    token: Secret,
    login: Login,
    /// From before the entries were saved as sent until their answer is saved.
    /// So a stop never comes in between.
    sending: Permit,
}

/// What one try of a request led to.
enum Tried {
    Over(Outcome),
    /// Nothing was placed. The same may be sent again after this long.
    Again(Duration),
}

#[derive(Default)]
pub struct Outcome {
    pub done: Vec<Copy>,
    /// Nothing was placed for these. Each should be sent on its own.
    pub alone: Vec<Copy>,
}

impl Outcome {
    fn done(done: Vec<Copy>) -> Tried {
        let alone = Vec::new();
        Tried::Over(Outcome { done, alone })
    }
}

impl Request {
    pub fn new(entries: Vec<Checked>, attempt: u32, token: Secret, sending: Permit) -> Request {
        Request {
            entries,
            attempt,
            token,
            login: Login::default(),
            sending,
        }
    }
}

impl Sending<'_> {
    /// Sends the request until there is an answer, or until it is too late.
    pub async fn run(&self, request: Request) -> Outcome {
        let mut request = request;
        loop {
            let wait = match self.attempt(&mut request).await {
                Tried::Over(outcome) => return outcome,
                Tried::Again(wait) => wait,
            };
            request = match self.again(request, wait).await {
                Ok(request) => request,
                Err(outcome) => return outcome,
            };
        }
    }

    /// Waits before the next try, and saves the entries as sent again.
    async fn again(&self, request: Request, wait: Duration) -> Result<Request, Outcome> {
        let Request {
            entries,
            attempt,
            mut login,
            sending,
            ..
        } = request;
        let copies = copies_of(&entries);
        let (prepared, ended) = self.prepare(&mut login, copies, wait).await;
        let Some(Prepared { token, ready }) = prepared else {
            let alone = Vec::new();
            return Err(Outcome { done: ended, alone });
        };
        let (entries, failed) = match ended.is_empty() {
            true => self.mark_all(ready, attempt).await,
            false => (ready, Vec::new()),
        };
        let done = [ended, failed].concat();
        if !done.is_empty() {
            // The same key may only stand for the same entries.
            let alone = copies_of(&entries);
            return Err(Outcome { done, alone });
        }
        Ok(Request {
            entries,
            attempt,
            token,
            login,
            sending,
        })
    }

    async fn attempt(&self, request: &mut Request) -> Tried {
        let ctx = self.ctx;
        // The save can have taken long too. After this the request leaves.
        let entries = request.entries.iter().cloned();
        let checks = entries.map(|entry| self.in_time(entry, Duration::ZERO, self.heard));
        let (left, done) = divided(join_all(checks).await);
        let copies = copies_of(&left);
        if !done.is_empty() {
            let alone = copies;
            return Tried::Over(Outcome { done, alone });
        }
        if !request.sending.is_valid() {
            return Outcome::done(copies);
        }
        let key = entry_key(&ctx.user, self.fill_id, request.attempt);
        let orders: Vec<EntryOrder> = copies.iter().filter_map(order).collect();
        let error = match ctx.cirrus.place(&request.token, &key, &orders).await {
            Ok(results) => return Outcome::done(self.take(&copies, &results).await),
            Err(error) => error,
        };
        tracing::warn!(fill = self.fill_id, attempt = request.attempt, %error, "entries got no yes");
        match error {
            CirrusError::Unauthorized => {
                let token = request.token.clone();
                match request.login.refused(ctx, token).await {
                    Ok(wait) => Tried::Again(wait),
                    Err(TokenError::Unavailable) => Tried::Again(ctx.timings.retry_wait),
                    Err(TokenError::AccessRemoved) => {
                        Outcome::done(self.without_login(&copies).await)
                    }
                }
            }
            error if may_have_placed(&error) => {
                let newest = copies.into_iter().map(|copy| self.newest(copy));
                Outcome::done(join_all(newest).await)
            }
            error if error.is_retryable() => Tried::Again(self.pause_after(&error)),
            _ if copies.len() > 1 => {
                let (done, alone) = (Vec::new(), copies);
                Tried::Over(Outcome { done, alone })
            }
            error => Outcome::done(self.reject(&copies, &text_of(&error)).await),
        }
    }

    fn pause_after(&self, error: &CirrusError) -> Duration {
        let asked = match error {
            CirrusError::Refused { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        };
        let asked = asked.map_or(Duration::ZERO, Duration::from_millis);
        asked.max(self.ctx.timings.retry_wait)
    }

    pub(super) async fn without_login(&self, copies: &[Copy]) -> Vec<Copy> {
        let ended = copies.iter().map(|copy| async move {
            let ended = skip(self.ctx, copy, SkipReason::LoginNeeded).await;
            self.ctx.raise(texts::access_removed(&ended)).await;
            ended
        });
        join_all(ended).await
    }

    async fn reject(&self, copies: &[Copy], text: &str) -> Vec<Copy> {
        let rejected = copies.iter().map(|copy| async move {
            let units = copy.units;
            let refused = Refused {
                order_tag: None,
                units,
            };
            let after = Copy {
                state: CopyState::Rejected,
                message: Some(text.to_string()),
                refused: vec![refused],
                ..copy.clone()
            };
            end_or_log(self.ctx, copy, &after).await
        });
        join_all(rejected).await
    }

    /// Counts the answer of each entry. The feed may have been faster.
    async fn take(&self, copies: &[Copy], results: &[SliceResult]) -> Vec<Copy> {
        let mut taken = Vec::new();
        for (index, copy) in copies.iter().enumerate() {
            let answer = Answer::of(index, results);
            let counted = count(self.ctx, &copy.id, Some(&answer)).await;
            taken.push(counted.unwrap_or_else(|error| {
                // It stays sent, and the feed says what became of it.
                tracing::error!(copy = copy.id, %error, "the answer to an entry was not saved");
                copy.clone()
            }));
        }
        taken
    }
}

/// None for a copy that is no entry or has no limit, which is never sent.
fn order(copy: &Copy) -> Option<EntryOrder> {
    let CopyKind::Entry { limit: Some(price) } = copy.kind else {
        return None;
    };
    Some(EntryOrder {
        instrument_token: copy.key.instrument.clone(),
        side: copy.side,
        product: copy.key.product,
        quantity: copy.units,
        price: (price != AT_MARKET).then_some(price),
        accounts: vec![copy.follower.clone()],
        client_tag: copy.client_tag.clone(),
    })
}
