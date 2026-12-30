//! What a successful answer must hold before it is taken for done.

use std::collections::HashSet;

use crate::error::CirrusError;
use crate::wire::{AmendResult, EntryOrder, ExitResult, SliceResult, SliceStatus};

const NOT_ANSWERED: &str = "Cirrus gave no answer for this order";

fn not_answered(index: usize, order: &EntryOrder, account: usize) -> SliceResult {
    SliceResult {
        order_index: index,
        account: order.accounts[account].clone(),
        instrument_token: order.instrument_token.clone(),
        order_tag: None,
        quantity: order.quantity,
        status: SliceStatus::Unknown,
        order_id: None,
        message: Some(NOT_ANSWERED.into()),
        price: order.price.unwrap_or_default(),
        reason: None,
        retry_after_ms: None,
        client_tag: order.client_tag.clone(),
    }
}

/// Adds an `Unknown` result for every order and account without one, so the
/// results that did come are kept.
pub(crate) fn complete(
    orders: &[EntryOrder],
    mut results: Vec<SliceResult>,
) -> Result<Vec<SliceResult>, CirrusError> {
    if results.is_empty() {
        return Err(CirrusError::NoAnswer("an answer with no results".into()));
    }
    let mut answered: HashSet<_> = results
        .iter()
        .map(|r| (r.order_index, r.account.clone()))
        .collect();
    for (index, order) in orders.iter().enumerate() {
        for (place, account) in order.accounts.iter().enumerate() {
            if answered.insert((index, account.clone())) {
                results.push(not_answered(index, order, place));
            }
        }
    }
    Ok(results)
}

/// Units sent without a single result: nothing is known about them.
pub(crate) fn check_exit(exit: ExitResult) -> Result<ExitResult, CirrusError> {
    if exit.exit_qty > 0 && exit.results.is_empty() {
        return Err(CirrusError::NoAnswer("an exit with no results".into()));
    }
    Ok(exit)
}

/// `Ok` only when every part was accepted, a refusal only when none was.
/// Anything between means the order must be read again.
pub(crate) fn cancel_outcome(result: AmendResult) -> Result<(), CirrusError> {
    let parts = result
        .split_orders
        .iter()
        .map(|p| (p.status, &p.message, &p.reason));
    let all: Vec<_> = std::iter::once((result.status, &result.message, &result.reason))
        .chain(parts)
        .collect();
    let accepted = all.iter().filter(|p| p.0 == SliceStatus::Accepted).count();
    if accepted == all.len() {
        return Ok(());
    }
    let unknown = all.iter().find(|p| p.0 == SliceStatus::Unknown);
    let failed = unknown.or_else(|| all.iter().find(|p| p.0 == SliceStatus::Rejected));
    let message = failed.and_then(|p| p.1.clone()).unwrap_or_default();
    let reason = failed.and_then(|p| p.2.clone());
    if unknown.is_some() || accepted > 0 {
        return Err(CirrusError::NoAnswer(format!(
            "the broker may or may not have cancelled all of it: {message}"
        )));
    }
    Err(CirrusError::Refused {
        status: 200,
        code: reason.clone().unwrap_or_else(|| "rejected".into()),
        message,
        reason,
        retry_after_ms: result.retry_after_ms,
    })
}
