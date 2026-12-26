//! Running the copies of a step in the right order.

use std::future::Future;

use tradinx_core::{Copy, CopyKind, CopyState};

use super::super::entries::save::find;
use super::super::entries::send_entries;
use super::super::Ctx;
use super::finish::{finish, why_dropped, Ending, Finished};
use super::lanes::{Entered, Turn};
use super::prepare::{plan, settle_before};
use super::send::send;
use crate::store::StoreError;

/// Sends entries and exits, and gives them back as they are saved at the end,
/// in the same order. Give the copies of a step here in their own order, one
/// step after the other. The call itself decides what waits for what, not the
/// first poll, and the work goes on when nobody waits for the answer.
///
/// An exit waits for the exits of its follower and position that were given
/// before it, and so does an entry. Nothing else waits.
pub fn run_copies(ctx: &Ctx, copies: &[Copy]) -> impl Future<Output = Vec<Copy>> + Send + 'static {
    let (mut free, mut running) = (Vec::new(), Vec::new());
    for copy in copies {
        let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
        match ctx.lanes.last(copy).filter(|_| !is_exit) {
            _ if is_exit => running.push(tokio::spawn(run_exit(ctx, copy))),
            Some(turn) => running.push(tokio::spawn(send_after(ctx.clone(), copy.clone(), turn))),
            None => free.push(copy.clone()),
        }
    }
    let owner = ctx.clone();
    // All in one request.
    let sent = tokio::spawn(async move { send_entries(&owner, &free).await });
    let (ctx, copies) = (ctx.clone(), copies.to_vec());
    async move {
        for one in running {
            log_broken(one.await.map(|_| ()));
        }
        log_broken(sent.await.map(|_| ()));
        let mut newest = Vec::new();
        for copy in copies {
            newest.push(find(&ctx, &copy.id).await.unwrap_or(copy));
        }
        newest
    }
}

/// By then other entries of the fill have been sent, so it goes alone, with a
/// key of its own and with all checks made again.
async fn send_after(ctx: Ctx, entry: Copy, turn: Turn) -> Copy {
    turn.wait().await;
    let sent = send_entries(&ctx, std::slice::from_ref(&entry)).await;
    sent.into_iter().next().unwrap_or(entry)
}

/// Runs an exit to its end, and after it the exits that it leads to. Gives it
/// back as it is saved then. It takes its place in the line at once, and goes on
/// when nobody waits for the answer. One that is running already is not run
/// twice.
///
/// It comes back open when it could not be saved. `follow_exits` goes on with
/// it.
pub fn run_exit(ctx: &Ctx, copy: &Copy) -> impl Future<Output = Copy> + Send + 'static {
    let entered = ctx.lanes.enter(copy);
    let (owner, id) = (ctx.clone(), copy.id.clone());
    let running = tokio::spawn(async move { run_line(&owner, id, entered).await });
    let (ctx, copy) = (ctx.clone(), copy.clone());
    async move {
        log_broken(running.await);
        find(&ctx, &copy.id).await.unwrap_or(copy)
    }
}

fn log_broken(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result {
        tracing::error!(%error, "work on copies broke off");
    }
}

async fn run_line(ctx: &Ctx, id: String, entered: Entered) {
    let (mut id, mut entered) = (id, entered);
    loop {
        let mut place = match entered {
            Entered::New(place) => place,
            Entered::Running(turn) => return turn.wait().await,
        };
        place.wait().await;
        let next = match work(ctx, &id).await {
            Ok(finished) => finished.and_then(|finished| finished.next),
            Err(error) => {
                tracing::error!(copy = id, %error, "an exit stopped before its end");
                None
            }
        };
        let Some(next) = next else {
            return;
        };
        // Before this place is given up, so that no entry gets between them.
        entered = ctx.lanes.enter(&next);
        id = next.id;
    }
}

/// None when somebody else has ended it.
async fn work(ctx: &Ctx, id: &str) -> Result<Option<Finished>, StoreError> {
    let exit = find(ctx, id).await?;
    if exit.state == CopyState::Pending {
        let setup = ctx.store.setup(&ctx.user, &exit.setup_id).await?;
        if let Some(reason) = why_dropped(&exit, setup.as_ref()) {
            return finish(ctx, &exit, Ending::Dropped(reason)).await.map(Some);
        }
        settle_before(ctx, &exit).await?;
        if let Some(finished) = plan(ctx, &exit).await? {
            return Ok(Some(finished));
        }
    }
    if find(ctx, id).await?.state != CopyState::Sent {
        return Ok(None);
    }
    let (exit, ending) = send(ctx, id).await?;
    finish(ctx, &exit, ending).await.map(Some)
}
