//! One request for an exit.

use std::time::Duration;

use tradinx_cirrus::{CirrusError, ExitOrder};
use tradinx_core::Copy;

use super::super::hours::{is_open, Market, Purpose};
use super::super::ids::exit_key;
use super::super::login::Login;
use super::super::market::market_by_now;
use super::super::Ctx;
use super::answer::{asked, Answer, Asked, Refusal};
use super::position::{holds, Holds};
use crate::tokens::TokenError;

/// The same token twice, and a new one once.
const MOST_CALLS: usize = 3;

/// Sends the last try of this exit, which is saved. The same copy always gives
/// the same key and body. The clock is read last: nothing leaves once the
/// market is closed.
pub async fn ask(
    ctx: &Ctx,
    copy: &Copy,
    login: &mut Login,
    market: Option<Market>,
    is_repeat: bool,
) -> Asked {
    let Some(last) = copy.tries.last() else {
        return Asked::NoAnswer;
    };
    let order = ExitOrder {
        account: copy.follower.clone(),
        instrument_token: copy.key.instrument.clone(),
        product: copy.key.product,
        quantity: last.units,
    };
    let key = exit_key(&ctx.user, &copy.id, copy.attempt);
    // After a request without an answer, nothing but its answer is clear.
    let refused = |refusal| match is_repeat {
        true => Asked::NoAnswer,
        false => Answer::refused(refusal),
    };
    let mut market = market;
    for _ in 0..MOST_CALLS {
        let token = match login.token(ctx).await {
            Ok(token) => token,
            Err(error) => return refused(without_login(error)),
        };
        market = market_by_now(ctx, &copy.key.instrument, market).await;
        if !is_open(market.as_ref(), Purpose::Exit, ctx.clock.now()) {
            return refused(Refusal::closed());
        }
        // It can have turned while the token was fetched.
        if holds(ctx, copy) == Holds::Turned {
            return refused(Refusal::turned());
        }
        let result = ctx.cirrus.exit(&token, &key, &order).await;
        if !matches!(result, Err(CirrusError::Unauthorized)) {
            return asked(copy, result, is_repeat);
        }
        match login.refused(ctx, token).await {
            Ok(Duration::ZERO) => {}
            Ok(wait) => ctx.clock.pause(wait).await,
            Err(error) => return refused(without_login(error)),
        }
    }
    asked(copy, Err(CirrusError::Unauthorized), is_repeat)
}

fn without_login(error: TokenError) -> Refusal {
    match error {
        TokenError::Unavailable => Refusal::no_token(),
        TokenError::AccessRemoved => Refusal::no_access(),
    }
}
