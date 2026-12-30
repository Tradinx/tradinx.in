//! One request for an exit.

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::join;
use tradinx_cirrus::{CirrusError, ExitOrder};
use tradinx_core::{Copy, ExitTry};

use super::super::before_exit::LONGEST_LAG;
use super::super::calendar::is_open;
use super::super::entries::count::book_of;
use super::super::hours::{Market, Purpose};
use super::super::ids::exit_key;
use super::super::known::has_passed;
use super::super::login::Login;
use super::super::market::market_by_now;
use super::super::Ctx;
use super::answer::{asked, Asked, Refusal};
use super::ending::{is_exiting, why_dropped};
use super::position::may_be_turned;
use super::progress::is_still_due;
use super::search::tags_like;
use super::still_open::is_up_to_date;
use crate::store::StoreError;
use crate::tokens::TokenError;

/// The same token twice, and a new one once.
const MOST_CALLS: usize = 3;
/// After its first send. Then nobody knows what became of it.
const LONGEST_UNCLEAR: Duration = Duration::from_secs(5 * 60);

/// True when a try without an answer is not repeated any more.
pub fn is_too_late(ctx: &Ctx, last: &ExitTry) -> bool {
    has_passed(last.sent_at, LONGEST_UNCLEAR, ctx.clock.now())
}

/// The last try of an exit. It is saved, and the same copy always gives the same
/// key and body.
pub struct Request<'a> {
    pub ctx: &'a Ctx,
    pub copy: &'a Copy,
    pub market: Option<Market>,
    /// True after a request that had no answer. Then nothing but its answer is
    /// clear.
    pub is_repeat: bool,
    /// True when it was just proven that the position has not turned.
    pub is_proven: bool,
    /// The other exits of the position, as they were when its units were looked
    /// at.
    pub others: &'a [Copy],
    /// The orders that were known before that look.
    pub seen: &'a BTreeSet<String>,
}

impl Request<'_> {
    /// Sends it. What can take long comes first, and the clock is read last. It
    /// fails when this process may not send any more, or when nobody can say.
    pub async fn send(self, login: &mut Login) -> Result<Asked, StoreError> {
        let (ctx, copy) = (self.ctx, self.copy);
        let Some(last) = copy.tries.last() else {
            return Ok(Asked::NoAnswer);
        };
        let order = ExitOrder {
            account: copy.follower.clone(),
            instrument_token: copy.key.instrument.clone(),
            product: copy.key.product,
            quantity: last.units,
        };
        let key = exit_key(&ctx.user, &copy.id, copy.attempt);
        let mut market = self.market.clone();
        for _ in 0..MOST_CALLS {
            let token = match login.token(ctx).await {
                Ok(token) => token,
                Err(error) => return Ok(self.refused(without_login(error))),
            };
            market = market_by_now(ctx, &copy.key.instrument, market).await;
            // Nothing may come between the last look and the request, not even the clock.
            let now = ctx.clock.now();
            let (is_dropped, is_all_shown) = join(self.is_dropped(), self.is_all_shown(now)).await;
            let is_dropped = is_dropped?;
            ctx.store.check_lease(&ctx.lease).await?;
            if is_dropped {
                return Ok(self.refused(Refusal::not_certain()));
            }
            if let Some(refusal) = self.last_look(last, market.as_ref()) {
                return Ok(self.refused(refusal));
            }
            if order.quantity <= 0 {
                // Nothing can have come of it before either.
                return Ok(Asked::refused(Refusal::not_certain()));
            }
            let _sending = ctx.gate.send().ok_or(StoreError::LeaseLost)?;
            if !self.is_repeat && copy.tries.len() == 1 {
                let place = (&copy.follower, &copy.key);
                ctx.known.exit_leaves(place, is_all_shown, now);
            }
            let result = match order.product.is_owned() {
                true => ctx.cirrus.sell_owned(&token, &key, &order).await,
                false => ctx.cirrus.exit(&token, &key, &order).await,
            };
            if !matches!(result, Err(CirrusError::Unauthorized)) {
                return Ok(asked(copy, result, self.is_repeat));
            }
            match login.refused(ctx, token).await {
                Ok(Duration::ZERO) => {}
                Ok(wait) => ctx.clock.pause(wait).await,
                Err(error) => return Ok(self.refused(without_login(error))),
            }
        }
        Ok(asked(copy, Err(CirrusError::Unauthorized), self.is_repeat))
    }

    /// True once the follower gets this exit no more. The user is told to turn the
    /// setup off before they exit anything by hand, so from then on no request may
    /// leave, whatever became of the ones before. A new book knows no old exit.
    ///
    /// One that has left cannot be called back. Until Cirrus has carried it out, which
    /// can take as long as a request may, it can still close units that the user exits
    /// too. When it does, they are told.
    async fn is_dropped(&self) -> Result<bool, StoreError> {
        let (ctx, copy) = (self.ctx, self.copy);
        let setup = ctx.setup(&copy.setup_id);
        let (setup, book) = tokio::try_join!(setup, book_of(ctx, copy))?;
        Ok(why_dropped(copy, setup.as_ref()).is_some() || !is_exiting(&book, copy))
    }

    /// Whether the account had the time to show every fill of our own. It is only for the
    /// entries after this exit, so an error does not hold the exit back.
    async fn is_all_shown(&self, now: DateTime<Utc>) -> bool {
        let (ctx, copy) = (self.ctx, self.copy);
        let since = now - LONGEST_LAG;
        let found = ctx.store.may_have_filled(&ctx.user, copy, since).await;
        if let Err(error) = &found {
            tracing::warn!(copy = copy.id, %error, "nobody knows what filled before this exit");
        }
        found == Ok(false)
    }

    /// Why it does not leave now. Nothing is waited for here.
    fn last_look(&self, last: &ExitTry, market: Option<&Market>) -> Option<Refusal> {
        let copy = self.copy;
        if !is_open(
            self.ctx,
            &copy.follower,
            &copy.key.instrument,
            market,
            Purpose::Exit,
        ) {
            return Some(Refusal::closed());
        }
        // Cirrus forgets the key some time after this, and would exit again.
        let is_too_late = self.is_repeat && is_too_late(self.ctx, last);
        // It can have turned, or the connection was lost, while the token was
        // fetched.
        let is_uncertain = !self.is_proven && may_be_turned(self.ctx, self.copy);
        // An earlier order can have filled more while this try was saved.
        let now = self.ctx.clock.now();
        let orders = self.ctx.known.orders(&self.copy.follower);
        let has_more = |exit: &Copy| !is_up_to_date(exit, &orders, now);
        // It can be of an exit that seemed never to have placed any. The next look
        // finds out.
        let has_new = !tags_like(self.ctx, self.copy).is_subset(self.seen);
        let is_too_much =
            has_new || !is_still_due(self.copy, &orders) || self.others.iter().any(has_more);
        (is_too_late || is_uncertain || is_too_much).then(Refusal::not_certain)
    }

    fn refused(&self, refusal: Refusal) -> Asked {
        match self.is_repeat {
            true => Asked::NoAnswer,
            false => Asked::refused(refusal),
        }
    }
}

fn without_login(error: TokenError) -> Refusal {
    match error {
        TokenError::Unavailable => Refusal::no_token(),
        TokenError::AccessRemoved => Refusal::no_access(),
    }
}
