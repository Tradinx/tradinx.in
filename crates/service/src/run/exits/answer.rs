//! What Cirrus said about one try of an exit, and what follows from it.

use std::time::Duration;

use tradinx_cirrus::{
    CirrusError, ExitResult, OrderSide, SliceResult, SliceStatus, LOGIN_NEEDED, NO_SESSION,
    RETRYABLE, RETRYABLE_SLICES,
};
use tradinx_core::{Copy, ExitTry, Side};

use super::super::entries::answer::text_of;

// Codes of our own, for what no answer of Cirrus says.

/// Cirrus could not be reached, or there was no token for it.
const NOT_SENT: &str = "not_sent";
/// The position could be flat or turned, so nothing was sent.
const NOT_CERTAIN: &str = "position_not_certain";
/// The market closed before the request left.
const CLOSED: &str = "market_closed";
/// The user has ended the access to Cirrus.
const NO_ACCESS: &str = "access_removed";
/// The exit went to a position on the other side.
const TURNED: &str = "position_turned";
/// It would have, so nothing was sent.
const TURNED_BEFORE: &str = "position_turned_before";
/// Nobody knows what became of a part, and it has no tag to look for.
const LOST_PART: &str = "part_unknown";

const ALREADY_FLAT: &str = "already_flat";
/// The key stands for another request, which may have placed orders.
const KEY_IN_USE: [&str; 2] = ["request_in_progress", "idempotency_key_reused"];
/// These say nothing about an earlier request with the same key. They can come
/// before Cirrus looks at the key at all.
const BEFORE_THE_KEY: [&str; 3] = ["rate_limited", "service_unavailable", "unavailable"];

/// What a refusal leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    TryAgain,
    /// The user must do something first.
    GiveUp,
    LogIn,
    AskForAccess,
    Closed,
    Flat,
    Turned {
        was_sent: bool,
    },
    NobodyKnows,
}

/// Also for a refusal that was saved before a restart.
pub fn then(code: &str) -> Then {
    let is_retryable = RETRYABLE.contains(&code) || RETRYABLE_SLICES.contains(&code);
    match code {
        ALREADY_FLAT => Then::Flat,
        TURNED => Then::Turned { was_sent: true },
        TURNED_BEFORE => Then::Turned { was_sent: false },
        CLOSED => Then::Closed,
        NO_ACCESS => Then::AskForAccess,
        LOST_PART => Then::NobodyKnows,
        NOT_SENT | NOT_CERTAIN => Then::TryAgain,
        NO_SESSION => Then::LogIn,
        code if LOGIN_NEEDED.contains(&code) => Then::LogIn,
        _ if is_retryable => Then::TryAgain,
        _ => Then::GiveUp,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    /// The user reads it.
    pub text: String,
    /// How long Cirrus wants us to wait.
    pub wait: Duration,
}

impl Refusal {
    fn own(code: &str, text: &str) -> Refusal {
        Refusal {
            code: code.into(),
            text: text.into(),
            wait: Duration::ZERO,
        }
    }

    pub fn closed() -> Refusal {
        Refusal::own(CLOSED, "The market is closed.")
    }

    pub fn no_access() -> Refusal {
        Refusal::own(NO_ACCESS, "Cirrus does not accept the login any more.")
    }

    pub fn no_token() -> Refusal {
        Refusal::own(NOT_SENT, "The login could not be renewed.")
    }

    pub fn turned() -> Refusal {
        Refusal::own(TURNED_BEFORE, "The position is on the other side.")
    }

    pub fn not_certain() -> Refusal {
        let text = "It is not certain what the account holds, so nothing was sent.";
        Refusal::own(NOT_CERTAIN, text)
    }
}

/// What became of a request.
#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    Answered(Box<Answer>),
    /// It may have placed orders or not.
    NoAnswer,
}

/// A clear result of one try.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    order_tags: Vec<String>,
    order_ids: Vec<String>,
    placed_units: i64,
    pub refusal: Option<Refusal>,
    /// What else the user should read.
    note: Option<String>,
}

impl Answer {
    pub fn refused(refusal: Refusal) -> Asked {
        Asked::Answered(Box::new(Answer {
            refusal: Some(refusal),
            ..Answer::default()
        }))
    }

    /// Orders that were found in the order book.
    pub fn found(order_tag: String, placed_units: i64) -> Answer {
        Answer {
            order_tags: vec![order_tag],
            placed_units,
            ..Answer::default()
        }
    }

    pub fn of(copy: &Copy, result: &ExitResult) -> Answer {
        if is_turned(copy, result) {
            // Its orders are not ours to follow: they closed something else.
            let refusal = Refusal::own(TURNED, "The position was on the other side.");
            return Answer {
                refusal: Some(refusal),
                ..Answer::default()
            };
        }
        let rows = &result.results;
        let is_placed = |row: &&SliceResult| match row.status {
            SliceStatus::Accepted | SliceStatus::Unknown => can_follow(row),
            SliceStatus::Rejected => false,
        };
        let placed: Vec<_> = rows.iter().filter(is_placed).collect();
        let untagged = placed.iter().filter(|row| row.order_tag.is_none());
        Answer {
            order_tags: placed
                .iter()
                .filter_map(|row| row.order_tag.clone())
                .collect(),
            order_ids: untagged.filter_map(|row| row.order_id.clone()).collect(),
            placed_units: placed.iter().map(|row| row.quantity).sum(),
            refusal: worst(rows),
            note: note(result),
        }
    }

