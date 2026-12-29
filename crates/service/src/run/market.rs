//! On which market an instrument is, and in which steps its price moves. Cirrus
//! is asked once per instrument, and everybody who needs it at the same time
//! waits for the same answer.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use chrono::NaiveDate;
use futures_util::future::join_all;
use rust_decimal::Decimal;
use tokio::sync::watch;
use tokio::time::{timeout_at, Instant};
use tradinx_cirrus::InstrumentRow;
use tradinx_core::{Contracts, InstrumentId, OptionContract};

use super::calendar::is_any_open;
use super::hours::{Market, Purpose};
use super::login::with_login;
use super::Ctx;
use crate::india;

const MOST_LOOKUPS: u32 = 3;
/// Between two questions about an instrument that nobody waits for.
const SELDOM: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
struct Found {
    market: Market,
    /// 0 when Cirrus does not say it. Then a limit is not rounded.
    tick: Decimal,
    /// None when Cirrus says that it is an option and not which one.
    contract: Option<Option<OptionContract>>,
}

/// See `Found::contract`.
fn contract_in(row: &InstrumentRow) -> Option<Option<OptionContract>> {
    let kind = row.option_type.as_deref().filter(|kind| !kind.is_empty());
    let Some(kind) = kind else {
        return Some(None);
    };
    let is_call = match kind {
        "CE" => true,
        "PE" => false,
        _ => return None,
    };
    let underlying = row.underlying_symbol.clone();
    let contract = OptionContract {
        underlying: underlying.filter(|name| !name.is_empty())?,
        expiry: row.expiry.as_deref()?.parse().ok()?,
        is_call,
    };
    Some(Some(contract))
}

impl Found {
    /// The contract has ended, so this can be of another one by now.
    fn is_over(&self, today: NaiveDate) -> bool {
        let last_day = self.market.expiry.as_deref().map(str::parse::<NaiveDate>);
        last_day.is_some_and(|last_day| last_day.is_ok_and(|last_day| last_day < today))
    }
}

