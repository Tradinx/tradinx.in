//! One more try for units whose exit the broker has rejected. The margin can be
//! enough once the other exits of the follower have ended. The user is told at once
//! all the same, and that alert ends with the exit.

use std::time::Duration;

use tradinx_core::Copy;

use super::super::calendar::is_open;
use super::super::hours::Purpose;
use super::super::market::market_now;
use super::super::user::owed::{give, Given};
use super::super::Ctx;
use super::run::start_exit;
use crate::store::StoreError;

/// So long the other exits of the follower have. Without others it is the time in
/// which a margin that has just become free is counted.
pub(in crate::run) const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// How often the book can have changed while the exit was being saved.
const CONFLICTS: usize = 5;
/// In the ID of an exit that is the second one.
pub(in crate::run) const AGAIN: &str = "again";

/// Gives nothing for units that the user has asked to exit: see `leaving_again`. Goes on
/// beside everything else. After a restart all that is owed is asked for
/// anyway.
pub fn try_again(ctx: &Ctx, rejected: &Copy) {
    let (ctx, rejected) = (ctx.clone(), rejected.clone());
    tokio::spawn(async move {
        tokio::select! {
            () = ctx.clock.pause(LONGEST_WAIT) => {}
            () = others_have_ended(&ctx, &rejected) => {}
        }
        if let Err(error) = give_again(&ctx, &rejected).await {
            tracing::error!(copy = rejected.id, %error, "a rejected exit was not tried again");
        }
    });
}

/// `give` ends its IDs with this word, the version of the book and the time.
pub fn is_second(copy: &Copy) -> bool {
    copy.id.rsplit(':').nth(2) == Some(AGAIN)
}

/// Never when there are none.
async fn others_have_ended(ctx: &Ctx, rejected: &Copy) {
    let Some(mut other) = ctx.lanes.beside(rejected) else {
        return std::future::pending().await;
    };
    loop {
        other.wait().await;
        match ctx.lanes.beside(rejected) {
            Some(next) => other = next,
            None => return,
        }
    }
}

/// What is owed by then, which can be nothing. It is an exit like any other, so
/// everything is checked anew.
async fn give_again(ctx: &Ctx, rejected: &Copy) -> Result<(), StoreError> {
    let instrument = &rejected.key.instrument;
    let market = market_now(ctx, instrument);
    if !is_open(
        ctx,
        &rejected.follower,
        instrument,
        market.as_ref(),
        Purpose::Exit,
    ) {
        return Ok(());
    }
    let (setup_id, account) = (rejected.setup_id.clone(), rejected.follower.clone());
    let owed = (setup_id, account, rejected.key.clone());
    for _ in 0..CONFLICTS {
        match give(ctx, &owed, AGAIN).await {
            Err(StoreError::Conflict) => {}
            Err(error) => return Err(error),
            Ok(Given::Done(Some(exit))) => {
                start_exit(ctx, &exit);
                return Ok(());
            }
            // Another exit of these units is on its way, or nothing is owed.
            Ok(Given::Later | Given::Done(None)) => return Ok(()),
        }
    }
    Err(StoreError::Conflict)
}
