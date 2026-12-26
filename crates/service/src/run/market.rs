//! On which market an instrument is. Cirrus is asked once per instrument, and
//! everybody who needs it at the same time waits for the same answer.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{timeout_at, Instant};
use tradinx_core::InstrumentId;

use super::hours::{is_open, Market, Purpose};
use super::login::with_login;
use super::Ctx;

const MOST_LOOKUPS: u32 = 3;

#[derive(Clone)]
enum Answer {
    Known(Market),
    /// With the steady time of the failure.
    Failed(Duration),
}

/// One question to Cirrus. It goes on when nobody waits for it any more.
#[derive(Clone)]
struct Lookup {
    began_at: Instant,
    /// None until it is over.
    answer: watch::Receiver<Option<Answer>>,
}

/// Kept in memory only. An instrument never changes its market.
#[derive(Default)]
pub struct Markets(Mutex<BTreeMap<InstrumentId, Lookup>>);

impl Markets {
    /// The lookup of this instrument. A new one begins when there is none, or
    /// when the last one failed at least `retry` ago.
    fn lookup(&self, ctx: &Ctx, instrument: &InstrumentId, retry: Duration) -> Lookup {
        let mut lookups = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let last = lookups.get(instrument);
        if let Some(last) = last.filter(|last| last.is_of_use(ctx.clock.steady(), retry)) {
            return last.clone();
        }
        let new = Lookup::begin(ctx, instrument);
        lookups.insert(instrument.clone(), new.clone());
        new
    }
}

impl Lookup {
    fn begin(ctx: &Ctx, instrument: &InstrumentId) -> Lookup {
        let (sender, answer) = watch::channel(None);
        let (ctx, instrument) = (ctx.clone(), instrument.clone());
        tokio::spawn(async move {
            let found = look_up(&ctx, &instrument).await;
            sender.send_replace(Some(found));
        });
        Lookup {
            began_at: Instant::now(),
            answer,
        }
    }

    fn is_of_use(&self, now: Duration, retry: Duration) -> bool {
        match *self.answer.borrow() {
            Some(Answer::Known(_)) => true,
            Some(Answer::Failed(at)) => now.saturating_sub(at) < retry,
            // Without a sender it broke off, and no answer comes.
            None => self.answer.has_changed().is_ok(),
        }
    }

    /// None when it failed, or when it takes long and does not matter.
    async fn wait(mut self, ctx: &Ctx) -> Option<Market> {
        let mut end = self.began_at + ctx.timings.market_wait;
        loop {
            let answer = self.answer.wait_for(Option::is_some);
            match timeout_at(end, answer).await {
                Ok(Ok(answer)) => return market_in(answer.as_ref()),
                Ok(Err(_)) => return None,
                Err(_) if are_all_open(ctx) => return None,
                // The markets can open while it waits, so it looks again.
                Err(_) => end = Instant::now() + ctx.timings.market_wait,
            }
        }
    }
}

fn market_in(answer: Option<&Answer>) -> Option<Market> {
    match answer {
        Some(Answer::Known(market)) => Some(market.clone()),
        Some(Answer::Failed(_)) | None => None,
    }
}

/// While every market is open it does not matter for an entry which one it is.
fn are_all_open(ctx: &Ctx) -> bool {
    is_open(None, Purpose::Entry, ctx.clock.now())
}

/// None when Cirrus does not say it, or not soon enough while every market is
/// open. Otherwise this can take long, so call it before the clock is read.
pub async fn market_of(ctx: &Ctx, instrument: &InstrumentId) -> Option<Market> {
    for number in 1..=MOST_LOOKUPS {
        let retry = match are_all_open(ctx) {
            true => ctx.timings.market_retry,
            false => ctx.timings.retry_wait,
        };
        let lookup = ctx.markets.lookup(ctx, instrument, retry);
        let market = lookup.wait(ctx).await;
        if market.is_some() {
            return market;
        }
        if number == MOST_LOOKUPS || are_all_open(ctx) {
            break;
        }
        ctx.clock.pause(ctx.timings.retry_wait).await;
    }
    None
}

/// `known` is what `market_of` gave before a wait. When it was not known, it can
/// matter by now, and then Cirrus is asked again.
pub async fn market_by_now(
    ctx: &Ctx,
    instrument: &InstrumentId,
    known: Option<Market>,
) -> Option<Market> {
    match known {
        None if !are_all_open(ctx) => market_of(ctx, instrument).await,
        known => known,
    }
}

async fn look_up(ctx: &Ctx, instrument: &InstrumentId) -> Answer {
    let cirrus = &ctx.cirrus;
    let call = |token| async move { cirrus.instrument(&token, instrument).await };
    match with_login(ctx, call).await {
        Ok(instrument) => Answer::Known(Market::from(instrument)),
        Err(error) => {
            tracing::warn!(instrument = instrument.0, %error, "a market is not known");
            Answer::Failed(ctx.clock.steady())
        }
    }
}
