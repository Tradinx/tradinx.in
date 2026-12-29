//! What the user says, compared with what the accounts hold.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::join_all;
use tradinx_cirrus::OrderData;
use tradinx_core::{AccountId, Book, PositionKey};

use super::super::super::exits::new_net;
use super::super::super::orders::product;
use super::super::super::Ctx;
use super::super::state::UserLoop;
use super::{Change, DoneError, Next, Unfit};
use crate::alerts::{Alert, AlertKind, SavedAlert};
use crate::open::copied_units;
use crate::store::StoreError;

/// A position as it was read.
pub struct Position {
    pub account: AccountId,
    pub key: PositionKey,
    /// With its sign. None when nobody can say.
    pub net: Option<i64>,
    /// All that the orders of the position had filled when it was asked for.
    pub filled: i64,
}

pub async fn read_all(ctx: &Ctx, places: Vec<(AccountId, PositionKey)>) -> Vec<Position> {
    let reads = places.into_iter().map(|(account, key)| async move {
        let filled = filled(ctx, &account, &key);
        Position {
            net: new_net(ctx, &account, &key).await,
            account,
            key,
            filled,
        }
    });
    join_all(reads).await
}

/// More fills since a position was read mean that it is an old one.
fn filled(ctx: &Ctx, account: &AccountId, key: &PositionKey) -> i64 {
    let is_own = |row: &OrderData| {
        row.instrument_token == key.instrument && product(row.product).ok() == Some(key.product)
    };
    let orders = ctx.known.orders(account).into_iter();
    orders.filter(is_own).map(|row| row.filled_qty).sum()
}

/// What an alert names of an earlier book, with its sign. No book has it.
fn behind(open: &[SavedAlert], account: &AccountId, key: &PositionKey) -> i64 {
    let parts = open.iter().flat_map(|row| &row.parts);
    let own = parts.filter(|part| {
        part.kind == AlertKind::LeftBehind
            && part.account.as_ref() == Some(account)
            && part.key.as_ref() == Some(key)
    });
    let units = |part: &Alert| {
        let units = part.units.unwrap_or(0);
        match part.is_sold {
            true => -units,
            false => units,
        }
    };
    own.map(units).sum()
}

/// Whether an account holds more than the setups would count: then units that are said
/// to be gone are still there, or it has others. `counted` and `after` are what they
/// count now and afterwards.
pub fn is_too_much(net: i64, counted: i64, after: i64) -> bool {
    match counted > after {
        true => net > after,
        false => net < after,
    }
}

impl UserLoop {
    /// None when it fits.
    pub(super) async fn compare(
        &self,
        change: &Change,
        open: &[SavedAlert],
        read: Option<&[Position]>,
    ) -> Result<Option<Next>, StoreError> {
        let places = change.places();
        let Some(read) = read else {
            let is_away = |(account, _): &(AccountId, PositionKey)| self.away.contains_key(account);
            if places.iter().any(is_away) || self.has_no_access().await {
                return Ok(Some(DoneError::PositionUnknown.into()));
            }
            return Ok(Some(Next::Read(places)));
        };
        let books = self.ctx.store.newer_books(&self.ctx.user, BTreeMap::new());
        let books: Vec<Book> = books.await?.rows.into_iter().map(|row| row.book).collect();
        let mut unfit = Vec::new();
        for (account, key) in places {
            let mut own = read.iter();
            let own = own.find(|row| row.account == account && row.key == key);
            let Some((position, net)) = own.and_then(|row| Some((row, row.net?))) else {
                return Ok(Some(DoneError::PositionUnknown.into()));
            };
            if filled(&self.ctx, &account, &key) != position.filled {
                return Ok(Some(Next::Read(change.places())));
            }
            let units = |book: &Book| copied_units(book, &account, &key);
            let counted = books.iter().map(units).sum::<i64>() + behind(open, &account, &key);
            let changed = change.books.iter();
            let gone = changed.map(|(before, after)| units(before) - units(after));
            let would_count = counted - gone.sum::<i64>();
            if is_too_much(net, counted, would_count) {
                unfit.push(Unfit {
                    account,
                    key,
                    holds: net,
                    would_count,
                });
            }
        }
        Ok((!unfit.is_empty()).then(|| DoneError::DoesNotFit(unfit).into()))
    }
}

impl Change {
    /// The positions with units that leave a book.
    fn places(&self) -> Vec<(AccountId, PositionKey)> {
        let is_less = |claim: &&super::Claim| {
            let units = |book: &Book| copied_units(book, &claim.account, &claim.key);
            let mut books = self.books.iter();
            books.any(|(before, after)| units(before) != units(after))
        };
        let places = self.claims.iter().filter(is_less);
        let places = places.map(|claim| (claim.account.clone(), claim.key.clone()));
        places.collect::<BTreeSet<_>>().into_iter().collect()
    }
}
