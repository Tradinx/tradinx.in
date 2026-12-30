//! Sending an exit that has its units, until all of it is closed or it is clear
//! that it cannot be.
//!
//! Every round reads the exit again and goes on from what is saved, so a
//! restart changes nothing. Two rules keep an exit from being sent twice. A try
//! is saved before it is sent. And while the last try has no answer, only that
//! same request is sent again, with the same key and units.

use std::time::Duration;

use chrono::{DateTime, Utc};
use tradinx_core::{units_due, Book, Copy, ExitTry, Setup, SkipReason};

use super::super::calendar::is_open;
use super::super::entries::count::book_of;
use super::super::entries::save::{find, Tries};
use super::super::hours::Purpose;
use super::super::known::has_passed;
use super::super::login::Login;
use super::super::market::market_of;
use super::super::paper::ask_after_closing;
use super::super::Ctx;
use super::answer::{then, Answer, Asked, Refusal, Then};
use super::ask::Request;
use super::count::others_counted;
use super::ending::{after_try, fills_of, is_exiting, is_seen_as_now, why_dropped, Ending};
use super::position::{is_long_after_fill, may_be_turned, prove, Proof, LOOK_EVERY};
use super::resting::units_resting;
use super::save::change_copy;
use super::search::tags_like;
use super::still_open::{follow_still_open, is_up_to_date};
use super::watch::watch;
use crate::store::{CopyChange, StoreError};

/// Before each new try after a refusal. There is one more try than waits. Together they
/// are longer than the time for which Cirrus counts refused calls, so the last one has
/// room again.
const WAITS: [Duration; 6] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(20),
    Duration::from_secs(20),
];
/// Whoever asks for an exit has made up their mind about the position of now. After a
/// restart that can be long ago.
const LONGEST_ASKED: Duration = Duration::from_secs(5 * 60);
const CLOSED: &str = "The market is closed, and the order did not fill.";
const ASKED_LONG_AGO: &str = "It could not be sent within 5 minutes after it was asked for.";

/// What one round leads to.
pub enum Round {
    Again,
    End(Ending),
}

/// One exit while it is sent.
pub struct Sending<'a> {
    pub ctx: &'a Ctx,
    pub login: Login,
    /// What Cirrus asked for with the last refusal. After a restart the usual
    /// wait has to do.
    asked_wait: Duration,
    /// Since when it waits for an open order of another exit.
    held_back_since: Option<Duration>,
}

/// Gives the end of the exit, which is not saved yet.
pub async fn send(ctx: &Ctx, copy_id: &str) -> Result<Ending, StoreError> {
    let mut sending = Sending {
        ctx,
        login: Login::default(),
        asked_wait: Duration::ZERO,
        held_back_since: None,
    };
    let mut tries = Tries::default();
    loop {
        match sending.round(copy_id).await {
            Ok(Round::Again) => tries = Tries::default(),
            Ok(Round::End(ending)) => return Ok(ending),
            Err(error) if tries.go_on(ctx, &error).await => {}
            Err(error) => return Err(error),
        }
    }
}

