//! What the account really holds.
//!
//! The feed proves nothing about it. Its messages carry no time, and Cirrus
//! sends old quantities again with each move of a price. So a position that
//! looks flat is exited all the same: Cirrus reads it from the broker at that
//! moment, closes no more than there is and says when it is flat. But Cirrus
//! closes whatever side there is, and one that has turned is the user's own. So
//! one that looks turned is read first, together with the time it is from, and
//! so is one of which nobody has said anything.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_core::{AccountId, Copy, PositionKey};

use super::super::entries::feed::read_orders;
use super::super::known::{nets_of, Nets};
use super::super::login::with_login;
use super::super::Ctx;
use super::told::nothing_left_behind;
use crate::india;

/// How long to look for a position that is new enough.
const LONGEST_LOOK: Duration = Duration::from_secs(10);
const READ_EVERY: Duration = Duration::from_secs(1);
/// Between two looks at what the feed has brought.
pub const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Cirrus writes down when a read of the positions ended. One that began before
/// a fill can end this long after it.
const LONGEST_READ: TimeDelta = TimeDelta::seconds(2);
/// The positions of a broker can be behind its orders for this long.
const POSITIONS_LAG: TimeDelta = TimeDelta::seconds(5);

type Place<'a> = (&'a AccountId, &'a PositionKey);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// It is on the side that the exit closes, or flat.
    NotTurned,
    Turned,
    /// Nobody can say.
    None,
}

/// True when the position may be on the other side: that is the last thing that
/// the feed said, which can be old, or it has said nothing since the start or
/// since the connection was lost.
pub fn may_be_turned(ctx: &Ctx, copy: &Copy) -> bool {
    if copy.key.product.is_owned() {
        return false;
    }
    let net = ctx.known.net(&copy.follower, &copy.key);
    net.is_none_or(|net| is_turned(copy, net))
}

fn is_turned(copy: &Copy, net: i64) -> bool {
    net.signum() == copy.side.sign()
}

/// Whether an exit can close units of the user now.
pub async fn prove(ctx: &Ctx, copy: &Copy) -> Proof {
    // The broker sells no more shares than there are.
    if copy.key.product.is_owned() {
        return Proof::NotTurned;
    }
    match net_now(ctx, copy).await {
        None => Proof::None,
        Some(net) if is_turned(copy, net) => Proof::Turned,
        Some(_) => Proof::NotTurned,
    }
}

/// Reads the position until it is certainly from after the last fill. None when
/// nobody can say.
pub async fn net_now(ctx: &Ctx, copy: &Copy) -> Option<i64> {
    let net = net_of(ctx, (&copy.follower, &copy.key), false).await?;
    if net == 0 {
        end_left_behind(ctx, copy).await;
    }
    Some(net)
}

/// The same for somebody who has just traded in another app: the broker is asked
/// again, whatever is known.
pub async fn new_net(ctx: &Ctx, account: &AccountId, key: &PositionKey) -> Option<i64> {
    net_of(ctx, (account, key), true).await
}

async fn net_of(ctx: &Ctx, place: Place<'_>, is_asked_anew: bool) -> Option<i64> {
    let filled_at = last_fill(ctx, place).await?;
    let nets = nets_since(ctx, place.0, filled_at, is_asked_anew).await?;
    let net = nets.get(place.1).copied().unwrap_or(0);
    match place.1.product.is_owned() {
        true => Some(net.max(0) + holding_of(ctx, place).await?),
        false => Some(net),
    }
}

/// Shares from before today. What was sold of them today has left them already, and
/// makes the position of the day negative.
async fn holding_of(ctx: &Ctx, (account, key): Place<'_>) -> Option<i64> {
    let cirrus = &ctx.cirrus;
    let call = |token| async move { cirrus.holdings(&token, account).await };
    match with_login(ctx, call).await {
        Ok(rows) => {
            let own = rows?.into_iter();
            let own = own.filter(|row| row.instrument_token == key.instrument);
            Some(own.map(|row| row.quantity).sum())
        }
        Err(error) => {
            tracing::warn!(account = account.0, %error, "the holdings were not read");
            None
        }
    }
}

