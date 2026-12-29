//! Finding out that a lost exit was never placed.
//!
//! Cirrus remembers a key for ten minutes. Until then the request could still
//! be carried out. After that, a whole order book without any order that could
//! have come out of it shows that there is none, and its units can be exited
//! again. That only holds for an order book that Cirrus has read from the
//! broker since: an older one can miss the order.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_cirrus::{Need, OrderData};
use tradinx_core::{Copy, CopyState};

use super::super::entries::feed::read_order_rows;
use super::super::entries::matching::{filled_of, is_over};
use super::super::entries::save::{find, Tries};
use super::super::login::with_login;
use super::super::orders::product;
use super::super::Ctx;
use super::count::{count_exit, save_known};
use super::position::ask_to_refresh;
use super::progress::{is_counted, is_of, is_side};
use super::search::{is_known, search_given_up, CLOCKS_DIFFER_BY};
use crate::store::StoreError;

/// After the first send of the last try.
const FORGOTTEN_AFTER: TimeDelta = TimeDelta::minutes(10);
/// A read of the order book that ends this long after that began after it, also
/// when two clocks differ.
const LONGEST_READ: TimeDelta = TimeDelta::seconds(60);
/// Between two looks at the same exit.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// What Cirrus reads from the broker arrives a few seconds after it was asked
/// for.
const REFRESH_TAKES: Duration = Duration::from_secs(5);

const NEVER_PLACED: &str = "It never reached the broker.";

/// Looks into a lost exit when that is due. It goes on by itself.
pub fn settle_when_due(ctx: &Ctx, exit: &Copy) {
    let now = ctx.clock.now();
    let is_due = forgotten_at(exit).is_some_and(|at| now - at >= LONGEST_READ);
    if !is_due || !ctx.known.look_into_now(&exit.id, LOOK_EVERY, now) {
        return;
    }
    let (ctx, id) = (ctx.clone(), exit.id.clone());
    tokio::spawn(async move {
        if let Err(error) = settle(&ctx, &id).await {
            tracing::error!(copy = id, %error, "a lost exit was not settled");
        }
    });
}

/// From then on Cirrus does not know the key of the last try any more. None
/// when there was no try.
pub fn forgotten_at(exit: &Copy) -> Option<DateTime<Utc>> {
    exit.tries.last().map(|last| last.sent_at + FORGOTTEN_AFTER)
}

async fn settle(ctx: &Ctx, copy_id: &str) -> Result<(), StoreError> {
    let exit = find(ctx, copy_id).await?;
    if !is_read_since(ctx, &exit).await {
        if !ask_to_refresh(ctx, &exit.follower).await {
            return Ok(());
        }
        ctx.clock.pause(REFRESH_TAKES).await;
        if !is_read_since(ctx, &exit).await {
            return Ok(());
        }
    }
    // A read that did not work proves nothing.
    let Some(rows) = read_order_rows(ctx, &exit.follower).await else {
        return Ok(());
    };
    search_given_up(ctx, &exit).await?;
    // Orders that are known already can have filled without being counted, for
    // example while the database was away.
    count_exit(ctx, copy_id).await?;
    let mut tries = Tries::default();
    loop {
        match end_never_placed(ctx, copy_id, &rows).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

/// True when Cirrus has read the order book from the broker since it forgot the
/// key. False also when nobody can say.
async fn is_read_since(ctx: &Ctx, exit: &Copy) -> bool {
    let cirrus = &ctx.cirrus;
    let call = |token| async move { cirrus.accounts_for(Need::Exit, &token).await };
    let accounts = match with_login(ctx, call).await {
        Ok(accounts) => accounts,
        Err(error) => {
            tracing::warn!(copy = exit.id, %error, "the accounts were not read");
            return false;
        }
    };
    let own = accounts.iter().find(|row| row.account == exit.follower);
    let times = own
        .and_then(|row| row.last_update_at)
        .zip(forgotten_at(exit));
    times.is_some_and(|(read_at, forgotten_at)| read_at - forgotten_at >= LONGEST_READ)
}

/// `read` is the whole order book as it was just read. An order that the broker
/// has confirmed can be missing in it all the same, so what is known besides
/// counts as well.
async fn end_never_placed(ctx: &Ctx, id: &str, read: &[OrderData]) -> Result<(), StoreError> {
    let exit = find(ctx, id).await?;
    let known = ctx.known.orders(&exit.follower);
    let rows: Vec<OrderData> = read.iter().cloned().chain(known).collect();
    if exit.state != CopyState::Unknown || !is_counted(&exit, &rows) {
        return Ok(());
    }
    for row in &rows {
        if could_be(ctx, &exit, row).await? {
            return Ok(());
        }
    }
    let ended = Copy {
        state: match exit.filled_units {
            0 => CopyState::Rejected,
            _ => CopyState::PartlyCopied,
        },
        message: Some(NEVER_PLACED.to_string()),
        never_placed: (exit.units - exit.filled_units).max(0),
        ..exit.clone()
    };
    save_known(ctx, &exit, ended).await.map(|_| ())
}

/// True when the units of this exit may have been closed by this order, or may
/// still be. When in doubt it is true: the units would be sold twice.
async fn could_be(ctx: &Ctx, exit: &Copy, row: &OrderData) -> Result<bool, StoreError> {
    if is_of(exit, row) {
        // What it has filled is counted, see `is_counted`.
        return Ok(!is_over(row));
    }
    let Some(last) = exit.tries.last() else {
        return Ok(false);
    };
    let other_app = |app: &str| app != ctx.own_app;
    let is_other = row.instrument_token != exit.key.instrument
        || product(row.product).is_ok_and(|product| product != exit.key.product)
        || !is_side(exit, row)
        || row.created_at < last.sent_at - CLOCKS_DIFFER_BY
        || row.client_tag.is_some()
        || row.partner_client_id.as_deref().is_some_and(other_app)
        || is_over(row) && filled_of(row) == 0;
    if is_other {
        return Ok(false);
    }
    Ok(!is_known(ctx, exit, [row].into_iter()).await?)
}
