//! What the account really holds, looked at before every try. An exit at Cirrus
//! closes whatever position there is, so one that has turned must never be
//! sent: it is the user's own.

use std::time::Duration;

use tradinx_core::{Copy, Side};

use super::super::login::with_login;
use super::super::Ctx;

/// How long to wait for a new position after asking for it.
const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// Between two looks at what the feed has brought.
pub const LOOK_EVERY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    /// Units that the exit can close. None when it is not certain how many,
    /// and then Cirrus caps the exit.
    Expected(Option<i64>),
    Flat,
    Turned,
    /// Flat, turned or not known, but older than the last fill.
    NotCertain,
}

/// As it is known now. A position on the expected side is good however old it
/// is.
pub fn holds(ctx: &Ctx, copy: &Copy) -> Holds {
    let Some(position) = ctx.known.position(&copy.follower, &copy.key) else {
        return Holds::NotCertain;
    };
    let units = match copy.side {
        Side::Sell => position.net,
        Side::Buy => -position.net,
    };
    match units {
        1.. => Holds::Expected(position.is_new.then_some(units)),
        _ if !position.is_new => Holds::NotCertain,
        0 => Holds::Flat,
        _ => Holds::Turned,
    }
}

/// The same, but when it is not certain, Cirrus is asked once to read the
/// position again.
pub async fn certain_holds(ctx: &Ctx, copy: &Copy) -> Holds {
    let now = holds(ctx, copy);
    if now != Holds::NotCertain {
        return now;
    }
    ctx.known.ask_anew(&copy.follower, &copy.key);
    let (cirrus, account) = (&ctx.cirrus, &copy.follower);
    let ask = |token| async move { cirrus.refresh(&token, account).await };
    if let Err(error) = with_login(ctx, ask).await {
        // The feed may bring a new one all the same.
        tracing::warn!(copy = copy.id, %error, "the position was not read again");
    }
    let began = ctx.clock.steady();
    loop {
        let now = holds(ctx, copy);
        let passed = ctx.clock.steady().saturating_sub(began);
        if now != Holds::NotCertain || passed >= LONGEST_WAIT {
            return now;
        }
        ctx.clock.pause(LOOK_EVERY).await;
    }
}
