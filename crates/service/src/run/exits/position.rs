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
use tradinx_core::Copy;

use super::super::entries::feed::read_orders;
use super::super::known::nets_of;
use super::super::login::with_login;
use super::super::Ctx;
use crate::alerts::{AlertKind, Solved};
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
    let net = ctx.known.net(&copy.follower, &copy.key);
    net.is_none_or(|net| is_turned(copy, net))
}

fn is_turned(copy: &Copy, net: i64) -> bool {
    net.signum() == copy.side.sign()
}

/// Reads the position until it is certainly from after the last fill.
pub async fn prove(ctx: &Ctx, copy: &Copy) -> Proof {
    let Some(filled_at) = last_fill(ctx, copy).await else {
        return Proof::None;
    };
    let began = ctx.clock.steady();
    // The time of the position after which a new one was asked for last.
    let mut asked_after = None;
    loop {
        let (read_at, net) = read(ctx, copy).await;
        if read_at.is_some_and(|at| at - filled_at > LONGEST_READ) {
            if net == 0 {
                nothing_left_behind(ctx, copy).await;
            }
            return match is_turned(copy, net) {
                true => Proof::Turned,
                false => Proof::NotTurned,
            };
        }
        if asked_after != Some(read_at) {
            asked_after = Some(read_at);
            // The answer can take long, and the new position can be there
            // before it.
            tokio::spawn(refresh(ctx.clone(), copy.clone()));
        }
        if ctx.clock.steady().saturating_sub(began) >= LONGEST_LOOK {
            return Proof::None;
        }
        ctx.clock.pause(READ_EVERY).await;
    }
}

/// The account holds nothing of the position, so it has no units from before the
/// setup was turned on again either.
async fn nothing_left_behind(ctx: &Ctx, copy: &Copy) {
    let solved = Solved {
        kinds: vec![AlertKind::LeftBehind],
        account: copy.follower.clone(),
        key: Some(copy.key.clone()),
        setup_id: None,
        copy_id: None,
    };
    if let Err(error) = ctx.store.solve_alerts(&ctx.user, &solved).await {
        tracing::warn!(copy = copy.id, %error, "an alert that is over stays open");
    }
}

/// The position as Cirrus has it, and when that was read from the broker.
async fn read(ctx: &Ctx, copy: &Copy) -> (Option<DateTime<Utc>>, i64) {
    let (cirrus, account) = (&ctx.cirrus, &copy.follower);
    let call = |token| async move { cirrus.positions(&token, account).await };
    match with_login(ctx, call).await {
        Ok(Some(positions)) => {
            let net = nets_of(&positions.data).get(&copy.key).copied();
            (positions.updated_at, net.unwrap_or(0))
        }
        Ok(None) => (None, 0),
        Err(error) => {
            tracing::warn!(copy = copy.id, %error, "the position was not read");
            (None, 0)
        }
    }
}

async fn refresh(ctx: Ctx, copy: Copy) {
    ask_to_refresh(&ctx, &copy).await;
}

/// Asks Cirrus to read the account from the broker again. False when it did not
/// take that.
pub async fn ask_to_refresh(ctx: &Ctx, copy: &Copy) -> bool {
    let (cirrus, account) = (&ctx.cirrus, &copy.follower);
    let ask = |token| async move { cirrus.refresh(&token, account).await };
    let asked = with_login(ctx, ask).await;
    if let Err(error) = &asked {
        tracing::warn!(copy = copy.id, %error, "the account was not read again");
    }
    asked.is_ok()
}

/// When the last fill of the position was. The start of the day when there was
/// none today, and None when nobody knows.
async fn last_fill(ctx: &Ctx, copy: &Copy) -> Option<DateTime<Utc>> {
    let (known, account) = (&ctx.known, &copy.follower);
    if !known.has_order_book(account) && !read_orders(ctx, account).await {
        return None;
    }
    let filled_at = known.last_fill(account, &copy.key);
    Some(filled_at.unwrap_or_else(|| india::midnight(ctx.clock.now())))
}

/// True when the broker's positions had time to take in the last fill before
/// the last try was sent.
pub async fn is_long_after_fill(ctx: &Ctx, copy: &Copy) -> bool {
    let sent_at = copy.tries.last().map(|last| last.sent_at);
    let filled_at = last_fill(ctx, copy).await;
    let times = sent_at.zip(filled_at);
    times.is_some_and(|(sent_at, filled_at)| sent_at - filled_at > POSITIONS_LAG)
}
