//! The end of an exit. The copy, the book, the exit that is due next and the
//! alerts are saved in one step.

use tradinx_core::{
    catch_up, on_copy_ended, on_exit_dropped, on_exit_failed, on_exit_unknown, on_units_gone,
    plan_exit, units_due, Book, CatchUp, Copy, CopyState, Setup,
};

use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use super::converted::{look_beside, Beside};
use super::count::count_exit;
use super::ending::{ended_in_book, ended_without_book, is_exiting, is_seen_as_now, Ending};
use super::gone;
use super::resting::{others_with_old_orders, units_resting};
use super::still_open::{others_that_can_fill, told};
use super::told::at_the_end;
use crate::alerts::{Alert, AlertChanges};
use crate::store::{CopyChange, StoreError};

pub enum Finished {
    /// The end is saved, and with it the exit that is to be run next.
    Ended(Option<Box<Copy>>),
    /// Nothing is saved. The end was for a position that has changed since, so
    /// it must be looked at again.
    LookAgain,
}

/// Ends the exit, whatever is counted of it meanwhile. What is known to have
/// filled is counted first, so that it is not told as open.
pub async fn finish(ctx: &Ctx, copy_id: &str, ending: Ending) -> Result<Finished, StoreError> {
    let mut tries = Tries::default();
    let beside = look_beside(ctx, &find(ctx, copy_id).await?, &ending).await;
    loop {
        let copy = count_exit(ctx, copy_id).await?.copy;
        if !matches!(copy.state, CopyState::Pending | CopyState::Sent) {
            return ended_before(ctx, &copy).await;
        }
        match finish_with(ctx, &copy, &ending, &beside).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

/// An exit whose end is saved already, with the exit that was saved with it.
pub async fn ended_before(ctx: &Ctx, copy: &Copy) -> Result<Finished, StoreError> {
    let next = ctx.store.copy(&ctx.user, &next_id(copy)).await?;
    Ok(Finished::Ended(next.map(Box::new)))
}

pub fn next_id(copy: &Copy) -> String {
    format!("{}:next", copy.id)
}

/// Of the exit for what an open order of `copy` has held back. Never the same
/// twice: the version changes with every save.
pub fn id_after(ctx: &Ctx, copy: &Copy, book: &Book) -> String {
    let now = ctx.clock.now().timestamp_millis();
    format!("{}:after:{}:{now}", copy.id, book.version)
}

/// For an exit that was not sent.
pub async fn finish_once(ctx: &Ctx, copy: &Copy, ending: &Ending) -> Result<Finished, StoreError> {
    finish_with(ctx, copy, ending, &Beside::NotAsked).await
}

async fn finish_with(
    ctx: &Ctx,
    copy: &Copy,
    ending: &Ending,
    beside: &Beside,
) -> Result<Finished, StoreError> {
    // The last units can fill while it is given up.
    let is_done = copy.units > 0 && copy.filled_units >= copy.units;
    let ending = if is_done { &Ending::Done } else { ending };
    let setup = ctx.setup(&copy.setup_id).await?;
    let book = ctx.store.book(&ctx.user, &copy.setup_id).await?;
    // Another book knows nothing of this exit.
    let book = book.filter(|book| is_exiting(book, copy));
    let is_outdated = |book: &Book| ending.are_units_gone() && !is_seen_as_now(book, copy);
    // An order that ends after the book was read changes it, so this save fails.
    let is_free =
        matches!(ending, Ending::HeldBack) && !is_held_back(ctx, copy, book.as_ref()).await?;
    if is_free || book.as_ref().is_some_and(is_outdated) {
        return Ok(Finished::LookAgain);
    }
    let after = match &book {
        Some(book) => ended_in_book(copy, ending, book),
        None => ended_without_book(copy, ending),
    };
    let is_write_off = book.is_some() && ending.are_units_gone();
    let others = match ending.are_units_gone() {
        true => others_that_can_fill(ctx, copy, is_write_off).await?,
        false => Vec::new(),
    };
    let beside = match is_done {
        true => Vec::new(),
        false => beside.alerts(copy, book.as_ref()),
    };
    let (book, next) = match book {
        Some(book) => next_of(ctx, copy, ending, book, setup.as_ref()),
        None => (None, None),
    };
    let gone = gone::told(ctx, (&after, ending), beside).await?;
    let alerts = alerts_of((&after, ending), book.as_ref(), (gone, &others));
    let cause = ending.cause();
    let change = CopyChange {
        book: book.as_ref(),
        setup: setup.as_ref().filter(|_| next.is_some()),
        exit: next.as_ref(),
        alerts: Some(&alerts),
        cause: cause.as_ref(),
        is_write_off,
        others: &others,
        ..CopyChange::new(copy, &after)
    };
    ctx.save(&change).await?;
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    Ok(Finished::Ended(next.map(Box::new)))
}

/// All that this end says about itself, about units that are `gone`, and about `others`,
/// each before and after it.
fn alerts_of(
    (exit, ending): (&Copy, &Ending),
    book: Option<&Book>,
    (gone, others): (Vec<Alert>, &[(Copy, Copy)]),
) -> AlertChanges {
    let alerts = at_the_end(exit, ending, book);
    let open = others.iter().map(|(before, after)| told(before, after));
    let open = open.flat_map(|told| told.raised);
    AlertChanges {
        raised: alerts.raised.into_iter().chain(gone).chain(open).collect(),
        ..alerts
    }
}

/// True while open orders can still close all that is due.
async fn is_held_back(ctx: &Ctx, copy: &Copy, book: Option<&Book>) -> Result<bool, StoreError> {
    let others = others_with_old_orders(ctx, copy).await?;
    let resting = units_resting(ctx, &others).await?;
    let due = book.map_or(0, |book| units_due(book, copy));
    Ok(resting > 0 && due <= resting)
}

/// The book after this exit, and what is due by then. An exit that failed
/// begins no new one, which would only fail again. One that an open order has held
/// back begins none either: the end of that order does. Neither does one that nobody
/// knows the end of: its units may be sold. In both cases they stay owed.
fn next_of(
    ctx: &Ctx,
    copy: &Copy,
    ending: &Ending,
    book: Book,
    setup: Option<&Setup>,
) -> (Option<Book>, Option<Copy>) {
    let book = match ending {
        Ending::NothingToSend(planned) => (**planned).clone(),
        Ending::Flat | Ending::Turned { .. } => on_units_gone(&book, &copy.follower, &copy.key, 0),
        _ => book,
    };
    let (book, next) = match ending {
        Ending::Unknown => (on_exit_unknown(&book, copy), None),
        Ending::Failed { .. } | Ending::Rejected(_) | Ending::HeldBack => {
            (on_exit_failed(&book, copy), None)
        }
        Ending::Dropped(_) => (on_exit_dropped(&book, copy), None),
        _ => with_next(ctx, copy, &book, (setup, next_id(copy))),
    };
    (Some(book), next)
}

/// Ends the exit in the book, and gives the one for what is owed by then, with
/// this ID.
pub fn with_next(
    ctx: &Ctx,
    copy: &Copy,
    book: &Book,
    (setup, id): (Option<&Setup>, String),
) -> (Book, Option<Copy>) {
    let book = on_copy_ended(book, &copy.id);
    let Some(setup) = setup else {
        return (book, None);
    };
    let now = ctx.clock.now();
    match catch_up(&book, setup, &copy.follower, &copy.key, &id, now) {
        // One without units would end at once and lead to the same again.
        CatchUp::Exit(due) if plan_exit(&due.0, &due.1).1 > 0 => (due.0, Some(due.1)),
        _ => (book, None),
    }
}