impl Sending<'_> {
    async fn round(&mut self, copy_id: &str) -> Result<Round, StoreError> {
        let ctx = self.ctx;
        let copy = find(ctx, copy_id).await?;
        match copy.tries.last() {
            None => return self.try_once(&copy).await,
            Some(last) if !last.is_answered => return self.repeat(&copy, last).await,
            Some(_) => {}
        }
        let watched = watch(ctx, copy_id).await?;
        let copy = &watched.copy;
        let is_seen_as_now = is_seen_as_now(&book_of(ctx, copy).await?, copy);
        let is_late = has_only_rested(copy) && is_after_closing(ctx, copy).await;
        let is_last = is_late || copy.tries.len() > WAITS.len();
        if let Some(ending) = after_try(copy, &watched.progress, is_last, is_seen_as_now) {
            let ending = match ending {
                Ending::Failed { .. } if is_late => Ending::failed(CLOSED.into()),
                ending => ending,
            };
            return Ok(Round::End(ending));
        }
        ctx.clock.pause(self.wait_after(copy)).await;
        self.try_once(copy).await
    }

    /// How long the next try waits after the last one. One that was cancelled
    /// because it rested has waited already.
    fn wait_after(&self, copy: &Copy) -> Duration {
        let Some(last) = copy.tries.last() else {
            return Duration::ZERO;
        };
        if last.refusal.is_none() && last.placed_units >= last.units {
            return Duration::ZERO;
        }
        let usual = WAITS.get(copy.tries.len() - 1).copied();
        usual.unwrap_or_default().max(self.asked_wait)
    }

    /// Checks everything and sends the next try. What can take long comes
    /// first, and the request reads the clock last.
    async fn try_once(&mut self, copy: &Copy) -> Result<Round, StoreError> {
        let ctx = self.ctx;
        if copy.asked_while.is_some() && has_passed(copy.created_at, LONGEST_ASKED, ctx.clock.now())
        {
            return Ok(Round::End(Ending::failed(ASKED_LONG_AGO.into())));
        }
        // The user can have closed some in between, and then ask for the exit too.
        let is_asked = copy.asked_while.is_some();
        let must_prove = is_asked || may_be_turned(ctx, copy) || had_turned(copy);
        // A fill that is counted during the proof is not in it.
        let seen = fills_of(&book_of(ctx, copy).await?, copy);
        let proof = match must_prove {
            true => prove(ctx, copy).await,
            false => Proof::NotTurned,
        };
        // That and the wait before it can have taken long. What shows up from now
        // on may not be counted among the others.
        let seen_orders = tags_like(ctx, copy);
        let others = others_counted(ctx, copy).await?;
        let resting = units_resting(ctx, &others).await?;
        let copy = &find(ctx, &copy.id).await?;
        let book = book_of(ctx, copy).await?;
        let setup = ctx.setup(&copy.setup_id).await?;
        // Nothing is waited for from here until the try is saved. An order that
        // seemed to be over can have filled since it was counted.
        let now = ctx.clock.now();
        let orders = ctx.known.orders(&copy.follower);
        let mut exits = others.iter().chain([copy]);
        if !exits.all(|exit| is_up_to_date(exit, &orders, now)) {
            return Ok(Round::Again);
        }
        if let Some(ending) = why_not(copy, &book, setup.as_ref()) {
            return Ok(Round::End(ending));
        }
        let due = units_due(&book, copy) - resting;
        if due <= 0 {
            return self.wait_for_the_open_order(copy).await;
        }
        if let Some(why) = without_proof(&proof) {
            return self.not_sent(copy, seen, why).await;
        }
        self.held_back_since = None;
        let (units, seen) = (units_to_send(copy, due), fills_of(&book, copy));
        let tried = with_try(copy, units, seen, now);
        let request = Request {
            ctx,
            copy: &tried,
            is_repeat: false,
            is_proven: must_prove,
            others: &others,
            seen: &seen_orders,
        };
        self.send_new(copy, request).await
    }

    /// Sends a try that is new in `request`, once it is saved.
    async fn send_new(&mut self, copy: &Copy, request: Request<'_>) -> Result<Round, StoreError> {
        let tried = request.copy;
        self.save_try(copy, tried).await?;
        match request.send(&mut self.login).await? {
            Asked::Answered(answer) => self.take(tried, *answer).await,
            // The next round repeats it.
            Asked::NoAnswer => Ok(Round::Again),
        }
    }

    /// All that is due may still be closed by an open order of an exit before it,
    /// which is cancelled. When that takes too long this exit ends, and the end of
    /// the order begins the next one.
    async fn wait_for_the_open_order(&mut self, copy: &Copy) -> Result<Round, StoreError> {
        let (ctx, now) = (self.ctx, self.ctx.clock.steady());
        let since = *self.held_back_since.get_or_insert(now);
        if now.saturating_sub(since) >= ctx.timings.lost {
            return Ok(Round::End(Ending::HeldBack));
        }
        follow_still_open(ctx, &copy.follower, true).await?;
        ctx.clock.pause(LOOK_EVERY).await;
        Ok(Round::Again)
    }

    /// A try of which nothing leaves. It is saved in one step with the reason:
    /// without that it would be one that waits for an answer.
    async fn not_sent(
        &mut self,
        copy: &Copy,
        fills: u64,
        why: Refusal,
    ) -> Result<Round, StoreError> {
        self.asked_wait = why.wait;
        let tried = with_try(copy, 0, fills, self.ctx.clock.now());
        self.save_try(copy, &Answer::refused(why).on(&tried))
            .await?;
        Ok(Round::Again)
    }

    /// Nothing is sent when this fails. When it was saved all the same, the
    /// next round finds a try without an answer and repeats it.
    async fn save_try(&self, copy: &Copy, tried: &Copy) -> Result<(), StoreError> {
        self.ctx.save(&CopyChange::new(copy, tried)).await
    }

    /// Saves a clear answer.
    pub async fn take(&mut self, copy: &Copy, answer: Answer) -> Result<Round, StoreError> {
        let is_too_early = answer.is_flat() && !is_long_after_fill(self.ctx, copy).await;
        let answer = match is_too_early {
            true => Answer::refused(Refusal::flat_too_early()),
            false => answer,
        };
        let refusal = answer.refusal.as_ref();
        self.asked_wait = refusal.map_or(Duration::ZERO, |refusal| refusal.wait);
        change_copy(self.ctx, &copy.id, |copy| answer.on(copy)).await?;
        Ok(Round::Again)
    }
}

