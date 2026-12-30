//! An entry never closes units that are not copied. The account has one position, so an
//! entry against units of the user, or against those of an earlier book, would close
//! them, and nothing would be copied.

use std::collections::BTreeMap;

use tradinx_core::{Copy, CopyState, SkipReason};

use super::super::exits::position::new_net;
use super::super::texts;
use super::super::Ctx;
use super::save::skip;
use super::send::{Ended, Sending};
use crate::open::copied_units;
use crate::store::StoreError;

/// Whether the account is on the other side by what was told of it last. That can be old,
/// and then it is read. Nothing is asked for an account that is flat or on the same side,
/// nor for one that must be so after an exit of our own and only shows it late.
pub(super) fn is_against(ctx: &Ctx, copy: &Copy) -> bool {
    let net = ctx.known.net(&copy.follower, &copy.key);
    if net.is_none() {
        tracing::warn!(
            copy = copy.id,
            "an entry goes without a look at the position"
        );
    }
    net.is_some_and(|net| against(copy, not_late(ctx, copy, net)) > 0)
}

/// What the account holds when it shows `net`: without what an exit of our own has just
/// closed there.
fn not_late(ctx: &Ctx, copy: &Copy, net: i64) -> i64 {
    let now = ctx.clock.now();
    let expected = ctx.known.net_after_exit(&copy.follower, &copy.key, now);
    match expected {
        Some(expected) if against(copy, expected) < against(copy, net) => expected,
        _ => net,
    }
}

/// Units that this entry would close. Nobody is short in shares: a position below 0 says
/// that some from before today were sold.
fn against(copy: &Copy, net: i64) -> i64 {
    if copy.key.product.is_owned() {
        return 0;
    }
    (-net * copy.side.sign()).max(0)
}

impl Sending<'_> {
    /// Gives the entry back when no units are in its way, or when nobody can say that. An
    /// exit of our own can have closed them a moment ago, so the position is read anew
    /// before the entry is left out. Only this entry waits for that.
    pub(super) async fn look_for_own_units(&self, copy: Copy) -> Result<Copy, Ended> {
        let ctx = self.ctx;
        if !is_against(ctx, &copy) {
            return Ok(copy);
        }
        let net = new_net(ctx, &copy.follower, &copy.key).await;
        let Some(net) = net.filter(|net| against(&copy, *net) > 0) else {
            if net.is_none() {
                tracing::warn!(copy = copy.id, "an entry goes, the position was not read");
            }
            return Ok(copy);
        };
        let units = match copied(ctx, &copy).await {
            Ok(copied) => against(&copy, not_late(ctx, &copy, net) - copied),
            Err(error) => {
                tracing::warn!(copy = copy.id, %error, "an entry goes, the books were not read");
                0
            }
        };
        if units == 0 {
            return Ok(copy);
        }
        let ended = skip(ctx, &copy, SkipReason::HoldsOtherSide).await;
        if ended.state == CopyState::Skipped {
            ctx.raise(texts::own_units(&ended, units)).await;
        }
        Err(Box::new(ended))
    }
}

/// What all books count of the position.
async fn copied(ctx: &Ctx, copy: &Copy) -> Result<i64, StoreError> {
    let books = ctx.store.newer_books(&ctx.user, BTreeMap::new()).await?;
    let books = books.rows.iter().map(|row| &row.book);
    let units = books.map(|book| copied_units(book, &copy.follower, &copy.key));
    Ok(units.sum())
}
