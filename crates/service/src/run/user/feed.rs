//! The events of the feed. A set of snapshots is only used as a whole.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

use tradinx_cirrus::{FeedEvent, HoldingRow, OrderData, PositionRow};
use tradinx_core::AccountId;

use super::super::entries::{
    forget_all_positions, forget_positions, take_holdings, take_orders, take_positions,
};
use super::combining::Came;
use super::rows::oldest_first;
use super::state::UserLoop;
use crate::store::StoreError;

/// Between `Connected` and `Ready`.
#[derive(Default)]
pub struct Set {
    orders: BTreeMap<AccountId, Vec<OrderData>>,
    positions: BTreeMap<AccountId, Vec<PositionRow>>,
    holdings: BTreeMap<AccountId, Vec<HoldingRow>>,
    /// Orders that changed before the set was complete.
    changes: Vec<(AccountId, OrderData)>,
}

const POSITIONS: &str = "positions";
/// Only their prices are used.
const HOLDINGS: &str = "holdings";

impl UserLoop {
    pub(super) async fn on_event(&mut self, event: Option<FeedEvent>) -> Result<(), StoreError> {
        match event {
            None => {
                // It can have broken off without a word.
                self.not_ready();
                (self.feed, self.set) = (None, None);
            }
            Some(FeedEvent::Connected { .. }) => {
                self.not_ready();
                self.set = Some(Set::default());
            }
            Some(FeedEvent::Lost { access_removed }) => {
                self.not_ready();
                self.set = None;
                if access_removed {
                    self.on_access_removed().await?;
                }
            }
            Some(FeedEvent::Ready) => self.on_ready().await?,
            Some(FeedEvent::Missing {
                account,
                kind,
                code,
            }) => self.on_missing(&account, kind.as_deref(), &code),
            Some(FeedEvent::Orders { account, orders }) => match &mut self.set {
                Some(set) => {
                    set.orders.insert(account, orders);
                }
                None => self.on_orders(&account, &orders).await?,
            },
            Some(FeedEvent::Positions { account, rows }) => match &mut self.set {
                Some(set) => {
                    set.positions.insert(account, rows);
                }
                None => take_positions(&self.ctx, &account, &rows),
            },
            Some(FeedEvent::Holdings { account, rows }) => match &mut self.set {
                Some(set) => {
                    set.holdings.insert(account, rows);
                }
                None => take_holdings(&self.ctx, &account, &rows),
            },
            Some(FeedEvent::Order { account, order }) => match &mut self.set {
                Some(set) => set.changes.push((account, *order)),
                None => self.on_order(&account, &order).await?,
            },
        }
        Ok(())
    }

    /// What was told of positions may be over by now, and an exit that counts on
    /// it could sell what is the user's own.
    fn not_ready(&mut self) {
        self.is_ready.store(false, Ordering::SeqCst);
        self.heard.clear();
        self.ctx.shown.not_ready();
        forget_all_positions(&self.ctx);
    }

    /// Not known is not empty: what the account holds is forgotten, and nothing
    /// else is concluded.
    fn on_missing(&mut self, account: &AccountId, kind: Option<&str>, code: &str) {
        tracing::warn!(
            account = account.0,
            kind,
            code,
            "Cirrus does not know this now"
        );
        if kind.is_none_or(|kind| kind == POSITIONS) {
            forget_positions(&self.ctx, account);
            if let Some(set) = &mut self.set {
                set.positions.remove(account);
            }
        }
        if !matches!(kind, Some(POSITIONS | HOLDINGS)) {
            if let Some(set) = &mut self.set {
                set.orders.remove(account);
            }
            self.heard.remove(account);
            self.is_missing(account);
        }
    }

    async fn on_ready(&mut self) -> Result<(), StoreError> {
        let set = self.set.take().unwrap_or_default();
        for (account, rows) in &set.positions {
            take_positions(&self.ctx, account, rows);
        }
        for (account, rows) in &set.holdings {
            take_holdings(&self.ctx, account, rows);
        }
        for (account, orders) in &set.orders {
            self.hear(account, orders);
            // Counts what has filled in the followers before anything is sent.
            take_orders(&self.ctx, account, orders, true).await;
        }
        self.in_the_set(&set.orders).await?;
        self.is_ready.store(true, Ordering::SeqCst);
        self.feed_is_back().await;
        self.look_at_setups().await?;
        // First what is open already, in its own order, then what is new.
        self.is_recovered = true;
        for account in set.orders.keys().filter(|id| self.leads.contains(id)) {
            self.prove_open(account);
        }
        self.sweep().await?;
        for (account, orders) in &set.orders {
            self.on_lead_rows(account, &oldest_first(orders), Came::Book)
                .await?;
        }
        self.ask_what_is_owed(None).await;
        for (account, order) in &set.changes {
            self.on_order(account, order).await?;
        }
        Ok(())
    }

    /// A whole order book outside a set. Its fills can be old, so without a time
    /// of the broker none of them counts as one of now.
    async fn on_orders(
        &mut self,
        account: &AccountId,
        orders: &[OrderData],
    ) -> Result<(), StoreError> {
        let came = match self.rows.has_news(account, orders) {
            true => Came::Book,
            false => Came::KnownBook,
        };
        self.hear(account, orders);
        take_orders(&self.ctx, account, orders, true).await;
        self.on_lead_rows(account, &oldest_first(orders), came)
            .await
    }

    /// The whole order book of an account.
    pub(super) fn hear(&mut self, account: &AccountId, orders: &[OrderData]) {
        self.rows.replace(account, orders, self.ctx.clock.now());
        self.heard.insert(account.clone());
    }

    async fn on_order(&mut self, account: &AccountId, order: &OrderData) -> Result<(), StoreError> {
        self.rows.update(account, order, self.ctx.clock.now());
        let one = std::slice::from_ref(order);
        take_orders(&self.ctx, account, one, false).await;
        self.on_lead_rows(account, one, Came::Live).await
    }
}
