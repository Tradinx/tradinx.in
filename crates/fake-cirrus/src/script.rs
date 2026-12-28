//! Scripted misbehaviour.

use std::collections::VecDeque;
use std::time::Duration;

use tradinx_core::OrderState;

use crate::gate::Gate;
use crate::reply::{check_slice_reason, oauth_status_of, status_of};

/// `RevokeAccess`, `DropStream` and `SkipSeq` happen at once. Each other one
/// waits for the next request it fits and is used by that one. A request uses
/// the first one given that fits it, and one that does not fit waits. A replay
/// of a remembered key uses none.
///
/// `DropAnswerAfterPlacing`, `SlowAnswer`, `HoldAnswer`, `RefuseTimes` and
/// `AskToWait` fit a place, an exit or a cancel; `RefuseCancel` and
/// `UnknownCancel` a cancel; `LoseTokens`, `HoldTokens`, `OddLife` and
/// `RefuseTokens` a request for tokens; `LoseRefresh`, `RefuseRefresh` and
/// `HoldRefresh` a refresh of the positions; `CloseStream` a new stream;
/// `OddSnapshot`, `GapInSnapshot` and `NoSnapshotDone` a set of snapshots; the others a place or an exit. A code
/// or reason that the API does not have panics.
#[derive(Clone, Debug)]
pub enum Behaviour {
    /// Do what is asked, then break the connection without an answer.
    DropAnswerAfterPlacing,
    /// Cirrus dies over the request after the broker got the order: there is no
    /// answer, the key stays in progress until `FakeCirrus::forget_keys`, and
    /// the order is in no list until Cirrus reads the order book anew, or until
    /// `FakeCirrus::show_orders`.
    PlaceUnseen,
    /// The same, and the order stays open at the broker.
    RestUnseen,
    /// The exit is done, but a stop could not be removed and may still fire.
    LeaveProtection,
    /// Do what is asked, and answer only after this long.
    SlowAnswer(Duration),
    /// Do what is asked, and answer when the gate is opened.
    HoldAnswer(Gate),
    /// The request is still on its way until the gate is opened. Until then
    /// nothing is done, and its key is not known.
    HoldRequest(Gate),
    /// Refuse this many requests with this error code. Nothing is done.
    RefuseTimes { code: &'static str, times: u32 },
    /// Refuse this many requests with `rate_limited` and this wait.
    AskToWait { wait: Duration, times: u32 },
    /// Read the accounts, an instrument, an order book or positions now, and
    /// answer when the gate is opened.
    HoldRead(Gate),
    /// Refuse this many of those reads with this error code.
    RefuseReads { code: &'static str, times: u32 },
    /// The same only for order books.
    RefuseOrderBooks { code: &'static str, times: u32 },
    /// This many refreshes are taken, and then nothing is read.
    LoseRefresh { times: u32 },
    /// Refuse this many refreshes with this error code. Nothing is read.
    RefuseRefresh { code: &'static str, times: u32 },
    /// The positions are read again, and the answer comes when the gate is
    /// opened.
    HoldRefresh(Gate),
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
    /// Every token stops working. Open streams end.
    RevokeAccess,
    /// The line of every open stream breaks.
    DropStream,
    /// Every open stream loses one message.
    SkipSeq,
    /// This many new streams are closed with this code right after their
    /// login.
    CloseStream { code: u16, times: u32 },
    /// The next snapshot sets hold a list of orders that cannot be read.
    OddSnapshot { times: u32 },
    /// The next snapshot set loses one message.
    GapInSnapshot,
    /// The next snapshot set never ends.
    NoSnapshotDone,
}

/// What a request asks for.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The way of a place or an exit to Cirrus.
    Arrival,
    /// A place or an exit.
    Order,
    Cancel,
    /// Of the accounts, an instrument, an order book or positions.
    Read,
    OrderBook,
    /// Of the positions.
    Refresh,
    Tokens,
    Stream,
    /// A set of snapshots, at the start of a stream or after a `resync`.
    Snapshots,
}

impl Behaviour {
    fn fits(&self, kind: Kind) -> bool {
        match self {
            Behaviour::DropAnswerAfterPlacing
            | Behaviour::SlowAnswer(_)
            | Behaviour::HoldAnswer(_)
            | Behaviour::AskToWait { .. }
            | Behaviour::RefuseTimes { .. } => matches!(kind, Kind::Order | Kind::Cancel),
            Behaviour::RefuseCancel { .. } | Behaviour::UnknownCancel { .. } => {
                kind == Kind::Cancel
            }
            Behaviour::HoldRequest(_) => kind == Kind::Arrival,
            Behaviour::HoldRead(_) | Behaviour::RefuseReads { .. } => kind == Kind::Read,
            Behaviour::RefuseOrderBooks { .. } => kind == Kind::OrderBook,
            Behaviour::LoseRefresh { .. }
            | Behaviour::RefuseRefresh { .. }
            | Behaviour::HoldRefresh(_) => kind == Kind::Refresh,
            Behaviour::LoseTokens
            | Behaviour::HoldTokens(_)
            | Behaviour::OddLife(_)
            | Behaviour::RefuseTokens { .. } => kind == Kind::Tokens,
            Behaviour::CloseStream { .. } => kind == Kind::Stream,
            Behaviour::OddSnapshot { .. }
            | Behaviour::GapInSnapshot
            | Behaviour::NoSnapshotDone => kind == Kind::Snapshots,
            _ => kind == Kind::Order,
        }
    }

    /// Stops a test that scripts what the API cannot do.
    pub(crate) fn check(&self) {
        match self {
            Behaviour::RefuseTimes { code, .. }
            | Behaviour::RefuseReads { code, .. }
            | Behaviour::RefuseOrderBooks { code, .. }
            | Behaviour::RefuseRefresh { code, .. } => {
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
        Behaviour::RefuseTimes { times, .. }
        | Behaviour::AskToWait { times, .. }
        | Behaviour::RefuseReads { times, .. }
        | Behaviour::RefuseOrderBooks { times, .. }
        | Behaviour::LoseRefresh { times }
        | Behaviour::RefuseRefresh { times, .. }
        | Behaviour::RefuseTokens { times, .. }
        | Behaviour::CloseStream { times, .. }
        | Behaviour::OddSnapshot { times } => Some(times),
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