/// The broker took the last try and did not fill it.
fn has_only_rested(copy: &Copy) -> bool {
    copy.tries.last().is_some_and(|last| last.refusal.is_none())
}

/// Some brokers keep an order until the market opens. More of them would rest too. What
/// is owed is asked for again when it opens. A market that is not known counts as open:
/// nobody would ask again.
async fn is_after_closing(ctx: &Ctx, copy: &Copy) -> bool {
    let instrument = &copy.key.instrument;
    let Some(market) = market_of(ctx, instrument).await else {
        return false;
    };
    let market = Some(&market);
    ask_after_closing(ctx, instrument, market, Purpose::Exit).await;
    !is_open(ctx, &copy.follower, instrument, market, Purpose::Exit)
}

fn without_proof(proof: &Proof) -> Option<Refusal> {
    match proof {
        Proof::NotTurned => None,
        Proof::Turned => Some(Refusal::turned()),
        Proof::None => Some(Refusal::not_certain()),
    }
}

/// Why there is no other try.
fn why_not(copy: &Copy, book: &Book, setup: Option<&Setup>) -> Option<Ending> {
    if copy.filled_units >= copy.units {
        return Some(Ending::Done);
    }
    if let Some(reason) = why_dropped(copy, setup) {
        return Some(Ending::Dropped(reason));
    }
    if !is_exiting(book, copy) {
        return Some(Ending::Dropped(SkipReason::TurnedOnAgain));
    }
    (units_due(book, copy) == 0).then_some(Ending::ClosedBefore)
}

/// The exit with one more try, which has no answer yet.
fn with_try(copy: &Copy, units: i64, fills: u64, now: DateTime<Utc>) -> Copy {
    let new = ExitTry {
        units,
        fills,
        sent_at: now,
        ..ExitTry::default()
    };
    Copy {
        attempt: u32::try_from(copy.tries.len()).unwrap_or(u32::MAX),
        tries: copy.tries.iter().cloned().chain([new]).collect(),
        sent_at: copy.sent_at.or(Some(now)),
        ..copy.clone()
    }
}

/// True when the position was on the other side at the last try.
fn had_turned(copy: &Copy) -> bool {
    let last = copy.tries.last();
    let refusal = last.and_then(|last| last.refusal.as_deref());
    matches!(refusal.map(then), Some(Then::Turned { .. }))
}

/// The rest of the exit, and never more than is still `due`. Less than a lot is
/// sent as it is: Cirrus says best why that does not work.
fn units_to_send(copy: &Copy, due: i64) -> i64 {
    let units = due.min(copy.units - copy.filled_units);
    let lot = copy.lot_size.max(1);
    match units / lot * lot {
        0 => units,
        whole => whole,
    }
}

#[cfg(test)]
mod tests {
    use tradinx_cirrus::REFUSALS_COUNT_FOR;

    use super::*;

    /// Cirrus takes no more calls for that long after many refused ones.
    #[test]
    fn the_last_try_comes_when_refused_calls_have_been_forgotten() {
        assert!(WAITS.iter().sum::<Duration>() > REFUSALS_COUNT_FOR);
    }
}
