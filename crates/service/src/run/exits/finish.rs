//! The end of an exit. The copy, the book, the exit that is due next and the
//! alerts are saved in one step.

use tradinx_core::{
    catch_up, on_copy_ended, on_exit_dropped, on_exit_failed, on_exit_unknown, on_units_gone,
    plan_exit, Book, CatchUp, Copy, CopyState, Setup,
};

use super::super::entries::save::Tries;
use super::super::Ctx;
use super::count::count_exit;
use super::ending::{ended, ended_without_book, is_exiting, is_seen_as_now, Ending};
use super::told::at_the_end;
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
    loop {
        let copy = count_exit(ctx, copy_id).await?.copy;
        if !matches!(copy.state, CopyState::Pending | CopyState::Sent) {
            return ended_before(ctx, &copy).await;
        }
        match finish_once(ctx, &copy, &ending).await {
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

fn next_id(copy: &Copy) -> String {
    format!("{}:next", copy.id)
}

pub async fn finish_once(ctx: &Ctx, copy: &Copy, ending: &Ending) -> Result<Finished, StoreError> {
    // The last units can fill while it is given up.
    let is_done = copy.units > 0 && copy.filled_units >= copy.units;
    let ending = if is_done { &Ending::Done } else { ending };
    let setup = ctx.store.setup(&ctx.user, &copy.setup_id).await?;
    let book = ctx.store.book(&ctx.user, &copy.setup_id).await?;
    // Another book knows nothing of this exit.
    let book = book.filter(|book| is_exiting(book, copy));
    let is_outdated = |book: &Book| ending.are_units_gone() && !is_seen_as_now(book, copy);
    if book.as_ref().is_some_and(is_outdated) {
        return Ok(Finished::LookAgain);
    }
    let after = match book.is_some() {
        true => ended(copy, ending),
        false => ended_without_book(copy, ending),
    };
    let written_off = match &book {
        Some(book) if ending.are_units_gone() => in_doubt(book, copy),
        _ => Vec::new(),
    };
    let (book, next) = match book {
        Some(book) => next_of(ctx, copy, ending, book, setup.as_ref()),
        None => (None, None),
    };
    let alerts = at_the_end(&after, ending, book.as_ref());
    let cause = ending.cause();
    let change = CopyChange {
        book: book.as_ref(),
        setup: setup.as_ref().filter(|_| next.is_some()),
        exit: next.as_ref(),
        alerts: Some(&alerts),
        cause: cause.as_ref(),
        written_off: &written_off,
        ..CopyChange::new(copy, &after)
    };
    ctx.save(&change).await?;
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    Ok(Finished::Ended(next.map(Box::new)))
}

/// The exits of this position that nobody knows the end of.
fn in_doubt(book: &Book, copy: &Copy) -> Vec<String> {
    let rows = book.in_doubt.iter();
    let own = rows.filter(|row| row.account == copy.follower && row.key == copy.key);
    own.map(|row| row.copy_id.clone()).collect()
}

/// The book after this exit, and what is due by then. An exit that failed
/// begins no new one, which would only fail again. Neither does one that nobody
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
        Ending::Failed { .. } => (on_exit_failed(&book, copy), None),
        Ending::Dropped(_) => (on_exit_dropped(&book, copy), None),
        _ => with_next(ctx, copy, &book, setup),
    };
    (Some(book), next)
}

/// Ends the exit in the book, and gives the one for what is owed by then.
pub fn with_next(
    ctx: &Ctx,
    copy: &Copy,
    book: &Book,
    setup: Option<&Setup>,
) -> (Book, Option<Copy>) {
    let book = on_copy_ended(book, &copy.id);
    let Some(setup) = setup else {
        return (book, None);
    };
    let (id, now) = (next_id(copy), ctx.clock.now());
    match catch_up(&book, setup, &copy.follower, &copy.key, &id, now) {
        // One without units would end at once and lead to the same again.
        CatchUp::Exit(due) if plan_exit(&due.0, &due.1).1 > 0 => (due.0, Some(due.1)),
        _ => (book, None),
    }
}
