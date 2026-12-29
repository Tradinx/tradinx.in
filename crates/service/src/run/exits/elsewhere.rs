//! What an account holds of a position for this setup only. It has one position, and other
//! setups can count units of it: an account that has left one setup for another keeps its
//! copied units in the book of the first one.

use std::collections::BTreeMap;

use tradinx_core::{AccountId, Copy, PositionKey};

use super::super::Ctx;
use crate::alerts::{Alert, AlertKind, SavedAlert};
use crate::open::copied_units;
use crate::store::StoreError;

/// The most that this exit may close when the account holds `net`: not what the books of
/// the other setups count on that side, or an alert about an earlier book names. None for
/// an account that is flat or has turned: then the request finds nothing, and its answer
/// says so for everything else that is open too.
pub async fn most_of(ctx: &Ctx, exit: &Copy, net: i64) -> Result<Option<i64>, StoreError> {
    let against = |units: i64| (-exit.side.sign() * units).max(0);
    let held = against(net);
    if held == 0 {
        return Ok(None);
    }
    let (account, key) = (&exit.follower, &exit.key);
    let books = ctx.store.newer_books(&ctx.user, BTreeMap::new()).await?;
    let books = books.rows.iter().map(|row| &row.book);
    let others = books.filter(|book| book.setup_id != exit.setup_id);
    let others = others.map(|book| against(copied_units(book, account, key)));
    let open = ctx.store.open_alerts(&ctx.user).await?;
    let elsewhere = others.sum::<i64>() + against(behind(&open, account, key));
    Ok(Some((held - elsewhere).max(0)))
}

/// What an alert names of an earlier book, with its sign. No book has it.
pub fn behind(open: &[SavedAlert], account: &AccountId, key: &PositionKey) -> i64 {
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