    pub fn has_orders(&self) -> bool {
        self.placed_units > 0
    }

    /// The copy with this answer in its last try.
    pub fn on(&self, copy: &Copy) -> Copy {
        let last = copy.tries.len().saturating_sub(1);
        let tries = copy.tries.iter().enumerate();
        let tries = tries.map(|(place, one)| match place == last {
            true => ExitTry {
                is_answered: true,
                order_tags: self.order_tags.clone(),
                order_ids: self.order_ids.clone(),
                placed_units: self.placed_units,
                refusal: self.refusal.as_ref().map(|refusal| refusal.code.clone()),
                ..one.clone()
            },
            false => one.clone(),
        });
        let text = self.refusal.as_ref().map(|refusal| refusal.text.clone());
        Copy {
            tries: tries.collect(),
            message: text
                .or_else(|| self.note.clone())
                .or_else(|| copy.message.clone()),
            ..copy.clone()
        }
    }
}

/// A stop or target that is still there can open a new position later.
fn note(result: &ExitResult) -> Option<String> {
    let errors = &result.protection_errors;
    let text = "Stops or targets that could not be removed may still fire";
    (!errors.is_empty()).then(|| format!("{text}: {}", errors.join("; ")))
}

fn can_follow(row: &SliceResult) -> bool {
    row.order_tag.is_some() || row.order_id.is_some()
}

/// The position that was closed was not the one of this exit.
fn is_turned(copy: &Copy, result: &ExitResult) -> bool {
    let other = match copy.side {
        Side::Buy => OrderSide::Sell,
        Side::Sell => OrderSide::Buy,
    };
    result.side == other || result.net_qty * copy.side.sign() > 0
}

/// The refusal that decides what is next. A part of which nobody knows
/// anything comes first: a new try could sell its units twice.
fn worst(rows: &[SliceResult]) -> Option<Refusal> {
    let lost = rows
        .iter()
        .find(|row| row.status != SliceStatus::Rejected && !can_follow(row));
    if let Some(lost) = lost {
        let text = lost.message.as_deref();
        let text = text.unwrap_or("The broker did not say what became of a part of it.");
        return Some(Refusal::own(LOST_PART, text));
    }
    let refused = rows
        .iter()
        .filter(|row| row.status == SliceStatus::Rejected);
    let refusals = refused.map(|row| Refusal {
        code: row.reason.clone().unwrap_or_default(),
        text: row.message.clone().unwrap_or_default(),
        wait: wait_of(row.retry_after_ms),
    });
    refusals.max_by_key(|refusal| match then(&refusal.code) {
        Then::TryAgain => (0, refusal.wait),
        Then::LogIn => (2, refusal.wait),
        _ => (1, refusal.wait),
    })
}

fn wait_of(retry_after_ms: Option<u64>) -> Duration {
    retry_after_ms.map_or(Duration::ZERO, Duration::from_millis)
}

/// `is_repeat` says that an earlier request with the same key had no answer. A
/// refusal is then only clear when it comes from a new look at the position.
pub fn asked(copy: &Copy, result: Result<ExitResult, CirrusError>, is_repeat: bool) -> Asked {
    let error = match result {
        Ok(result) => return Asked::Answered(Box::new(Answer::of(copy, &result))),
        Err(error) => error,
    };
    tracing::warn!(copy = copy.id, attempt = copy.attempt, %error, "an exit got no yes");
    let text = text_of(&error);
    if is_unclear(&error, is_repeat) {
        return Asked::NoAnswer;
    }
    match error {
        // Handled above.
        CirrusError::NoAnswer(_) => Asked::NoAnswer,
        CirrusError::Refused {
            code,
            retry_after_ms,
            ..
        } => Answer::refused(Refusal {
            code,
            text,
            wait: wait_of(retry_after_ms),
        }),
        CirrusError::NotSent(_) => Answer::refused(Refusal::own(NOT_SENT, &text)),
        CirrusError::Unauthorized => Answer::refused(Refusal::own(NO_ACCESS, &text)),
        CirrusError::Invalid(_) => Answer::refused(Refusal::own("invalid", &text)),
    }
}

fn is_unclear(error: &CirrusError, is_repeat: bool) -> bool {
    match error {
        CirrusError::NoAnswer(_) => true,
        CirrusError::Refused { code, .. } => {
            let code = code.as_str();
            KEY_IN_USE.contains(&code) || is_repeat && BEFORE_THE_KEY.contains(&code)
        }
        CirrusError::NotSent(_) | CirrusError::Unauthorized => is_repeat,
        CirrusError::Invalid(_) => false,
    }
}

#[cfg(test)]
#[path = "answer_tests.rs"]
mod tests;
