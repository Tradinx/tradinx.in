//! What is looked at again just before an entry is sent. Time has passed since
//! it was given: an exit before it may not have filled, or the user may have
//! stopped the follower.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_core::{
    check_delay, check_state, holds_other_side, is_within_maximum, Book, Copy, InstrumentId, Setup,
    SkipReason,
};

use super::super::hours::{is_open, Hours};
use super::super::login::with_login;
use super::super::Ctx;
use super::save::{is_waiting, Tries};
use crate::store::StoreError;

/// For the exchange of an instrument.
const MOST_LOOKUPS: u32 = 3;

/// The newest setup and book.
struct Newest {
    setup: Option<Setup>,
    book: Option<Book>,
}

/// Whether the entry may be sent `wait` from now. `filled_at` is the time of
/// the lead's fill.
pub async fn check(
    ctx: &Ctx,
    copy: &Copy,
    filled_at: Option<DateTime<Utc>>,
    wait: Duration,
) -> Result<Result<(), SkipReason>, StoreError> {
    let newest = read(ctx, copy).await?;
    let wait = TimeDelta::from_std(wait).unwrap_or(TimeDelta::MAX);
    let at = ctx.clock.now().checked_add_signed(wait);
    // A time that does not exist is too late.
    let at = at.unwrap_or(DateTime::<Utc>::MAX_UTC);
    if let Err(reason) = newest.allows(copy, filled_at, at) {
        return Ok(Err(reason));
    }
    Ok(match is_market_open(ctx, &copy.key.instrument, at).await {
        true => Ok(()),
        // Cirrus could keep the order for the next day.
        false => Err(SkipReason::TooLate),
    })
}

async fn read(ctx: &Ctx, copy: &Copy) -> Result<Newest, StoreError> {
    let mut tries = Tries::default();
    loop {
        match read_once(ctx, copy).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

async fn read_once(ctx: &Ctx, copy: &Copy) -> Result<Newest, StoreError> {
    Ok(Newest {
        setup: ctx.store.setup(&ctx.user, &copy.setup_id).await?,
        book: ctx.store.book(&ctx.user, &copy.setup_id).await?,
    })
}

impl Newest {
    fn allows(
        &self,
        copy: &Copy,
        filled_at: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<(), SkipReason> {
        let setup = self.setup.as_ref().ok_or(SkipReason::SetupPaused)?;
        let mut followers = setup.followers.iter();
        let found = followers.find(|row| row.account == copy.follower);
        let follower = found.ok_or(SkipReason::FollowerStopped)?;
        check_state(setup, follower, at)?;
        // A book that began since then knows nothing of this entry, so nobody
        // would close what it buys.
        let book = self.book.as_ref().filter(|book| is_waiting(book, copy));
        let book = book.ok_or(SkipReason::SetupPaused)?;
        if holds_other_side(book, &copy.follower, &copy.key, copy.side) {
            return Err(SkipReason::HoldsOtherSide);
        }
        if !is_within_maximum(book, copy, follower.max_lots) {
            return Err(SkipReason::MaxLots);
        }
        check_delay(follower, filled_at, at)
    }
}

/// The exchange is only asked for when it matters. When Cirrus does not say it,
/// the market counts as closed.
async fn is_market_open(ctx: &Ctx, instrument: &InstrumentId, at: DateTime<Utc>) -> bool {
    match Hours::at(at) {
        Hours::Open => true,
        Hours::Closed => false,
        Hours::CommoditiesOnly => {
            let exchange = exchange_of(ctx, instrument).await;
            exchange.is_some_and(|exchange| is_open(&exchange, at))
        }
    }
}

async fn exchange_of(ctx: &Ctx, instrument: &InstrumentId) -> Option<String> {
    let cirrus = &ctx.cirrus;
    for _ in 0..MOST_LOOKUPS {
        let call = |token| async move { cirrus.instrument(&token, instrument).await };
        match with_login(ctx, call).await {
            Ok(row) => return Some(row.exchange),
            Err(error) => tracing::warn!(%error, "the exchange of an instrument is not known"),
        }
        ctx.clock.pause(ctx.timings.retry_wait).await;
    }
    None
}
