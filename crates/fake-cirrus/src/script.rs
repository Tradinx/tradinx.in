//! Scripted misbehaviour.

use std::collections::VecDeque;
use std::time::Duration;

use tradinx_core::OrderState;

use crate::gate::Gate;
use crate::reply::{check_slice_reason, oauth_status_of, status_of};

/// Each one, but `RevokeAccess`, waits for the next request it fits and is
/// used by that one. A request uses the first one given that fits it, and one
/// that does not fit waits. A replay of a remembered key uses none.
///
/// `DropAnswerAfterPlacing`, `SlowAnswer`, `HoldAnswer` and `RefuseTimes` fit
/// a place, an exit or a cancel; `RefuseCancel` and `UnknownCancel` a cancel;
/// `LoseTokens`, `HoldTokens`, `OddLife` and `RefuseTokens` a request for
/// tokens; the
/// others a place or an exit. A code or reason that the API does not have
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
    /// Give out the tokens, then break the connection without an answer.
    LoseTokens,
    /// Give out the tokens, and answer when the gate is opened.
    HoldTokens(Gate),
    /// Give out tokens with this `expires_in`, or without one. They work as long
    /// as any others.
    OddLife(Option<serde_json::Value>),
    /// Refuse this many requests for tokens with this error. Nothing is done.
    RefuseTokens { error: &'static str, times: u32 },
    /// Every token stops working, at once.
    RevokeAccess,
}

/// What a request asks for.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// A place or an exit.
    Order,
    Cancel,
    Tokens,
}

impl Behaviour {
    fn fits(&self, kind: Kind) -> bool {
        match self {
            Behaviour::DropAnswerAfterPlacing
            | Behaviour::SlowAnswer(_)
            | Behaviour::HoldAnswer(_)
            | Behaviour::RefuseTimes { .. } => kind != Kind::Tokens,
            Behaviour::RefuseCancel { .. } | Behaviour::UnknownCancel { .. } => {
                kind == Kind::Cancel
            }
            Behaviour::LoseTokens
            | Behaviour::HoldTokens(_)
            | Behaviour::OddLife(_)
            | Behaviour::RefuseTokens { .. } => kind == Kind::Tokens,
            _ => kind == Kind::Order,
        }
    }

    /// Stops a test that scripts what the API cannot do.
    pub(crate) fn check(&self) {
        match self {
            Behaviour::RefuseTimes { code, .. } => {
                status_of(code);
            }
            Behaviour::RefuseTokens { error, .. } => {
                oauth_status_of(error);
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

/// How many more requests this one is for.
fn times_left(behaviour: &mut Behaviour) -> Option<&mut u32> {
    match behaviour {
        Behaviour::RefuseTimes { times, .. } | Behaviour::RefuseTokens { times, .. } => Some(times),
        _ => None,
    }
}

/// Takes the first behaviour that fits the request out of the queue.
pub fn take(queue: &mut VecDeque<Behaviour>, kind: Kind) -> Option<Behaviour> {
    queue.retain_mut(|behaviour| times_left(behaviour).is_none_or(|times| *times > 0));
    let place = queue.iter().position(|behaviour| behaviour.fits(kind))?;
    let found = queue.get_mut(place)?;
    let taken = found.clone();
    match times_left(found) {
        Some(times) if *times > 1 => *times -= 1,
        _ => {
            queue.remove(place);
        }
    }
    Some(taken)
}
