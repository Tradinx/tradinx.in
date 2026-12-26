//! Scripted misbehaviour.

use std::collections::VecDeque;
use std::time::Duration;

use tradinx_core::OrderState;

use crate::gate::Gate;
use crate::reply::{check_slice_reason, status_of};

/// Each one, but `RevokeAccess`, waits for the next request it fits and is
/// used by that one. A request uses the first one given that fits it, and one
/// that does not fit waits. A replay of a remembered key uses none.
///
/// `DropAnswerAfterPlacing`, `SlowAnswer`, `HoldAnswer` and `RefuseTimes` fit
/// a place, an exit or a cancel; `RefuseCancel` and `UnknownCancel` a cancel;
/// the others a place or an exit. A code or reason that the API does not have
/// panics.
///
/// The behaviours that need the stream come with the stream.
#[derive(Clone, Debug)]
pub enum Behaviour {
    /// Do what is asked, then break the connection without an answer.
    DropAnswerAfterPlacing,
    /// Do what is asked, and answer only after this long.
    SlowAnswer(Duration),
    /// Do what is asked, and answer when the gate is opened.
    HoldAnswer(Gate),
    /// Refuse this many requests with this error code. Nothing is done.
    RefuseTimes { code: &'static str, times: u32 },
    /// The orders stay open at the broker.
    RestUnfilled,
    /// Each order fills at most this many units and stays partly open.
    FillPart(i64),
    /// The first slice is answered `unknown`, with its order tag. The order
    /// stays in this state (`Unknown` or `Submitted`), with no order ID, until
    /// `FakeCirrus::settle`.
    UnknownSlice { state: OrderState },
    /// The first slice is placed but answered `unknown`, and the first lookups
    /// do not find it.
    LateLookup { misses: u32 },
    /// The first slice is answered `rejected` with this reason.
    RefuseSlice { reason: &'static str },
    /// The cancel is answered `rejected` and the order stays.
    RefuseCancel { reason: &'static str },
    /// The cancel is answered `unknown`; the order is cancelled when `done`.
    UnknownCancel { done: bool },
    /// Every token stops working, at once.
    RevokeAccess,
}

impl Behaviour {
    fn fits(&self, is_cancel: bool) -> bool {
        match self {
            Behaviour::DropAnswerAfterPlacing
            | Behaviour::SlowAnswer(_)
            | Behaviour::HoldAnswer(_)
            | Behaviour::RefuseTimes { .. } => true,
            Behaviour::RefuseCancel { .. } | Behaviour::UnknownCancel { .. } => is_cancel,
            _ => !is_cancel,
        }
    }

    /// Stops a test that scripts what the API cannot do.
    pub(crate) fn check(&self) {
        match self {
            Behaviour::RefuseTimes { code, .. } => {
                status_of(code);
            }
            Behaviour::RefuseSlice { reason } | Behaviour::RefuseCancel { reason } => {
                check_slice_reason(reason);
            }
            Behaviour::UnknownSlice { state } => assert!(
                matches!(state, OrderState::Unknown | OrderState::Submitted),
                "an unsettled order is Unknown or Submitted"
            ),
            _ => {}
        }
    }
}

/// Takes the first behaviour that fits the request out of the queue.
pub fn take(queue: &mut VecDeque<Behaviour>, is_cancel: bool) -> Option<Behaviour> {
    let used_up = |b: &Behaviour| matches!(b, Behaviour::RefuseTimes { times: 0, .. });
    queue.retain(|behaviour| !used_up(behaviour));
    let place = queue.iter().position(|b| b.fits(is_cancel))?;
    match queue.get_mut(place) {
        Some(Behaviour::RefuseTimes { code, times }) if *times > 1 => {
            *times -= 1;
            Some(Behaviour::RefuseTimes { code, times: 1 })
        }
        _ => queue.remove(place),
    }
}
