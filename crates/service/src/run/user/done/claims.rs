//! What the user says with "Done", and what it changes.

use tradinx_core::{
    done_by_hand, done_in_doubt, on_units_closed_unseen, put_aside, AccountId, Book, Copy,
    CopyState, NotYet, PositionKey, Whose,
};

use super::super::texts::{is_told_as_back, is_told_as_working};
use super::{DoneError, Says};
use crate::alerts::{Alert, AlertKind, SavedAlert};

/// What has happened to copied units of one position in one setup. They are gone, or
/// the user's own from now on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub setup_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    pub units: Units,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Units {
    /// So many that nothing exits.
    Open(i64),
    /// Those of an exit without a known result.
    Lost(String),
    /// All that the setup still counts.
    All,
    /// So many that an order of this exit has closed and that the setup still counts.
    /// False when they are still there after all.
    Unseen {
        copy_id: String,
        units: i64,
        are_gone: bool,
    },
}

/// What an alert asks the user about.
#[derive(Debug, PartialEq, Eq)]
pub enum Asks {
    /// About these units. Without any, the alert only closes.
    Units(Vec<Claim>),
    /// About everything that the setups which are off still count.
    AllThatIsOff,
}

/// An error when "Done" cannot end this alert.
pub fn asks(seen: &SavedAlert, says: &Says) -> Result<Asks, DoneError> {
    let is_over = match seen.alert.kind {
        AlertKind::StillOpen
        | AlertKind::DailyLoss
        | AlertKind::LoginNeeded
        | AlertKind::CoverMissing
        | AlertKind::FeedLost => false,
        AlertKind::PositionChanged => return Err(DoneError::AsksForTheLead),
        // Until they are saved as off, it comes back.
        AlertKind::AccessRemoved => is_told_as_back(&seen.alert) && seen.alert.unsaved.is_empty(),
        AlertKind::CopyingStopped => is_told_as_working(&seen.alert),
        _ => true,
    };
    if !is_over {
        return Err(DoneError::ClosesItself);
    }
    let claims: Vec<Claim> = seen
        .parts
        .iter()
        .filter_map(|part| claim_of(part, says))
        .collect();
    let is_about_open = |claim: &Claim| !matches!(claim.units, Units::Unseen { .. });
    let is_all = seen.alert.kind == AlertKind::AccessRemoved;
    if *says == Says::StillThere && (is_all || claims.iter().any(is_about_open)) {
        return Err(DoneError::StillOpen);
    }
    Ok(match is_all {
        true => Asks::AllThatIsOff,
        false => Asks::Units(claims),
    })
}

/// None for one that names no units of a book.
fn claim_of(part: &Alert, says: &Says) -> Option<Claim> {
    let units = match part.kind {
        AlertKind::ExitNeeded | AlertKind::LateFillNotExited => Units::Open(part.units?),
        // Those about lost entries have no number.
        AlertKind::UnknownResult => {
            part.units?;
            Units::Lost(part.copy_id.clone()?)
        }
        AlertKind::ExitedTooMuch if part.uncounted > 0 => Units::Unseen {
            copy_id: part.copy_id.clone()?,
            units: part.uncounted,
            are_gone: *says != Says::StillThere,
        },
        _ => return None,
    };
    Some(Claim {
        setup_id: part.setup_id.clone()?,
        account: part.account.clone()?,
        key: part.key.clone()?,
        units,
    })
}

/// One for each position that this book knows.
pub fn all_of(book: &Book) -> Vec<Claim> {
    let held = book.held.iter().chain(&book.by_hand);
    let held = held.filter(|row| row.units != 0);
    let held = held.map(|row| (&row.account, &row.key));
    let doubted = book.in_doubt.iter().map(|row| (&row.account, &row.key));
    let waiting = book.waiting.iter().map(|row| (&row.account, &row.key));
    let mut places: Vec<_> = held.chain(doubted).chain(waiting).collect();
    places.sort();
    places.dedup();
    let claims = places.into_iter().map(|(account, key)| Claim {
        setup_id: book.setup_id.clone(),
        account: account.clone(),
        key: key.clone(),
        units: Units::All,
    });
    claims.collect()
}

/// The book without the units of this claim. It is refused while an order for them is
/// on its way.
pub fn without(book: &Book, claim: &Claim) -> Result<Book, NotYet> {
    let (account, key) = (&claim.account, &claim.key);
    match &claim.units {
        Units::Open(units) => {
            let aside = put_aside(book, account, key, Whose::AtLeast(*units))?;
            Ok(done_by_hand(&aside, account, key))
        }
        Units::Lost(copy_id) => done_in_doubt(book, copy_id),
        Units::All => {
            let known = lost_of(book, claim)
                .iter()
                .try_fold(book.clone(), |book, id| done_in_doubt(&book, id))?;
            let aside = put_aside(&known, account, key, Whose::All)?;
            Ok(done_by_hand(&aside, account, key))
        }
        Units::Unseen {
            units,
            are_gone: true,
            ..
        } => Ok(on_units_closed_unseen(book, account, key, *units)),
        Units::Unseen { .. } => Ok(book.clone()),
    }
}

/// The exits that change with it.
pub fn exits_of(book: &Book, claim: &Claim) -> Vec<String> {
    match &claim.units {
        Units::Open(_) => Vec::new(),
        Units::Lost(copy_id) | Units::Unseen { copy_id, .. } => vec![copy_id.clone()],
        Units::All => lost_of(book, claim),
    }
}

fn lost_of(book: &Book, claim: &Claim) -> Vec<String> {
    let lost = book.in_doubt.iter();
    let own = lost.filter(|row| row.account == claim.account && row.key == claim.key);
    own.map(|row| row.copy_id.clone()).collect()
}

/// One of `exits_of` as it is after that. What is found of a lost one later changes no
/// book any more, and nothing exits its units again.
pub fn after(exit: &Copy, claim: &Claim) -> Copy {
    match &claim.units {
        Units::Unseen { units, .. } => Copy {
            known_too_many: exit.known_too_many + units,
            ..exit.clone()
        },
        _ => Copy {
            is_left_behind: exit.is_left_behind || exit.state == CopyState::Unknown,
            ..exit.clone()
        },
    }
}
