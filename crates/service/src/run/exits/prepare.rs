//! What comes before an exit is sent the first time: ending the entries before
//! it, and working out its units.

use std::time::Duration;

use futures_util::future::join_all;
use tokio::task::JoinHandle;
use tradinx_core::{on_units_gone, plan_exit, Book, Copy, CopyKind, CopyState, SkipReason};

use super::super::entries::count::book_of;
use super::super::entries::follow::{end_unknown, settle_entry};
use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use super::answer::Refusal;
use super::ending::{fills_of, is_exiting, Ending};
use super::finish::{ended_before, finish, finish_once, Finished};
use super::position::net_now;
use crate::store::{CopyChange, StoreError};

/// How long an exit waits for the entries before it.
const LONGEST_SETTLING: Duration = Duration::from_secs(15);

type Settling = JoinHandle<Result<Copy, StoreError>>;

/// Ends the entries before this exit that it may have to close. One that does
/// not end in time is given up: the exit goes on with what is known to be held.
pub async fn settle_before(ctx: &Ctx, exit: &Copy) -> Result<(), StoreError> {
    let entries = entries_before(ctx, exit).await?;
    let given_up = entries.iter().map(|entry| settle(ctx, entry));
    join_all(given_up).await.into_iter().collect()
}

/// Those that are given and not over, of the lead's orders that this exit takes
/// its part from.
async fn entries_before(ctx: &Ctx, exit: &Copy) -> Result<Vec<Copy>, StoreError> {
    let CopyKind::Exit { share } = &exit.kind else {
        return Ok(Vec::new());
    };
    let now = ctx.clock.now();
    let store = &ctx.store;
    let open = store.watched_copies(&ctx.user, &exit.follower, now).await?;
    let is_meant = |copy: &Copy| {
        let mut parts = share.parts.iter();
        copy.setup_id == exit.setup_id
            && copy.key == exit.key
            && matches!(copy.kind, CopyKind::Entry { .. })
            && is_open(copy.state)
            && (share.is_flat || parts.any(|part| part.order_id == copy.lead_order_id))
    };
    // They come in the order they were given.
    let before = open.into_iter().take_while(|copy| copy.id != exit.id);
    Ok(before.filter(is_meant).collect())
}

async fn settle(ctx: &Ctx, entry: &Copy) -> Result<(), StoreError> {
    let began = ctx.clock.steady();
    let mut left = LONGEST_SETTLING;
    let mut running: Option<Settling> = None;
    while !left.is_zero() {
        // It goes on by itself when Cirrus is slow, and is never started twice
        // at the same time.
        let mut handle = running.take().unwrap_or_else(|| start(ctx, entry));
        match tokio::time::timeout(left, &mut handle).await {
            Ok(Ok(Ok(copy))) if !is_open(copy.state) => return Ok(()),
            Ok(result) => {
                if !matches!(result, Ok(Ok(_))) {
                    tracing::warn!(copy = entry.id, "an entry was not settled yet");
                }
                ctx.clock.pause(ctx.timings.retry_wait).await;
            }
            Err(_) => running = Some(handle),
        }
        let passed = ctx.clock.steady().saturating_sub(began);
        left = LONGEST_SETTLING.saturating_sub(passed);
    }
    give_up(ctx, find(ctx, &entry.id).await?).await
}

/// Goes on until the entry is over or saved as `Unknown`. The feed can change
/// it at any moment, and an exit must not go on beside one that is still open.
async fn give_up(ctx: &Ctx, entry: Copy) -> Result<(), StoreError> {
    let mut entry = entry;
    while is_open(entry.state) {
        entry = end_unknown(ctx, &entry).await?;
    }
    Ok(())
}

fn is_open(state: CopyState) -> bool {
    matches!(state, CopyState::Pending | CopyState::Sent)
}

fn start(ctx: &Ctx, entry: &Copy) -> Settling {
    let (ctx, id) = (ctx.clone(), entry.id.clone());
    tokio::spawn(async move { settle_entry(&ctx, &id).await })
}

/// Works out the units, and saves them with the book before anything is sent.
/// It is done once per exit: one that is not `Pending` has its units.
///
/// Gives the exit that is due next when this one has nothing to send.
pub async fn plan(ctx: &Ctx, exit: &Copy) -> Result<Option<Finished>, StoreError> {
    let mut tries = Tries::default();
    let seen = match exit.asked_while.is_some() && exit.state == CopyState::Pending {
        true => match look(ctx, exit).await? {
            Some(seen) => Some(seen),
            None => {
                let ending = Ending::failed(Refusal::not_certain().text);
                return finish(ctx, &exit.id, ending).await.map(Some);
            }
        },
        false => None,
    };
    loop {
        // An earlier try may have been saved without an answer.
        let exit = find(ctx, &exit.id).await?;
        if exit.state != CopyState::Pending {
            return match exit.state {
                CopyState::Sent => Ok(None),
                _ => ended_before(ctx, &exit).await.map(Some),
            };
        }
        match plan_once(ctx, &exit, seen.as_ref()).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

/// What the account held just before the units were worked out.
struct Looked {
    net: i64,
    /// `fills_of` before it was read.
    fills: u64,
}

/// The user can have exited some in the app of the broker before they asked for the
/// exit of all. None when nobody can say what is held.
async fn look(ctx: &Ctx, exit: &Copy) -> Result<Option<Looked>, StoreError> {
    let fills = fills_of(&book_of(ctx, exit).await?, exit);
    let net = net_now(ctx, exit).await;
    Ok(net.map(|net| Looked { net, fills }))
}

/// The book with no more units than the account holds. One that is flat or has
/// turned is left to the request: its answer writes off what else is open too.
fn as_held(book: &Book, exit: &Copy, looked: &Looked) -> Book {
    let (account, key) = (&exit.follower, &exit.key);
    match looked.net * exit.side.sign() < 0 {
        true => on_units_gone(book, account, key, looked.net.abs()),
        false => book.clone(),
    }
}

async fn plan_once(
    ctx: &Ctx,
    exit: &Copy,
    looked: Option<&Looked>,
) -> Result<Option<Finished>, StoreError> {
    let book = book_of(ctx, exit).await?;
    if !is_exiting(&book, exit) {
        let ending = Ending::Dropped(SkipReason::TurnedOnAgain);
        return finish_once(ctx, exit, &ending).await.map(Some);
    }
    if looked.is_some_and(|looked| looked.fills != fills_of(&book, exit)) {
        return Ok(Some(Finished::LookAgain));
    }
    let book = looked.map_or(book.clone(), |looked| as_held(&book, exit, looked));
    let (book, units) = plan_exit(&book, exit);
    if units <= 0 {
        let ending = Ending::NothingToSend(Box::new(book));
        return finish_once(ctx, exit, &ending).await.map(Some);
    }
    let planned = Copy {
        units,
        state: CopyState::Sent,
        ..exit.clone()
    };
    let change = CopyChange {
        book: Some(&book),
        ..CopyChange::new(exit, &planned)
    };
    ctx.save(&change).await?;
    Ok(None)
}
