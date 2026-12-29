//! Whether an exit that the user asks for fits what the account holds.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_core::{open_units, Copy, Side};

use super::super::exits::{behind, most_of};
use super::done::Position;
use super::exit_now::{ExitAsked, Planned};
use super::numbers::Unfit;
use super::state::UserLoop;
use crate::alerts::SavedAlert;
use crate::open::copied_units;
use crate::store::StoreError;

/// The clocks of a broker and of this computer can differ by this much.
const CLOCKS_DIFFER: TimeDelta = TimeDelta::minutes(1);

impl UserLoop {
    /// None when the account has what the setups count, and nobody else has closed
    /// anything there since the units were to be exited.
    pub(super) async fn unfit(
        &self,
        alert: &SavedAlert,
        planned: &[Planned],
        position: &Position,
    ) -> Result<Option<Unfit>, StoreError> {
        let since = self.due_since(alert, position).await?;
        let of_side = |side: Side| {
            let same = planned.iter().filter(|one| one.exit.side == side);
            let units: i64 = same.map(Planned::units).sum();
            (side, units)
        };
        let exits = [Side::Sell, Side::Buy].map(of_side);
        self.unfit_since(position, &exits, since).await
    }

    /// The same for all that is copied there. These units were not to be exited yet, so
    /// what counts are the orders since the last one was copied.
    pub(super) async fn unfit_of_all(
        &self,
        position: &Position,
    ) -> Result<Option<Unfit>, StoreError> {
        let (account, key) = (&position.account, &position.key);
        let (counted, on_the_way) = self.counted_there(position).await?;
        let side = match counted > 0 {
            true => Side::Sell,
            false => Side::Buy,
        };
        let since = (self.ctx.known).copied_since(account, (key, side), self.ctx.clock.now());
        // Those on their way are exited already, and their orders are our own.
        let exits = [(side, (counted.abs() - on_the_way).max(0))];
        self.unfit_since(position, &exits, since).await
    }

    /// `exits` are the units to exit of each side.
    async fn unfit_since(
        &self,
        position: &Position,
        exits: &[(Side, i64)],
        since: DateTime<Utc>,
    ) -> Result<Option<Unfit>, StoreError> {
        let (account, key) = (&position.account, &position.key);
        let holds = position.net.unwrap_or(0);
        let (would_count, on_the_way) = self.counted_there(position).await?;
        let is_short = |(side, units): &(Side, i64)| {
            let held = -side.sign() * holds;
            held < *units || held < -side.sign() * would_count - on_the_way
        };
        let exits = exits.iter().filter(|(_, units)| *units > 0);
        let closed = |(side, _): &(Side, i64)| {
            let (known, now) = (&self.ctx.known, self.ctx.clock.now());
            known.closed_by_others(account, (key, *side), since - CLOCKS_DIFFER, now)
        };
        let closed_by_others: i64 = exits.clone().map(closed).sum();
        let is_unfit = closed_by_others > 0 || exits.clone().any(is_short);
        Ok(is_unfit.then(|| Unfit {
            account: account.clone(),
            key: key.clone(),
            holds,
            would_count,
            closed_by_others,
        }))
    }

    /// The same answer with the units that are really sent, by what the account held.
    pub(super) async fn sent_of(
        &self,
        (asked, exit): (ExitAsked, &Copy),
        position: &Position,
    ) -> Result<ExitAsked, StoreError> {
        let net = position.net.unwrap_or(0);
        let most = most_of(&self.ctx, exit, net).await?.unwrap_or(0);
        let units = match asked.units <= most {
            true => asked.units,
            false => most / exit.lot_size.max(1) * exit.lot_size.max(1),
        };
        Ok(ExitAsked { units, ..asked })
    }

    /// What all setups count of a position, and how much of it an order can have closed
    /// already without anybody knowing it yet.
    async fn counted_there(&self, position: &Position) -> Result<(i64, i64), StoreError> {
        let (account, key) = (&position.account, &position.key);
        let books = self.ctx.store.newer_books(&self.ctx.user, BTreeMap::new());
        let books = books.await?.rows;
        let books = books.iter().map(|row| &row.book);
        let counted = books.clone().map(|book| copied_units(book, account, key));
        let on_the_way = books.map(|book| {
            let open = open_units(book, None, account, key);
            open.exiting + open.in_doubt.iter().map(|(_, units)| *units).sum::<i64>()
        });
        let open = self.ctx.store.open_alerts(&self.ctx.user).await?;
        let counted = counted.sum::<i64>() + behind(&open, account, key);
        Ok((counted, on_the_way.sum()))
    }

    /// Since when the user can have known that these units are to be exited. An alert
    /// closes and opens again with each exit that is tried, so the first exit of today
    /// that did not close all counts too.
    async fn due_since(
        &self,
        alert: &SavedAlert,
        position: &Position,
    ) -> Result<DateTime<Utc>, StoreError> {
        let (now, place) = (self.ctx.clock.now(), (&position.account, &position.key));
        let exits = self.ctx.store.exits_of_today(&self.ctx.user, place, now);
        let exits = exits.await?.into_iter();
        let failed = exits.filter(|exit| exit.units == 0 || exit.filled_units < exit.units);
        let first = failed.map(|exit| exit.created_at).min();
        Ok(first.map_or(alert.first_at, |first| first.min(alert.first_at)))
    }
}
