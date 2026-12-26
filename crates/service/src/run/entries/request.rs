//! One request with entries, from its first try to its answer.

use std::time::Duration;

use futures_util::future::join_all;
use tradinx_cirrus::{CirrusError, EntryOrder, SliceResult};
use tradinx_core::{Copy, CopyKind, CopyState, Refused, SkipReason};

use super::super::ids::entry_key;
use super::super::login::Login;
use super::super::NoticeKind;
use super::answer::{may_have_placed, text_of, Answer};
use super::count::count;
use super::save::{end_or_log, skip};
use super::send::Sending;
use crate::tokens::TokenError;

pub struct Request {
    /// All are saved as sent.
    copies: Vec<Copy>,
    /// Is in the key.
    attempt: u32,
    login: Login,
}

/// What one try of a request led to.
enum Tried {
    Done(Vec<Copy>),
    /// Nothing was placed. The same may be sent again after this long.
    Again(Duration),
    /// Nothing was placed, and one of several entries may be the cause.
    OneByOne,
}

#[derive(Default)]
pub struct Outcome {
    pub done: Vec<Copy>,
    /// Nothing was placed for these. Each should be sent on its own.
    pub alone: Vec<Copy>,
}

impl Request {
    pub fn new(copies: Vec<Copy>, attempt: u32) -> Request {
        Request {
            copies,
            attempt,
            login: Login::default(),
        }
    }
}

impl Sending<'_> {
    /// Sends the request until there is an answer, or until it is too late.
    pub async fn run(&self, request: Request) -> Outcome {
        let mut request = request;
        loop {
            let wait = match self.attempt(&mut request).await {
                Tried::Done(done) => {
                    let alone = Vec::new();
                    return Outcome { done, alone };
                }
                Tried::OneByOne => {
                    let (done, alone) = (Vec::new(), request.copies);
                    return Outcome { done, alone };
                }
                Tried::Again(wait) => wait,
            };
            let (left, ended) = self.wait(&request, wait).await;
            if !ended.is_empty() {
                // The same key may only stand for the same entries.
                return Outcome {
                    done: ended,
                    alone: left,
                };
            }
            request.copies = left;
        }
    }

    /// Waits before the next try. An entry for which that takes too long ends
    /// now. Gives those that are saved as sent again, and the others.
    async fn wait(&self, request: &Request, wait: Duration) -> (Vec<Copy>, Vec<Copy>) {
        let (left, late) = self.check_all(request.copies.clone(), wait).await;
        if left.is_empty() {
            return (left, late);
        }
        self.ctx.clock.pause(wait).await;
        let (left, ended) = self.check_all(left, Duration::ZERO).await;
        let (marked, failed) = self.mark_all(left, request.attempt).await;
        (marked, [late, ended, failed].concat())
    }

    async fn attempt(&self, request: &mut Request) -> Tried {
        let ctx = self.ctx;
        let token = match request.login.token(ctx).await {
            Ok(token) => token,
            Err(error) => return self.without_login(&request.copies, error).await,
        };
        let key = entry_key(&ctx.user, self.fill_id, request.attempt);
        let orders: Vec<EntryOrder> = request.copies.iter().filter_map(order).collect();
        let error = match ctx.cirrus.place(&token, &key, &orders).await {
            Ok(results) => return Tried::Done(self.take(&request.copies, &results).await),
            Err(error) => error,
        };
        tracing::warn!(fill = self.fill_id, attempt = request.attempt, %error, "entries got no yes");
        match error {
            CirrusError::Unauthorized => match request.login.refused(ctx, token).await {
                Ok(wait) => Tried::Again(wait),
                Err(error) => self.without_login(&request.copies, error).await,
            },
            error if may_have_placed(&error) => {
                let copies = request.copies.iter().cloned();
                Tried::Done(join_all(copies.map(|copy| self.newest(copy))).await)
            }
            error if error.is_retryable() => Tried::Again(self.pause_after(&error)),
            _ if request.copies.len() > 1 => Tried::OneByOne,
            error => Tried::Done(self.reject(&request.copies, &text_of(&error)).await),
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

    async fn without_login(&self, copies: &[Copy], error: TokenError) -> Tried {
        if error == TokenError::Unavailable {
            return Tried::Again(self.ctx.timings.retry_wait);
        }
        let ended = copies.iter().map(|copy| async move {
            let ended = skip(self.ctx, copy, SkipReason::LoginNeeded).await;
            self.ctx.tell(&ended, NoticeKind::AccessRemoved);
            ended
        });
        Tried::Done(join_all(ended).await)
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
        price,
        accounts: vec![copy.follower.clone()],
        client_tag: copy.client_tag.clone(),
    })
}
