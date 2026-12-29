//! Repeating a request that nobody has answered.

use std::time::Duration;

use tradinx_core::{units_due, Copy, ExitTry};

use super::super::entries::count::book_of;
use super::super::entries::feed::read_orders;
use super::super::entries::save::find;
use super::super::hours::Market;
use super::super::market::market_of;
use super::answer::{Answer, Asked};
use super::ask::{is_too_late, Request};
use super::count::others_counted;
use super::ending::{is_exiting, Ending};
use super::position::{may_be_turned, prove, Proof};
use super::resting::units_resting;
use super::search::{search, tags_like, Found};
use super::send::{Round, Sending};
use crate::store::StoreError;

/// Before the same request is sent again. The last one is used again and again.
const REPEATS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
];

/// What the answer to a repeat says about the first request.
enum Checked {
    Clear(Answer),
    /// The order book must be read again first.
    NotYet,
    /// The order book does not say which order it is, and a repeat will not
    /// either.
    NobodyKnows,
}

impl Sending<'_> {
    /// Sends the last try again and again, until Cirrus or the order book says
    /// what became of it.
    pub(super) async fn repeat(
        &mut self,
        copy: &Copy,
        last: &ExitTry,
    ) -> Result<Round, StoreError> {
        let ctx = self.ctx;
        let market = market_of(ctx, &copy.key.instrument).await;
        let mut waits = REPEATS.iter().chain(REPEATS.last().into_iter().cycle());
        let mut refused = None;
        while !is_too_late(ctx, last) {
            let wait = waits.next().copied().unwrap_or_default();
            ctx.clock.pause(wait).await;
            if let Found::One(found) = search(ctx, copy).await? {
                return self.take(copy, found).await;
            }
            let answer = match refused.take() {
                Some(answer) => answer,
                None => match self.ask_again(copy, market.clone()).await? {
                    Asked::Answered(answer) => *answer,
                    Asked::NoAnswer => continue,
                },
            };
            match self.checked(copy, &answer).await? {
                Checked::Clear(answer) => return self.take(copy, answer).await,
                // Cirrus does not know the first request any more, so it would
                // carry out another one. From now on only the order book tells.
                Checked::NotYet => refused = Some(answer),
                Checked::NobodyKnows => break,
            }
        }
        // The feed may have missed it.
        read_orders(ctx, &copy.follower).await;
        match search(ctx, copy).await? {
            Found::One(found) => self.take(copy, found).await,
            _ => Ok(Round::End(Ending::Unknown)),
        }
    }

    /// The first request may never have arrived, so this one can be the one that
    /// closes the position, whatever it is by now.
    async fn ask_again(
        &mut self,
        copy: &Copy,
        market: Option<Market>,
    ) -> Result<Asked, StoreError> {
        let seen = tags_like(self.ctx, copy);
        let others = others_counted(self.ctx, copy).await?;
        // A late order can have closed its units since the last time.
        let copy = &find(self.ctx, &copy.id).await?;
        let book = book_of(self.ctx, copy).await?;
        let asked = copy.tries.last().map_or(0, |last| last.units);
        let due = units_due(&book, copy) - units_resting(self.ctx, &others).await?;
        // The same request cannot ask
        // for fewer, so only the order book tells what became of the first one.
        if is_exiting(&book, copy) && asked > due {
            return Ok(Asked::NoAnswer);
        }
        let must_prove = may_be_turned(self.ctx, copy);
        if must_prove && prove(self.ctx, copy).await != Proof::NotTurned {
            return Ok(Asked::NoAnswer);
        }
        let request = Request {
            ctx: self.ctx,
            copy,
            market,
            is_repeat: true,
            is_proven: must_prove,
            others: &others,
            seen: &seen,
        };
        request.send(&mut self.login).await
    }

    /// A refusal is of the request that was sent now. The first one may have
    /// placed an order all the same, so the order book is read before the units
    /// are sent under a new key.
    async fn checked(&self, copy: &Copy, answer: &Answer) -> Result<Checked, StoreError> {
        if answer.refusal.is_none() || answer.has_orders() {
            return Ok(Checked::Clear(answer.clone()));
        }
        if !read_orders(self.ctx, &copy.follower).await {
            return Ok(Checked::NotYet);
        }
        Ok(match search(self.ctx, copy).await? {
            Found::Nothing => Checked::Clear(answer.clone()),
            Found::One(found) => Checked::Clear(found),
            Found::NotYet => Checked::NotYet,
            Found::Several => Checked::NobodyKnows,
        })
    }
}
