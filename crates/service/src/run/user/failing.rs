//! A setup for which the orders of its lead cannot be saved. The others go on
//! meanwhile.
//!
//! None of its orders is passed over: until it works again no single order is
//! counted, and all that are known of the lead are given again in their order.
//! Counting twice changes nothing.

use std::time::Duration;

use tradinx_core::{AccountId, LeadOrder, Seen, Setup};

use super::lead::usable;
use super::rows::oldest_first;
use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind, Solved};
use crate::store::StoreError;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(super) struct Failing {
    wait: Duration,
    /// By the steady clock.
    next_at: Duration,
    /// The alert is told once, but it is saved as often as that needs.
    is_alert_saved: bool,
}

impl UserLoop {
    /// Counts these orders in one setup. An error stays with this setup, but a
    /// lost lease ends everything.
    pub(super) async fn count_in(
        &mut self,
        setup: &Setup,
        orders: &[LeadOrder],
        seen: Seen,
    ) -> Result<(), StoreError> {
        let is_whole = seen == Seen::AfterReconnect;
        if !is_whole && self.failing.contains_key(&setup.id) {
            return Ok(());
        }
        match self.copy_orders(&setup.id, orders, seen).await {
            Ok(()) if is_whole => self.works_again(&setup.id).await,
            Ok(()) => {}
            Err(error @ StoreError::LeaseLost) => return Err(error),
            Err(error) => self.has_failed(setup, &error).await,
        }
        Ok(())
    }

    async fn has_failed(&mut self, setup: &Setup, error: &StoreError) {
        tracing::error!(setup = setup.id, %error, "the orders of a lead were not saved");
        let before = self.failing.get(&setup.id).copied();
        let alert = texts::copying_failed(setup);
        let is_alert_saved = match before {
            None => self.ctx.raise(alert).await,
            Some(row) if row.is_alert_saved => true,
            Some(_) => {
                let raise = self.ctx.store.raise_alert(&self.ctx.user, &alert);
                raise.await.is_ok()
            }
        };
        let wait = before.map_or(FIRST_WAIT, |row| (row.wait * 2).min(LONGEST_WAIT));
        let row = Failing {
            wait,
            next_at: self.ctx.clock.steady() + wait,
            is_alert_saved,
        };
        self.failing.insert(setup.id.clone(), row);
    }

    pub(super) async fn works_again(&mut self, setup_id: &str) {
        if !self.failing.contains_key(setup_id) {
            return;
        }
        let solved = Solved {
            kinds: vec![AlertKind::CopyingFailed],
            account: None,
            key: None,
            setup_id: Some(setup_id.to_string()),
            copy_id: None,
        };
        match self.ctx.store.solve_alerts(&self.ctx.user, &solved).await {
            Ok(()) => {
                self.failing.remove(setup_id);
            }
            // It is tried again with the orders.
            Err(error) => tracing::error!(setup_id, %error, "an alert was not closed"),
        }
    }

    /// The open alerts say which setups failed before a restart.
    pub(super) fn remember_failing(&mut self, open: &[&Alert]) {
        let now = self.ctx.clock.steady();
        let failed = open
            .iter()
            .filter(|alert| alert.kind == AlertKind::CopyingFailed);
        for setup_id in failed.filter_map(|alert| alert.setup_id.clone()) {
            self.failing.entry(setup_id).or_insert(Failing {
                wait: FIRST_WAIT,
                next_at: now,
                is_alert_saved: true,
            });
        }
    }

    /// Gives the orders of the lead again to each setup whose wait is over.
    pub(super) async fn try_failing_again(&mut self) -> Result<(), StoreError> {
        let now = self.ctx.clock.steady();
        let due = self.failing.iter().filter(|(_, row)| row.next_at <= now);
        let due: Vec<String> = due.map(|(id, _)| id.clone()).collect();
        for setup_id in due {
            let setup = match self.ctx.store.setup(&self.ctx.user, &setup_id).await {
                Ok(Some(setup)) => setup,
                // It was deleted, so nothing has to be saved any more.
                Ok(None) => {
                    self.works_again(&setup_id).await;
                    continue;
                }
                Err(error) => {
                    tracing::error!(setup_id, %error, "a setup was not read");
                    continue;
                }
            };
            if self.heard.contains(&setup.lead) {
                let orders = self.known_orders(&setup.lead);
                self.count_in(&setup, &orders, Seen::AfterReconnect).await?;
            }
        }
        Ok(())
    }

    fn known_orders(&self, lead: &AccountId) -> Vec<LeadOrder> {
        let rows: Vec<_> = self.rows.of(lead).cloned().collect();
        usable(lead, &oldest_first(&rows))
    }
}