#[derive(Clone)]
enum Answer {
    /// With the steady time of the answer.
    Known(Found, Duration),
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

/// Kept in memory only. An instrument never changes its market, but a broker gives
/// the number of a contract that is over to a new one.
#[derive(Default)]
pub struct Markets(Mutex<BTreeMap<InstrumentId, Lookup>>);

impl Markets {
    /// The lookup of this instrument. A new one begins when there is none, or
    /// when the last one failed at least `retry` ago.
    fn lookup(&self, ctx: &Ctx, instrument: &InstrumentId, retry: Duration) -> Lookup {
        let mut lookups = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let times = (ctx.clock.steady(), india::day(ctx.clock.now()));
        let last = lookups.get(instrument);
        if let Some(last) = last.filter(|last| last.is_of_use(times, retry)) {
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

    fn is_of_use(&self, (now, today): (Duration, NaiveDate), retry: Duration) -> bool {
        match &*self.answer.borrow() {
            Some(Answer::Known(found, at)) => {
                !found.is_over(today) || now.saturating_sub(*at) < SELDOM
            }
            Some(Answer::Failed(at)) => now.saturating_sub(*at) < retry,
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
        Some(Answer::Known(found, _)) => Some(found.market.clone()),
        Some(Answer::Failed(_)) | None => None,
    }
}

/// What is known now, without waiting. When nothing is, Cirrus is asked, and
/// `until_answered` says when to look again.
pub fn tick_now(ctx: &Ctx, instrument: &InstrumentId) -> Option<Decimal> {
    let lookup = ctx
        .markets
        .lookup(ctx, instrument, ctx.timings.market_retry);
    let answer = lookup.answer.borrow();
    match answer.as_ref() {
        Some(Answer::Known(found, _)) => Some(found.tick),
        Some(Answer::Failed(_)) | None => None,
    }
}

/// The same for the market.
pub fn market_now(ctx: &Ctx, instrument: &InstrumentId) -> Option<Market> {
    market_or_ask(ctx, instrument, ctx.timings.market_retry)
}

/// The same for someone who looks every second and can do without it. Cirrus
/// may not know the instrument any more.
pub fn market_seldom(ctx: &Ctx, instrument: &InstrumentId) -> Option<Market> {
    market_or_ask(ctx, instrument, SELDOM)
}

fn market_or_ask(ctx: &Ctx, instrument: &InstrumentId, retry: Duration) -> Option<Market> {
    let lookup = ctx.markets.lookup(ctx, instrument, retry);
    let answer = lookup.answer.borrow();
    market_in(answer.as_ref())
}

/// The options among these contracts, as far as they are known. Cirrus is asked
/// about the others.
pub fn contracts_now(ctx: &Ctx, instruments: &[InstrumentId]) -> Contracts {
    let retry = ctx.timings.market_retry;
    let known = instruments.iter().filter_map(|instrument| {
        let lookup = ctx.markets.lookup(ctx, instrument, retry);
        let answer = lookup.answer.borrow();
        match answer.as_ref()? {
            Answer::Known(found, _) => Some((instrument.clone(), found.contract.clone()?)),
            Answer::Failed(_) => None,
        }
    });
    known.collect()
}

/// The same after waiting for the answers, but not for long.
pub async fn contracts_of(ctx: &Ctx, instruments: &[InstrumentId]) -> Contracts {
    let answers = instruments
        .iter()
        .map(|instrument| market_of(ctx, instrument));
    join_all(answers).await;
    contracts_now(ctx, instruments)
}

/// Ends when the question that runs now has an answer, or has failed.
pub async fn until_answered(ctx: &Ctx, instrument: &InstrumentId) {
    let retry = ctx.timings.market_retry;
    let mut lookup = ctx.markets.lookup(ctx, instrument, retry);
    // Without a sender it broke off, and that is an end too.
    let _ = lookup.answer.wait_for(Option::is_some).await;
}

/// While every market is open it does not matter for an entry which one it is.
fn are_all_open(ctx: &Ctx) -> bool {
    is_any_open(ctx, Purpose::Entry)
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
        Ok(row) => {
            let tick = row.tick_size.filter(|tick| *tick > Decimal::ZERO);
            let found = Found {
                tick: tick.unwrap_or(Decimal::ZERO),
                contract: contract_in(&row),
                market: Market::from(row),
            };
            Answer::Known(found, ctx.clock.steady())
        }
        Err(error) => {
            tracing::warn!(instrument = instrument.0, %error, "a market is not known");
            Answer::Failed(ctx.clock.steady())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_is_known_only_with_all_that_says_which_one() {
        let row = |kind: &str, underlying: &str, expiry: &str| InstrumentRow {
            instrument_token: InstrumentId("I1".into()),
            tradingsymbol: "I1".into(),
            exchange: "NFO".into(),
            instrument: None,
            underlying_symbol: Some(underlying.into()),
            expiry: Some(expiry.into()),
            option_type: Some(kind.into()),
            lot_size: 75,
            tick_size: None,
            freeze_qty: None,
        };
        let is_call = |row: &InstrumentRow| {
            let found = contract_in(row);
            found.map(|found| found.map(|contract| contract.is_call))
        };
        let day = "2027-01-28";
        assert_eq!(is_call(&row("CE", "X", day)), Some(Some(true)));
        assert_eq!(is_call(&row("PE", "X", day)), Some(Some(false)));
        assert_eq!(is_call(&row("", "X", day)), Some(None));
        for unknown in [row("XX", "X", day), row("CE", "", day), row("CE", "X", "")] {
            assert_eq!(is_call(&unknown), None);
        }
    }

    /// On Monday the number of a contract that ended on Friday can be of a new one.
    /// When it is not, nobody asks again with every order.
    #[test]
    fn an_instrument_is_read_again_once_its_last_day_is_over() {
        let (friday, monday) = ("2027-01-15", "2027-01-18");
        let is_of_use = |expiry: &str, day: &str, after: Duration| {
            let market = Market {
                exchange: "NFO".into(),
                kind: None,
                underlying: None,
                expiry: Some(expiry.into()),
            };
            let found = Found {
                market,
                tick: Decimal::ZERO,
                contract: Some(None),
            };
            let read_at = Duration::from_secs(7);
            let answer = Answer::Known(found, read_at);
            let lookup = Lookup {
                began_at: Instant::now(),
                answer: watch::channel(Some(answer)).1,
            };
            lookup.is_of_use((read_at + after, day.parse().unwrap()), Duration::ZERO)
        };
        let second = Duration::from_secs(1);
        assert!(is_of_use(friday, friday, 2 * SELDOM));
        assert!(is_of_use(monday, monday, 2 * SELDOM));
        assert!(!is_of_use(friday, monday, SELDOM));
        assert!(is_of_use(friday, monday, SELDOM - second));
    }
}
