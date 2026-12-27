//! Which alerts begin and which are over when an exit ends or fills. The rule
//! behind them: copied units that the lead no longer holds always have an exit
//! on its way or an open alert that names all of them.

use tradinx_core::{owed_units, Book, Copy, CopyState, Setup};

use super::super::entries::counted::is_copying;
use super::super::texts::left_open;
use super::ending::Ending;
use super::texts;
use crate::alerts::{Alert, AlertChanges, AlertKind, Solved};

/// What the follower of an exit has left of its position by then.
pub struct Left {
    /// All copied units, without their sign.
    pub held: i64,
    /// Those that the lead does not hold any more.
    pub owed: i64,
    /// False when it gets no exits any more.
    is_copying: bool,
    /// True when an exit is on its way.
    is_exiting: bool,
}

impl Left {
    pub fn of(book: &Book, copy: &Copy, setup: Option<&Setup>) -> Left {
        let (follower, key) = (&copy.follower, &copy.key);
        let mut exits = book.exiting.iter();
        Left {
            held: book.held_by(follower, key).map_or(0, |row| row.units.abs()),
            owed: owed_units(book, follower, key),
            is_copying: setup.is_some_and(|setup| is_copying(setup, follower)),
            is_exiting: exits.any(|exit| exit.account == *follower && exit.key == *key),
        }
    }

    /// Units that no exit will ever take.
    fn forgotten(&self) -> Option<i64> {
        (self.owed > 0 && !self.is_copying && !self.is_exiting).then_some(self.owed)
    }

    fn solved(&self, copy: &Copy) -> Vec<Solved> {
        let exited = [AlertKind::ExitNeeded, AlertKind::PositionTurned];
        let empty = [AlertKind::HoldsLess, AlertKind::LateFillNotExited];
        let exited = (self.owed == 0).then(|| solved(copy, &exited, None));
        let empty = (self.held == 0).then(|| solved(copy, &empty, None));
        exited.into_iter().chain(empty).collect()
    }
}

/// About the position of this copy in its setup.
fn solved(copy: &Copy, kinds: &[AlertKind], copy_id: Option<&str>) -> Solved {
    Solved {
        kinds: kinds.to_vec(),
        account: copy.follower.clone(),
        key: Some(copy.key.clone()),
        setup_id: Some(copy.setup_id.clone()),
        copy_id: copy_id.map(str::to_string),
    }
}

/// `copy` has ended. `left` is None when the book knows nothing of it, `rest`
/// are its units that have not filled, if they are known, and `written_off` are
/// the exits whose units were in doubt and are gone now.
pub fn at_the_end(
    copy: &Copy,
    ending: &Ending,
    (left, rest): (Option<&Left>, Option<i64>),
    written_off: &[String],
) -> AlertChanges {
    let gone = written_off
        .iter()
        .map(|id| solved(copy, &[AlertKind::UnknownResult], Some(id)));
    // Only a request that was taken shows that the login works.
    let is_taken = copy.tries.last().is_some_and(|last| last.placed_units > 0);
    let login = is_taken.then(|| Solved {
        kinds: vec![AlertKind::LoginNeeded],
        account: copy.follower.clone(),
        key: None,
        setup_id: None,
        copy_id: None,
    });
    let place = left.map_or_else(Vec::new, |left| left.solved(copy));
    let has_protection_left = copy.tries.iter().any(|one| one.has_protection_left);
    let protection = has_protection_left.then(|| texts::protection_left(copy));
    AlertChanges {
        solved: login.into_iter().chain(place).chain(gone).collect(),
        raised: raised(copy, ending, left, rest)
            .into_iter()
            .chain(protection)
            .collect(),
    }
}

fn raised(copy: &Copy, ending: &Ending, left: Option<&Left>, rest: Option<i64>) -> Vec<Alert> {
    // Less than a lot is not owed, but it is still open.
    let owed = left.map_or(0, |left| left.owed);
    let units = owed.max(rest.unwrap_or(0));
    // Another book will never name these units.
    let is_behind = left.is_none();
    let forgotten = left.and_then(Left::forgotten);
    let forgotten = forgotten.map(|units| left_open(copy, units));
    match ending {
        Ending::Done | Ending::NothingToSend(_) | Ending::ClosedBefore | Ending::Flat => {
            forgotten.into_iter().collect()
        }
        Ending::Turned { was_sent } => vec![texts::turned(copy, *was_sent)],
        Ending::Dropped(_) if is_behind => vec![texts::left_behind(copy, rest)],
        Ending::Dropped(_) if units == 0 => Vec::new(),
        Ending::Dropped(_) => vec![texts::dropped(copy, units)],
        Ending::Unknown => vec![texts::unknown_exit(copy, units)],
        Ending::Failed { kind, why } => {
            let login = match kind {
                AlertKind::LoginNeeded => Some(texts::login_needed(copy)),
                AlertKind::AccessRemoved => Some(texts::access_removed(copy)),
                _ => None,
            };
            let needed = match is_behind {
                true => texts::left_behind(copy, rest),
                false => texts::exit_needed(copy, units, why),
            };
            login.into_iter().chain([needed]).collect()
        }
    }
}

/// More has become known of an exit. `told` is what the user must know of that,
/// whatever is left.
pub fn when_known(
    before: &Copy,
    after: &Copy,
    left: Option<&Left>,
    told: Option<Alert>,
) -> AlertChanges {
    let is_open = matches!(after.state, CopyState::Pending | CopyState::Sent);
    let is_settled = before.state == CopyState::Unknown && after.state != CopyState::Unknown;
    let known =
        is_settled.then(|| solved(after, &[AlertKind::UnknownResult], Some(after.id.as_str())));
    // While it runs, its end tells.
    let left = left.filter(|_| !is_open);
    let place = left.map_or_else(Vec::new, |left| left.solved(after));
    let forgotten = left.filter(|_| is_settled).and_then(Left::forgotten);
    let forgotten = forgotten.map(|units| left_open(after, units));
    AlertChanges {
        solved: known.into_iter().chain(place).collect(),
        raised: forgotten.into_iter().chain(told).collect(),
    }
}
