//! The end of an exit. The copy, the book, the exit that is due next and the
//! alerts are saved in one step.

use tradinx_core::{
    catch_up, on_copy_ended, on_units_gone, plan_exit, Book, CatchUp, Copy, CopyState,
    FollowerState, Setup, SetupState, SkipReason,
};

use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use super::texts;
use crate::alerts::{Alert, AlertChanges, AlertKind, Solved};
use crate::store::{CopyChange, StoreError};

/// The setup was turned on again since the exit was given.
pub const NOT_IN_THE_BOOK: SkipReason = SkipReason::SetupPaused;

/// Why an exit ends.
pub enum Ending {
    /// All of it filled.
    Done,
    /// No whole lot is due. Holds the book with the plan, which is not saved.
    NothingToSend(Box<Book>),
    /// The account holds nothing any more.
    Flat,
    /// The account holds the other side. Says whether something was sent.
    Turned { was_sent: bool },
    /// The follower or the setup was stopped before it was sent.
    Dropped(SkipReason),
    /// Nothing of it is on its way, and it is not tried again.
    Failed { kind: AlertKind, why: String },
    /// Nobody knows what became of it.
    Unknown,
}

/// The end is saved.
pub struct Finished {
    /// To be run next. It is saved too.
    pub next: Option<Copy>,
}

pub fn is_exiting(book: &Book, copy: &Copy) -> bool {
    book.exiting.iter().any(|row| row.copy_id == copy.id)
}

/// Why the exits of this copy's follower are not sent any more. A pause only
/// stops entries.
pub fn why_dropped(copy: &Copy, setup: Option<&Setup>) -> Option<SkipReason> {
    let Some(setup) = setup.filter(|setup| setup.state != SetupState::Off) else {
        return Some(SkipReason::SetupPaused);
    };
    let mut followers = setup.followers.iter();
    let Some(follower) = followers.find(|row| row.account == copy.follower) else {
        return Some(SkipReason::FollowerStopped);
    };
    (follower.state == FollowerState::Stopped).then_some(SkipReason::FollowerStopped)
}

/// Ends the exit, whatever is counted of it meanwhile.
pub async fn finish(ctx: &Ctx, copy: &Copy, ending: Ending) -> Result<Finished, StoreError> {
    let mut tries = Tries::default();
    let mut copy = copy.clone();
    loop {
        match finish_once(ctx, &copy, &ending).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
        copy = find(ctx, &copy.id).await?;
        if !matches!(copy.state, CopyState::Pending | CopyState::Sent) {
            return ended_before(ctx, &copy).await;
        }
    }
}

/// An exit whose end is saved already, with the exit that was saved with it.
pub async fn ended_before(ctx: &Ctx, copy: &Copy) -> Result<Finished, StoreError> {
    let next = ctx.store.copy(&ctx.user, &next_id(copy)).await?;
    Ok(Finished { next })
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
    let after = ended(copy, ending);
    let (book, next) = match book {
        Some(book) => next_of(ctx, copy, ending, book, setup.as_ref()),
        None => (None, CatchUp::Nothing),
    };
    let alerts = alerts(&after, ending, next == CatchUp::Nothing);
    let (book, next) = match next {
        CatchUp::Exit(due) => (Some(due.0), Some(due.1)),
        CatchUp::Nothing | CatchUp::Later => (book, None),
    };
    let change = CopyChange {
        book: book.as_ref(),
        setup: setup.as_ref().filter(|_| next.is_some()),
        exit: next.as_ref(),
        alerts: Some(&alerts),
        ..CopyChange::new(copy, &after)
    };
    ctx.store
        .save_change(&ctx.lease, &ctx.user, &change)
        .await?;
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    Ok(Finished { next })
}

fn ended(copy: &Copy, ending: &Ending) -> Copy {
    let is_partly = copy.filled_units > 0;
    let unsent = match ending {
        Ending::Failed { .. } => CopyState::Rejected,
        _ => CopyState::Skipped,
    };
    Copy {
        state: match ending {
            Ending::Unknown => CopyState::Unknown,
            Ending::Done => CopyState::Copied,
            _ if is_partly => CopyState::PartlyCopied,
            _ => unsent,
        },
        reason: match ending {
            Ending::NothingToSend(_) => Some(SkipReason::BelowOneLot),
            Ending::Flat => Some(SkipReason::AlreadyFlat),
            Ending::Turned { .. } => Some(SkipReason::PositionTurned),
            Ending::Dropped(reason) => Some(*reason),
            Ending::Done | Ending::Failed { .. } | Ending::Unknown => None,
        },
        message: match ending {
            Ending::Failed { why, .. } => Some(why.clone()),
            _ => copy.message.clone(),
        },
        ..copy.clone()
    }
}

/// The book after this exit, and what is due by then. An exit that failed
/// begins no new one, which would only fail again. Its units stay owed.
fn next_of(
    ctx: &Ctx,
    copy: &Copy,
    ending: &Ending,
    book: Book,
    setup: Option<&Setup>,
) -> (Option<Book>, CatchUp) {
    let (follower, key) = (&copy.follower, &copy.key);
    let book = match ending {
        Ending::NothingToSend(planned) => (**planned).clone(),
        Ending::Flat | Ending::Turned { .. } => on_units_gone(&book, follower, key, 0),
        _ => book,
    };
    let book = on_copy_ended(&book, &copy.id);
    let due = match (ending, setup) {
        (Ending::Failed { .. } | Ending::Unknown | Ending::Dropped(_), _) | (_, None) => {
            CatchUp::Nothing
        }
        (_, Some(setup)) => {
            let id = next_id(copy);
            catch_up(&book, setup, follower, key, &id, ctx.clock.now())
        }
    };
    // One without units would end at once and lead to the same again.
    let due = match due {
        CatchUp::Exit(due) if plan_exit(&due.0, &due.1).1 == 0 => CatchUp::Nothing,
        due => due,
    };
    (Some(book), due)
}

fn alerts(copy: &Copy, ending: &Ending, is_all_exited: bool) -> AlertChanges {
    let solved = |kinds: &[AlertKind], key| Solved {
        kinds: kinds.to_vec(),
        account: copy.follower.clone(),
        key,
        copy_id: None,
    };
    let login = solved(&[AlertKind::LoginNeeded], None);
    let place = [AlertKind::ExitNeeded, AlertKind::PositionTurned];
    let place = solved(&place, Some(copy.key.clone()));
    AlertChanges {
        solved: match ending {
            Ending::Done if is_all_exited => vec![login, place],
            Ending::Done => vec![login],
            Ending::Flat => vec![login, place],
            _ => Vec::new(),
        },
        raised: raised(copy, ending).into_iter().collect(),
    }
}

fn raised(copy: &Copy, ending: &Ending) -> Option<Alert> {
    match ending {
        Ending::Done | Ending::NothingToSend(_) | Ending::Flat | Ending::Dropped(_) => None,
        Ending::Turned { was_sent } => Some(texts::turned(copy, *was_sent)),
        Ending::Unknown => Some(texts::unknown_exit(copy)),
        Ending::Failed { kind, why } => Some(match kind {
            AlertKind::LoginNeeded => texts::login_needed(copy, why),
            AlertKind::AccessRemoved => texts::access_removed(copy),
            _ => texts::exit_needed(copy, why),
        }),
    }
}
