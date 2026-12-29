//! Running the copies of a step in the right order.

use std::future::Future;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::{timeout_at, Instant};
use tradinx_core::{Copy, CopyKind, CopyState};

use super::super::broken::why;
use super::super::entries::feed::read_orders;
use super::super::entries::save::find;
use super::super::entries::send_entries;
use super::super::Ctx;
use super::again::try_again;
use super::ask::is_too_late;
use super::ending::{why_dropped, Ending};
use super::finish::{ended_before, finish, Finished};
use super::lanes::{Entered, Turn};
use super::prepare::{plan, settle_before};
use super::send::send;
use crate::store::StoreError;

/// So long an exit that sells is held back by those that buy back. After it, it
/// goes whatever became of them.
const LONGEST_HELD_BACK: Duration = Duration::from_secs(3);

/// Sends entries and exits, and gives them back as they are saved at the end,
/// in the same order. Give the copies of a step here in their own order, one
/// step after the other. The call itself decides what waits for what, not the
/// first poll, and the work goes on when nobody waits for the answer.
///
/// An exit waits for the exits of its follower and position that were given
/// before it, and so does an entry. One that sells also lets those go first that
/// buy back for the same follower. Nothing else waits.
pub fn run_copies(ctx: &Ctx, copies: &[Copy]) -> impl Future<Output = Vec<Copy>> + Send + 'static {
    let (mut free, mut running, mut entered) = (Vec::new(), Vec::new(), Vec::new());
    for copy in copies {
        let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
        match ctx.lanes.last(copy).filter(|_| !is_exit) {
            _ if is_exit => entered.push((copy.id.clone(), ctx.lanes.enter(copy))),
            Some(turn) => running.push(tokio::spawn(send_after(ctx.clone(), copy.clone(), turn))),
            None => free.push(copy.clone()),
        }
    }
    let lines = start_lines(ctx, entered);
    let owner = ctx.clone();
    // All in one request.
    let sent = tokio::spawn(async move { send_entries(&owner, &free).await });
    let (ctx, copies) = (ctx.clone(), copies.to_vec());
    async move {
        for one in running {
            log_broken(one.await.map(|_| ()));
        }
        for line in lines {
            log_broken(line.await);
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
/// It only comes back open when this process may not write any more.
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

/// The same without waiting for the end.
pub fn start_exit(ctx: &Ctx, copy: &Copy) {
    start_exits(ctx, [copy]);
}

/// The same for several that are due at the same time, in the order in which they
/// were given.
pub fn start_exits<'a>(ctx: &Ctx, copies: impl IntoIterator<Item = &'a Copy>) {
    let copies = copies.into_iter();
    let entered = copies.map(|copy| (copy.id.clone(), ctx.lanes.enter(copy)));
    start_lines(ctx, entered.collect());
}

/// None starts before all are in their lines, so that each sees which of them buy
/// back.
fn start_lines(ctx: &Ctx, entered: Vec<(String, Entered)>) -> Vec<JoinHandle<()>> {
    let lines = entered.into_iter().map(|(id, entered)| {
        let ctx = ctx.clone();
        tokio::spawn(async move { run_line(&ctx, id, entered).await })
    });
    lines.collect()
}

fn log_broken(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result {
        tracing::error!(why = why(&error), "work on copies broke off");
    }
}

async fn run_line(ctx: &Ctx, id: String, entered: Entered) {
    let (mut id, mut entered) = (id, entered);
    // One time for the whole line, so the exits that follow add nothing to it.
    let goes_at = Instant::now() + LONGEST_HELD_BACK;
    loop {
        let mut place = match entered {
            Entered::New(place) => place,
            Entered::Running(turn) => return turn.wait().await,
        };
        place.wait().await;
        if timeout_at(goes_at, place.let_buy_backs_go()).await.is_err() {
            tracing::warn!(
                copy = id,
                "an exit goes before those that buy back have ended"
            );
        }
        let Some(next) = run_to_the_end(ctx, &id).await else {
            return;
        };
        // This place is held until the next one is taken, so an entry that comes
        // now waits for the next exit too. One that was waiting for this place
        // goes on, and looks again at what is held before it is sent.
        entered = ctx.lanes.enter(&next);
        id = next.id;
    }
}

/// Goes on until the end of the exit is saved, however long the database is
/// away: whatever comes behind it must not overtake it. Only another process
/// that has taken over ends it before. Gives the exit that is due next.
async fn run_to_the_end(ctx: &Ctx, id: &str) -> Option<Copy> {
    loop {
        match work(ctx, id).await {
            Ok(Finished::Ended(next)) => return next.map(|next| *next),
            Ok(Finished::LookAgain) => {}
            Err(error @ (StoreError::LeaseLost | StoreError::NotFound)) => {
                tracing::error!(copy = id, %error, "an exit stopped before its end");
                return None;
            }
            Err(error) => {
                tracing::error!(copy = id, %error, "an exit waits for the database");
                ctx.clock.pause(ctx.timings.retry_wait).await;
            }
        }
    }
}

async fn work(ctx: &Ctx, id: &str) -> Result<Finished, StoreError> {
    let exit = find(ctx, id).await?;
    if exit.state == CopyState::Pending {
        // Also before one that is dropped: what still fills would be open too.
        settle_before(ctx, &exit).await?;
        let setup = ctx.setup(&exit.setup_id).await?;
        if let Some(reason) = why_dropped(&exit, setup.as_ref()) {
            return finish(ctx, id, Ending::Dropped(reason)).await;
        }
        if let Some(finished) = plan(ctx, &exit).await? {
            return Ok(finished);
        }
    }
    let exit = find(ctx, id).await?;
    if exit.state != CopyState::Sent {
        return ended_before(ctx, &exit).await;
    }
    let ending = send(ctx, id).await?;
    if matches!(ending, Ending::Rejected(_)) {
        let finished = finish(ctx, id, ending).await?;
        try_again(ctx, &exit);
        return Ok(finished);
    }
    if !ending.are_units_gone() || read_orders(ctx, &exit.follower).await {
        return finish(ctx, id, ending).await;
    }
    // An order that can still fill may be open, and then it is not why the
    // units are gone. That they are gone is known all the same, and such an order
    // is told as soon as it is seen.
    let exit = find(ctx, id).await?;
    if exit.tries.last().is_none_or(|last| is_too_late(ctx, last)) {
        return finish(ctx, id, ending).await;
    }
    ctx.clock.pause(ctx.timings.read_every).await;
    Ok(Finished::LookAgain)
}
