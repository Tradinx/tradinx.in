//! Asks the hours with everything that is known of the day.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use tradinx_core::{AccountId, InstrumentId};

use super::hours::{self, Market, Open, Purpose};
use super::market::market_seldom;
use super::special::{Contract, Known, MarketDay, Proof};
use super::Ctx;
use crate::india::day;

/// What one user knows of single days. In memory; the days are saved too, and
/// the proofs come back with the orders of the lead.
#[derive(Default)]
pub struct Calendar(Mutex<Known>);

impl Calendar {
    pub fn set_days(&self, days: &[MarketDay]) {
        self.change(|known| Known {
            days: days.to_vec(),
            proofs: known.proofs.clone(),
        });
    }

    /// The lead has filled in this contract at that time. Only one day of each
    /// contract is kept.
    pub fn prove(&self, instrument: &InstrumentId, at: DateTime<Utc>) {
        self.change(|known| {
            let is_own = |proof: &&Proof| proof.instrument == *instrument;
            let before = known.proofs.iter().find(is_own);
            let same_day = before.filter(|proof| day(proof.last) == day(at));
            let proof = Proof {
                instrument: instrument.clone(),
                market: None,
                first: same_day.map_or(at, |proof| proof.first.min(at)),
                last: same_day.map_or(at, |proof| proof.last.max(at)),
            };
            let others = known.proofs.iter().filter(|proof| !is_own(proof));
            Known {
                days: known.days.clone(),
                proofs: others.cloned().chain([proof]).collect(),
            }
        });
    }

    fn change(&self, change: impl FnOnce(&Known) -> Known) {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *known = change(&known);
    }

    fn get(&self) -> Known {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.clone()
    }
}

/// Everything that is known now, with the markets of what the lead has traded.
pub fn known(ctx: &Ctx) -> Known {
    let known = ctx.calendar.get().that_matters();
    let proofs = known.proofs.into_iter().map(|proof| Proof {
        market: market_seldom(ctx, &proof.instrument),
        ..proof
    });
    Known {
        proofs: proofs.collect(),
        ..known
    }
}

/// Whether an order of this account can fill now. A paper account trades at any hour.
/// With real money, a broker could keep an order that comes after closing for the next
/// day. `market` is None when it is not known.
pub fn is_open(
    ctx: &Ctx,
    account: &AccountId,
    instrument: &InstrumentId,
    market: Option<&Market>,
    purpose: Purpose,
) -> bool {
    ctx.papers.is_listed(account) || is_market_open(ctx, instrument, market, purpose)
}

/// The same for real money.
pub fn is_market_open(
    ctx: &Ctx,
    instrument: &InstrumentId,
    market: Option<&Market>,
    purpose: Purpose,
) -> bool {
    let of = Contract {
        instrument: Some(instrument),
        market,
    };
    hours::is_open(of, purpose, ctx.clock.now(), &known(ctx))
}

/// The same when nobody knows of which contract.
pub fn is_any_open(ctx: &Ctx, purpose: Purpose) -> bool {
    hours::is_open(Contract::default(), purpose, ctx.clock.now(), &known(ctx))
}

/// True once its market has opened on the day of `at`.
pub fn has_opened(ctx: &Ctx, instrument: &InstrumentId, at: DateTime<Utc>) -> bool {
    let market = market_seldom(ctx, instrument);
    let of = Contract {
        instrument: Some(instrument),
        market: market.as_ref(),
    };
    hours::has_opened(of, at, &known(ctx))
}

pub fn open_now(ctx: &Ctx) -> BTreeSet<Open> {
    hours::open_now(ctx.clock.now(), &known(ctx))
}
