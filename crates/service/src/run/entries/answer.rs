//! What Cirrus said about one entry when it was sent.

use tradinx_cirrus::{CirrusError, SliceResult, SliceStatus};
use tradinx_core::{Copy, Refused};

/// With these an earlier request with the same key may have placed the orders,
/// although the first one is a call that may be made again.
const MAYBE_PLACED: [&str; 2] = ["request_in_progress", "idempotency_key_reused"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub refused: Vec<Refused>,
    pub order_ids: Vec<String>,
    /// The text of the first refusal.
    pub message: Option<String>,
}

impl Answer {
    /// `index` is the place of the entry in the request. A slice whose result
    /// is not known is left out: its order shows up, or it does not.
    pub fn of(index: usize, results: &[SliceResult]) -> Answer {
        let with = |status| {
            let own = results.iter().filter(move |row| row.order_index == index);
            own.filter(move |row| row.status == status)
        };
        let refused = with(SliceStatus::Rejected).map(|row| Refused {
            order_tag: row.order_tag.clone(),
            units: row.quantity,
        });
        Answer {
            refused: refused.collect(),
            order_ids: with(SliceStatus::Accepted)
                .filter_map(|row| row.order_id.clone())
                .collect(),
            message: with(SliceStatus::Rejected).find_map(|row| row.message.clone()),
        }
    }

    /// The copy with this answer. The same again changes nothing.
    pub fn on(&self, copy: &Copy) -> Copy {
        Copy {
            refused: self.refused.clone(),
            order_ids: merged(&copy.order_ids, &self.order_ids),
            message: self.message.clone().or_else(|| copy.message.clone()),
            ..copy.clone()
        }
    }
}

/// Both lists without doubles, in their order.
pub fn merged(ids: &[String], more: &[String]) -> Vec<String> {
    let new = more.iter().filter(|id| !ids.contains(id));
    ids.iter().chain(new).cloned().collect()
}

/// True when nobody knows whether the orders were placed. Such a request is
/// never sent again.
pub fn may_have_placed(error: &CirrusError) -> bool {
    match error {
        CirrusError::NoAnswer(_) => true,
        CirrusError::Refused { code, .. } => MAYBE_PLACED.contains(&code.as_str()),
        CirrusError::NotSent(_) | CirrusError::Unauthorized | CirrusError::Invalid(_) => false,
    }
}

/// What the user reads about a refusal.
pub fn text_of(error: &CirrusError) -> String {
    match error {
        CirrusError::Refused { message, .. } if !message.is_empty() => message.clone(),
        error => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_may_have_been_placed_is_known_before_a_repeat() {
        let refused = |code: &str| CirrusError::Refused {
            status: 409,
            code: code.into(),
            message: String::new(),
            reason: None,
            retry_after_ms: None,
        };
        // Cirrus lets this call be made again, but a new body would be another
        // order.
        assert!(refused("request_in_progress").is_retryable());
        for error in [
            refused("request_in_progress"),
            refused("idempotency_key_reused"),
            CirrusError::NoAnswer("lost".into()),
        ] {
            assert!(may_have_placed(&error), "{error}");
        }
        for error in [
            refused("rate_limited"),
            CirrusError::NotSent("no connection".into()),
            CirrusError::Unauthorized,
        ] {
            assert!(!may_have_placed(&error), "{error}");
        }
    }
}
