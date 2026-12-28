//! Setups and copies that this version cannot read. The user is told about each,
//! and everything else goes on.

use std::collections::BTreeSet;

use tradinx_core::{LeadOrder, Setup};

use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind, Solved};
use crate::store::{Found, Unreadable};

impl UserLoop {
    /// A setup that cannot be read is one that fails: its orders are kept, and
    /// given again when it can be read.
    pub(super) async fn tell_unreadable_setups(&mut self, setups: &Found<Setup>) {
        for setup in &setups.unreadable {
            self.cannot_read(setup, &[]).await;
        }
    }

    /// The same with orders that its lead has now.
    pub(super) async fn cannot_read(&mut self, setup: &Unreadable, orders: &[LeadOrder]) {
        let Some(setup_id) = &setup.setup_id else {
            tracing::error!("a setup without a name cannot be read");
            return;
        };
        let lead = setup.account.as_ref();
        let unsaved = match lead {
            Some(lead) => self.unsaved_of(setup_id, lead, orders).await,
            None => vec![(ANY_ORDER.to_string(), 1)],
        };
        let alert = Alert {
            unsaved,
            ..texts::setup_unreadable(setup_id, lead)
        };
        self.keep_failing(setup_id, alert).await;
    }

    /// Nobody follows the order of such a copy. The user is told once for each
    /// setup, and the alert closes when they can be read again.
    pub(super) async fn tell_unreadable_copies(&mut self, copies: &[Unreadable], open: &[&Alert]) {
        let is_it = |alert: &&&Alert| alert.kind == AlertKind::CopyUnreadable;
        let open: Vec<_> = open.iter().filter(is_it).collect();
        self.told_copies
            .extend(open.iter().map(|alert| alert.setup_id.clone()));
        let broken: BTreeSet<_> = copies.iter().map(|copy| &copy.setup_id).collect();
        for setup_id in &broken {
            let own = copies.iter().filter(|copy| copy.setup_id == **setup_id);
            let accounts = own.filter_map(|copy| copy.account.as_ref());
            let alert = texts::copy_unreadable(setup_id.as_deref(), &accounts.collect());
            if self.told_copies.insert((*setup_id).clone()) {
                self.ctx.raise(alert).await;
            } else if open.is_empty() {
                let raise = self.ctx.store.raise_alert(&self.ctx.user, &alert);
                if let Err(error) = raise.await {
                    tracing::error!(%error, "an alert was not saved");
                }
            }
        }
        let over = self.told_copies.iter();
        let over: Vec<_> = over.filter(|id| !broken.contains(id)).cloned().collect();
        for setup_id in over {
            // Without a name every setup is meant, so that has to wait.
            if setup_id.is_some() || broken.is_empty() {
                self.are_readable_again(setup_id).await;
            }
        }
    }

    async fn are_readable_again(&mut self, setup_id: Option<String>) {
        let solved = Solved {
            kinds: vec![AlertKind::CopyUnreadable],
            account: None,
            key: None,
            setup_id: setup_id.clone(),
            copy_id: None,
        };
        match self.ctx.store.solve_alerts(&self.ctx.user, &solved).await {
            Ok(()) => {
                self.told_copies.remove(&setup_id);
            }
            Err(error) => tracing::error!(?setup_id, %error, "an alert was not closed"),
        }
    }
}

/// Stands for an order that nobody knows. No book ever has it, so the alert
/// stays until the user has compared the accounts.
const ANY_ORDER: &str = "";
