//! Everything that is saved and not over is taken up from here: after a stop,
//! after a save of which nobody knew whether it arrived, and once a second for
//! whatever else was left.

use rust_decimal::Decimal;
use tradinx_core::{Copy, CopyKind, CopyState, Seen, SkipReason};

use super::super::entries::{price_entries, save::skip, saved_price};
use super::super::exits::run_copies;
use super::super::market::tick_now;
use super::state::{Report, UserLoop};
use crate::store::StoreError;

fn is_exit(copy: &Copy) -> bool {
    matches!(copy.kind, CopyKind::Exit { .. })
}

pub(super) fn is_open_exit(copy: &Copy) -> bool {
    is_exit(copy) && matches!(copy.state, CopyState::Pending | CopyState::Sent)
}

/// Entries that are sent have their own loop, and nothing sends them again.
fn is_to_run(copy: &Copy) -> bool {
    match copy.kind {
        CopyKind::Exit { .. } => is_open_exit(copy),
        CopyKind::Entry { limit } => copy.state == CopyState::Pending && limit.is_some(),
    }
}

fn waits_for_price(copy: &Copy) -> bool {
    copy.state == CopyState::Pending && copy.kind == CopyKind::Entry { limit: None }
}

impl UserLoop {
    /// Hands copies on that nobody works on yet. They are in their lines when
    /// this ends, in the order in which they are given.
    ///
    /// After a start an order that was sent before may have filled meanwhile, so
    /// nothing runs before the whole order book of its account is known.
    pub(super) fn start(&mut self, copies: &[Copy]) {
        let is_new = |copy: &&Copy| {
            is_to_run(copy)
                && !self.running.contains(&copy.id)
                && self.ctx.known.has_order_book(&copy.follower)
        };
        let new: Vec<Copy> = copies.iter().filter(is_new).cloned().collect();
        self.hand_on(&new);
    }

    pub(super) fn hand_on(&mut self, copies: &[Copy]) {
        if copies.is_empty() {
            return;
        }
        let ids: Vec<String> = copies.iter().map(|copy| copy.id.clone()).collect();
        self.running.extend(ids.iter().cloned());
        let work = run_copies(&self.ctx, copies);
        self.aside(Report::Over(ids.clone()), async move {
            work.await;
            Report::Over(ids)
        });
    }

    pub(super) async fn sweep(&mut self) -> Result<(), StoreError> {
        if !self.is_recovered || self.is_out {
            return Ok(());
        }
        let open = match self.ctx.store.open_copies(&self.ctx.user).await {
            Ok(open) => open,
            Err(error) => {
                tracing::error!(%error, "the open copies were not read");
                return Ok(());
            }
        };
        let is_known = |copy: &Copy| self.ctx.known.has_order_book(&copy.follower);
        let (ready, held): (Vec<Copy>, Vec<Copy>) = open.into_iter().partition(is_known);
        self.end_entries(&held).await;
        self.start(&ready);
        let is_open = |id: &String| ready.iter().any(|copy| copy.id == *id);
        self.no_price_since.retain(|id, _| is_open(id));
        for copy in ready.iter().filter(|copy| waits_for_price(copy)) {
            self.look_for_price(copy).await?;
        }
        Ok(())
    }

    /// Of accounts that Cirrus does not know now. An entry is over then, and an
    /// exit waits for the login.
    async fn end_entries(&self, copies: &[Copy]) {
        let is_entry = |copy: &&Copy| copy.state == CopyState::Pending && !is_exit(copy);
        for entry in copies.iter().filter(is_entry) {
            skip(&self.ctx, entry, SkipReason::LoginNeeded).await;
        }
    }

    /// The price can be saved already, or be known since the tick is.
    async fn look_for_price(&mut self, copy: &Copy) -> Result<(), StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let tick = tick_now(&self.ctx, &copy.key.instrument);
        if let Some(tick) = tick {
            let book = store.book(user, &copy.setup_id).await;
            let book = book.ok().flatten();
            let price = book.as_ref();
            let price = price.and_then(|book| saved_price(book, &copy.lead_order_id));
            if let Some(price) = price {
                self.price(&copy.setup_id, &copy.lead_order_id, price, tick)
                    .await;
                return Ok(());
            }
            let setup = store.setup(user, &copy.setup_id).await.ok().flatten();
            if let Some(setup) = setup {
                let pieces = book
                    .iter()
                    .flat_map(|book| book.pieces_of(&copy.lead_order_id));
                let ids = pieces
                    .map(|(id, _)| id)
                    .chain([copy.lead_order_id.as_str()]);
                let orders = ids.filter_map(|id| self.rows.lead_order(&setup.lead, id));
                let orders = orders.filter(|order| order.average_price.is_some());
                let orders: Vec<_> = orders.collect();
                self.count_in(&setup, &orders, Seen::Live).await?;
            }
        }
        // The wait begins when this loop sees the entry. After a start the price
        // and the tick must be asked for anew.
        let now = self.ctx.clock.steady();
        let since = *self.no_price_since.entry(copy.id.clone()).or_insert(now);
        if now.saturating_sub(since) >= self.ctx.timings.price_wait {
            // Nothing changes when it got its price just now.
            skip(&self.ctx, copy, SkipReason::NoPrice).await;
        }
        Ok(())
    }

    /// Gives the entries of this order their limit and sends them. What fails is
    /// tried again by the next sweep.
    pub(super) async fn price(
        &mut self,
        setup: &str,
        order_id: &str,
        price: Decimal,
        tick: Decimal,
    ) {
        match price_entries(&self.ctx, setup, order_id, price, tick).await {
            Ok(priced) => self.start(&priced),
            Err(error) => tracing::error!(setup, %error, "entries did not get their price"),
        }
    }
}
