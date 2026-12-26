//! Scripted misbehaviour.

use std::collections::VecDeque;
use std::time::Duration;

/// Each one, but `RevokeAccess`, waits for the next request it fits: a new
/// place or exit, or for the first three a cancel. A replay of a finished key
/// uses none. They are used in the order given, one per request.
///
/// The behaviours that need the stream come with the stream.
#[derive(Clone, Debug)]
pub enum Behaviour {
    /// Do what is asked, then break the connection without an answer.
    DropAnswerAfterPlacing,
    /// Do what is asked, and answer only after this long.
    SlowAnswer(Duration),
    /// Refuse this many requests with this error code. Nothing is done.
    RefuseTimes { code: &'static str, times: u32 },
    /// The orders stay open at the broker.
    RestUnfilled,
    /// Each order fills at most this many units and stays partly open.
    FillPart(i64),
    /// The first slice is answered `unknown`; the broker may have it or not.
    UnknownSlice { broker_has_it: bool },
    /// The first slice is answered `rejected` with this reason.
    RefuseSlice { reason: &'static str },
    /// Every token stops working, at once.
    RevokeAccess,
}

impl Behaviour {
    /// True for those that fit any changing request, a cancel too.
    fn fits_a_cancel(&self) -> bool {
        matches!(
            self,
            Behaviour::DropAnswerAfterPlacing
                | Behaviour::SlowAnswer(_)
                | Behaviour::RefuseTimes { .. }
        )
    }
}

/// Takes the behaviour for one request out of the queue.
pub fn take(queue: &mut VecDeque<Behaviour>, is_cancel: bool) -> Option<Behaviour> {
    let next = queue.front()?.clone();
    if is_cancel && !next.fits_a_cancel() {
        return None;
    }
    match queue.front_mut() {
        Some(Behaviour::RefuseTimes { times, .. }) if *times > 1 => *times -= 1,
        _ => {
            queue.pop_front();
        }
    }
    match next {
        Behaviour::RefuseTimes { times: 0, .. } => take(queue, is_cancel),
        other => Some(other),
    }
}