/// All positions of the follower, read from the broker after the last try of this
/// exit was sent.
pub async fn nets_since_try(ctx: &Ctx, copy: &Copy) -> Option<Nets> {
    let sent_at = copy.tries.last()?.sent_at;
    nets_since(ctx, &copy.follower, sent_at, false).await
}

async fn nets_since(
    ctx: &Ctx,
    account: &AccountId,
    since: DateTime<Utc>,
    is_asked_anew: bool,
) -> Option<Nets> {
    let began = ctx.clock.steady();
    let mut first = None;
    // The time of the position after which a new one was asked for last.
    let mut asked_after = None;
    loop {
        let (read_at, nets) = read(ctx, account).await;
        let is_new = !is_asked_anew || read_at > *first.get_or_insert(read_at);
        if is_new && read_at.is_some_and(|at| at - since > LONGEST_READ) {
            return Some(nets);
        }
        if asked_after != Some(read_at) {
            asked_after = Some(read_at);
            // The answer can take long, and the new position can be there
            // before it.
            tokio::spawn(refresh(ctx.clone(), account.clone()));
        }
        if ctx.clock.steady().saturating_sub(began) >= LONGEST_LOOK {
            return None;
        }
        ctx.clock.pause(READ_EVERY).await;
    }
}

async fn end_left_behind(ctx: &Ctx, copy: &Copy) {
    let solved = nothing_left_behind(copy);
    if let Err(error) = ctx.store.solve_alerts(&ctx.user, &solved).await {
        tracing::warn!(copy = copy.id, %error, "an alert that is over stays open");
    }
}

/// The positions as Cirrus has them, and when they were read from the broker.
async fn read(ctx: &Ctx, account: &AccountId) -> (Option<DateTime<Utc>>, Nets) {
    let cirrus = &ctx.cirrus;
    let call = |token| async move { cirrus.positions(&token, account).await };
    match with_login(ctx, call).await {
        Ok(Some(positions)) => (positions.updated_at, nets_of(&positions.data)),
        Ok(None) => (None, Nets::new()),
        Err(error) => {
            tracing::warn!(account = account.0, %error, "the positions were not read");
            (None, Nets::new())
        }
    }
}

async fn refresh(ctx: Ctx, account: AccountId) {
    ask_to_refresh(&ctx, &account).await;
}

/// Asks Cirrus to read the account from the broker again. False when it did not
/// take that.
pub async fn ask_to_refresh(ctx: &Ctx, account: &AccountId) -> bool {
    let cirrus = &ctx.cirrus;
    let ask = |token| async move { cirrus.refresh(&token, account).await };
    let asked = with_login(ctx, ask).await;
    if let Err(error) = &asked {
        tracing::warn!(account = account.0, %error, "the account was not read again");
    }
    asked.is_ok()
}

/// When the last fill of the position was. The start of the day when there was
/// none today, and None when nobody knows.
async fn last_fill(ctx: &Ctx, (account, key): Place<'_>) -> Option<DateTime<Utc>> {
    let known = &ctx.known;
    if !known.has_order_book(account) && !read_orders(ctx, account).await {
        return None;
    }
    let now = ctx.clock.now();
    let filled_at = known.last_fill(account, key, now);
    Some(filled_at.unwrap_or_else(|| india::midnight(now)))
}

/// True when the broker's positions had time to take in the last fill before
/// the last try was sent.
pub async fn is_long_after_fill(ctx: &Ctx, copy: &Copy) -> bool {
    let sent_at = copy.tries.last().map(|last| last.sent_at);
    let filled_at = last_fill(ctx, (&copy.follower, &copy.key)).await;
    let times = sent_at.zip(filled_at);
    times.is_some_and(|(sent_at, filled_at)| sent_at - filled_at > POSITIONS_LAG)
}
