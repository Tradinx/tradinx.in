//! Whose units an order has closed that shows up after all, when no book has the
//! units of its exit any more.
//!
//! The units were somebody's: another exit of the position has found them gone,
//! was for them, or is still on its way for them. Each unit is taken from one of
//! those, and only what nobody had was closed too much.

use tradinx_core::{Copy, CopyState};

/// An exit that has filled more, and the others that its units are taken from.
pub struct Late {
    pub copy: Copy,
    /// Each as it was and as it is now.
    pub others: Vec<(Copy, Copy)>,
    /// Units that were found gone. The order is why, or it has filled only since.
    pub explained: i64,
    /// Units that none of them had.
    pub beyond: i64,
}

/// `others` are the exits of the same position whose units are in no book. The
/// exit has its own units first.
pub fn late(before: &Copy, after: Copy, others: &[Copy]) -> Late {
    let new = after.filled_units - before.filled_units;
    let own = new.min(open_units_of(before));
    // Its own fills count for what it is for, but not for what it found gone.
    let is_gone = before.is_written_off || before.found_gone > 0;
    let copy = Copy {
        closed_late: before.closed_late + if is_gone { own } else { 0 },
        ..after
    };
    let mut in_order: Vec<&Copy> = others.iter().collect();
    in_order.sort_by_key(|exit| place_in_line(exit));
    let start = (new - own, Vec::new());
    let (beyond, others): (i64, Vec<(Copy, Copy)>) =
        in_order.into_iter().fold(start, |(left, others), exit| {
            let units = left.min(open_units_of(exit));
            let taken = (units > 0).then(|| (exit.clone(), with_closed(exit, units)));
            (left - units, others.into_iter().chain(taken).collect())
        });
    let found_gone = others.iter().filter(|(exit, _)| exit.found_gone > 0);
    let found_gone = found_gone.map(|(exit, after)| after.closed_late - exit.closed_late);
    Late {
        explained: found_gone.sum::<i64>() + copy.closed_late - before.closed_late,
        copy,
        others,
        beyond,
    }
}

impl Late {
    /// Units that an exit of an earlier book had left behind and that no alert
    /// names any more: the account was seen empty since, or the user has exited
    /// them. So the order is why, or it has filled only since. `before` is the
    /// exit that has filled more.
    pub fn not_told(&self, before: &Copy, is_told: impl Fn(&Copy) -> bool) -> i64 {
        // Those that were found gone count as explained.
        let is_gone = |exit: &Copy| exit.is_written_off || exit.found_gone > 0;
        let is_over = |exit: &Copy| !is_gone(exit) && !is_told(exit);
        let taken = |(exit, after): &(Copy, Copy)| after.closed_late - exit.closed_late;
        let of_others: i64 = self.others.iter().map(taken).sum();
        let new = self.copy.filled_units - before.filled_units;
        let own = new - of_others - self.beyond;
        let over = self.others.iter().filter(|(exit, _)| is_over(exit));
        over.map(taken).sum::<i64>() + if is_over(before) { own } else { 0 }
    }
}

fn with_closed(exit: &Copy, units: i64) -> Copy {
    Copy {
        closed_late: exit.closed_late + units,
        ..exit.clone()
    }
}

/// What is certainly gone or open comes before what an exit may still close
/// itself.
fn place_in_line(exit: &Copy) -> u8 {
    match exit.state {
        _ if exit.found_gone > 0 => 0,
        CopyState::Unknown => 3,
        CopyState::Pending | CopyState::Sent => 2,
        _ => 1,
    }
}

/// Units of an exit that is in no book, which nobody is known to have closed.
fn open_units_of(exit: &Copy) -> i64 {
    if exit.is_written_off || exit.found_gone > 0 {
        return (exit.found_gone - exit.closed_late).max(0);
    }
    let is_over = !matches!(
        exit.state,
        CopyState::Pending | CopyState::Sent | CopyState::Unknown
    );
    match exit.units {
        _ if is_over && !exit.is_left_behind => 0,
        // Nobody has worked out how many it is for.
        0 => i64::MAX,
        units => units_left(exit, units),
    }
}

/// The units that an exit of an earlier book speaks for. When the account is
/// seen empty, they are what it found gone. One that ended in its own book, or
/// was never worked out, speaks for none.
pub fn own_units(exit: &Copy) -> i64 {
    match exit.units {
        0 => 0,
        _ => open_units_of(exit),
    }
}

/// True when all units that this exit found gone turn out to have been closed by our own
/// orders, and that was not known before.
pub fn is_explained_now(before: &Copy, after: &Copy) -> bool {
    let is_explained = |exit: &Copy| exit.closed_late >= exit.found_gone;
    after.found_gone > 0 && is_explained(after) && !is_explained(before)
}

/// Those of the `units` that an exit is for which nothing has closed.
pub fn units_left(exit: &Copy, units: i64) -> i64 {
    (units - exit.filled_units - exit.closed_late).max(0)
}

#[cfg(test)]
#[path = "late_tests.rs"]
mod tests;
