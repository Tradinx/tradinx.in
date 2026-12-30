//! What is looked at again just before an entry is sent. Time has passed since
//! it was given: an exit before it may not have filled, or the user may have
//! stopped the follower.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_core::{
    check_delay, check_state, contracts_to_cover, cover_of, holds_other_side, is_within_maximum,
    Book, Contracts, Copy, Cover, Follower, Setup, Side, Size, SkipReason,
};

use super::super::calendar::known;
use super::super::hours::{is_open, Market, Purpose};
use super::super::market::{contracts_now, contracts_of};
use super::super::special::{Contract, Known};
use super::super::Ctx;
use super::save::{is_waiting, Tries};
use crate::india;
use crate::store::StoreError;

/// An entry with everything that decides whether it may be sent. Only the time
/// goes on, so it can be checked again without waiting for anything.
#[derive(Clone)]
pub struct Checked {
    pub copy: Copy,
    setup: Option<Setup>,
    book: Option<Book>,
    /// None when it is not known.
    market: Option<Market>,
    /// Of days that are not like others.
    days: Known,
    /// It trades at any hour.
    is_paper: bool,
    /// The lead does not hold what its orders say.
    is_unclear: bool,
    /// Those that say whether it is a sold option without its cover.
    contracts: Contracts,
}

impl Checked {
    /// Reads the newest setup and book.
    pub async fn read(
        ctx: &Ctx,
        copy: &Copy,
        market: Option<&Market>,
    ) -> Result<Checked, StoreError> {
        let mut tries = Tries::default();
        loop {
            match Checked::read_once(ctx, copy, market).await {
                Err(error) if tries.go_on(ctx, &error).await => {}
                result => return result,
            }
        }
    }

    async fn read_once(
        ctx: &Ctx,
        copy: &Copy,
        market: Option<&Market>,
    ) -> Result<Checked, StoreError> {
        let book = ctx.store.book(&ctx.user, &copy.setup_id).await?;
        let setup = ctx.setup(&copy.setup_id).await?;
        let follower = setup.as_ref().and_then(|setup| follower_of(setup, copy));
        let contracts = match book.as_ref().zip(follower) {
            Some((book, follower)) => contracts_for(ctx, book, copy, &follower.size).await,
            // It is not sent then.
            None => Contracts::new(),
        };
        Ok(Checked {
            copy: copy.clone(),
            setup,
            book,
            market: market.cloned(),
            days: known(ctx),
            is_paper: ctx.papers.is_listed(&copy.follower),
            is_unclear: ctx.unclear.has(&copy.setup_id, &copy.key.instrument),
            contracts,
        })
    }

    /// The same for the copy as it is saved now.
    pub fn with(self, copy: Copy) -> Checked {
        Checked { copy, ..self }
    }

    /// Whether the entry may be sent `wait` after `now`. `filled_at` is the time
    /// of the lead's fill. Without a wait this is the last look.
    pub fn allows(
        &self,
        filled_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        wait: Duration,
    ) -> Result<(), SkipReason> {
        let wait = TimeDelta::from_std(wait).ok();
        // A time that does not exist is too late.
        let at = wait.and_then(|wait| now.checked_add_signed(wait));
        let at = at.ok_or(SkipReason::TooLate)?;
        self.allows_at(filled_at, at)?;
        // It can become known during the wait.
        let is_told_later = self.market.is_none() && at > now;
        let of = Contract {
            instrument: Some(&self.copy.key.instrument),
            market: self.market.as_ref(),
        };
        match is_told_later || self.is_paper || is_open(of, Purpose::Entry, at, &self.days) {
            true => Ok(()),
            // The broker could keep the order for the next day.
            false => Err(SkipReason::MarketClosed),
        }
    }

    fn allows_at(
        &self,
        filled_at: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<(), SkipReason> {
        let copy = &self.copy;
        let setup = self.setup.as_ref().ok_or(SkipReason::SetupPaused)?;
        let follower = follower_of(setup, copy).ok_or(SkipReason::FollowerStopped)?;
        check_state(setup, follower, at)?;
        if self.is_unclear {
            return Err(SkipReason::LeadPositionUnclear);
        }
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
        // One that nobody knows is not sold either.
        match cover_of(book, copy, &follower.size, &self.contracts, india::day(at)) {
            Cover::Missing | Cover::Unknown => return Err(SkipReason::CoverMissed),
            // Whoever sends it has waited for the one that was on its way then.
            Cover::Enough | Cover::OnItsWay => {}
        }
        check_delay(follower, filled_at, at)
    }

    /// Whether it is a sold option, and a bought one that belongs to it has not
    /// ended yet.
    pub fn waits_for_cover(&self, now: DateTime<Utc>) -> bool {
        let (copy, today) = (&self.copy, india::day(now));
        let setup = self.setup.as_ref();
        let follower = setup.and_then(|setup| follower_of(setup, copy));
        let cover =
            self.book.as_ref().zip(follower).map(|(book, follower)| {
                cover_of(book, copy, &follower.size, &self.contracts, today)
            });
        cover == Some(Cover::OnItsWay)
    }
}

fn follower_of<'a>(setup: &'a Setup, copy: &Copy) -> Option<&'a Follower> {
    let mut followers = setup.followers.iter();
    followers.find(|row| row.account == copy.follower)
}

async fn contracts_for(ctx: &Ctx, book: &Book, copy: &Copy, size: &Size) -> Contracts {
    let own = contracts_now(ctx, std::slice::from_ref(&copy.key.instrument));
    if own.values().any(Option::is_none) {
        // It is no option, and waits for nothing.
        return own;
    }
    let today = india::day(ctx.clock.now());
    let asked = contracts_to_cover(book, copy, size, today);
    match copy.side {
        // Nobody waits for them when a sold one lacks nothing.
        Side::Sell if !asked.is_empty() => contracts_of(ctx, &asked).await,
        _ => Contracts::new(),
    }
}
