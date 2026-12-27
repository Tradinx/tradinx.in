//! Orders of exits that were settled as never placed, and that show up after
//! all. By then their units may have been exited a second time.

use tradinx_core::{AccountId, Copy, ExitTry};

use super::super::Ctx;
use super::count::count_with;
use super::search::{candidates, is_wanted_by_others, CLOCKS_DIFFER_BY};
use super::settle::forgotten_at;
use crate::store::StoreError;

/// Looks for such orders in one account, and counts them together with those
/// that were found before: what they fill can have been missed.
pub async fn search_settled(ctx: &Ctx, account: &AccountId) -> Result<(), StoreError> {
    let now = ctx.clock.now();
    let exits = ctx
        .store
        .exits_never_placed(&ctx.user, account, now)
        .await?;
    for exit in &exits {
        let orders = late_orders(ctx, exit).await?;
        count_with(ctx, &exit.id, |copy| with_orders(copy, &orders)).await?;
    }
    Ok(())
}

/// Tags and units of the orders that the last try has placed. There can be
/// several, and they need not show up together.
async fn late_orders(ctx: &Ctx, exit: &Copy) -> Result<Vec<(String, i64)>, StoreError> {
    let (Some(last), Some(forgotten_at)) = (exit.tries.last(), forgotten_at(exit)) else {
        return Ok(Vec::new());
    };
    let mut left = last.units - last.placed_units;
    let mut found = candidates(ctx, exit, last).await?;
    found.sort_by_key(|(_, whole)| whole.created_at);
    let mut orders = Vec::new();
    for (tag, whole) in found {
        // Later the request could not be carried out any more.
        let is_in_time = whole.created_at <= forgotten_at + CLOCKS_DIFFER_BY;
        let is_its = is_in_time && whole.units <= left;
        if is_its && !is_wanted_by_others(ctx, exit, &whole).await? {
            left -= whole.units;
            orders.push((tag, whole.units));
        }
    }
    Ok(orders)
}

/// They are orders of its last try: the ones before it had an answer.
fn with_orders(copy: &Copy, orders: &[(String, i64)]) -> Copy {
    let last = copy.tries.len().saturating_sub(1);
    let tries = copy.tries.iter().enumerate();
    let tries = tries.map(|(place, one)| match place == last {
        true => orders.iter().fold(one.clone(), with_order),
        false => one.clone(),
    });
    Copy {
        tries: tries.collect(),
        ..copy.clone()
    }
}

fn with_order(one: ExitTry, (tag, units): &(String, i64)) -> ExitTry {
    if one.order_tags.contains(tag) {
        return one;
    }
    ExitTry {
        order_tags: one.order_tags.iter().chain([tag]).cloned().collect(),
        placed_units: one.placed_units + units,
        ..one
    }
}
