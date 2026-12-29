//! Which accounts can trade now. One is away when the feed does not know it,
//! when Cirrus says that it is not ready, or when an exit was refused for want
//! of a login.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use tradinx_cirrus::{AccountReadiness, AccountView, OrderData};
use tradinx_core::{AccountId, Seen, SetupState};

use super::super::entries::take_orders;
use super::super::login::with_login;
use super::super::paper::is_paper;
use super::rows::oldest_first;
use super::state::{Report, UserLoop};
use super::texts;
use crate::alerts::{AlertKind, Solved};
use crate::store::StoreError;

/// Since something said that the account cannot trade.
#[derive(Clone, Copy)]
pub struct Away {
    /// The feed did not know it. Then a set that has it ends this.
    by_feed: bool,
    /// When Cirrus had last read its orders by then. Only a newer read shows
    /// that the login works again, and only the clock of Cirrus is used. None
    /// until the accounts were looked at.
    read_at: Option<Option<DateTime<Utc>>>,
}

const BY_FEED: Away = Away {
    by_feed: true,
    read_at: None,
};

impl UserLoop {
    /// Its orders are known, and nothing says that it cannot trade.
    pub(super) fn is_logged_in(&self, account: &AccountId) -> bool {
        !self.is_out && !self.away.contains_key(account) && self.ctx.known.has_order_book(account)
    }

    pub(super) fn is_missing(&mut self, account: &AccountId) {
        self.away.entry(account.clone()).or_insert(BY_FEED);
        self.look_soon();
    }

    /// A new set has the orders of these accounts, and of no others.
    pub(super) async fn in_the_set(
        &mut self,
        orders: &BTreeMap<AccountId, Vec<OrderData>>,
    ) -> Result<(), StoreError> {
        let missing = self.followed.iter().chain(&self.leads);
        let missing: BTreeSet<AccountId> = missing
            .filter(|account| !orders.contains_key(*account))
            .cloned()
            .collect();
        for account in &missing {
            self.is_missing(account);
        }
        for account in orders.keys() {
            if self.away.get(account).is_some_and(|away| away.by_feed) {
                self.is_back(account).await;
            }
        }
        Ok(())
    }

    fn look_soon(&mut self) {
        self.looked_at_accounts = None;
    }

    pub(super) fn look_at_accounts_when_due(&mut self) {
        let timings = &self.ctx.timings;
        let every = match self.away.is_empty() {
            true => timings.accounts_every,
            false => timings.accounts_soon,
        };
        let now = self.ctx.clock.steady();
        let is_due = self
            .looked_at_accounts
            .is_none_or(|last| now.saturating_sub(last) >= every);
        if !is_due || self.is_looking_at_accounts {
            return;
        }
        (self.looked_at_accounts, self.is_looking_at_accounts) = (Some(now), true);
        let ctx = self.ctx.clone();
        self.aside(Report::Accounts(None), async move {
            let cirrus = &ctx.cirrus;
            let read = with_login(&ctx, |token| async move { cirrus.accounts(&token).await });
            let views = read.await.inspect_err(|error| {
                tracing::warn!(%error, "the accounts were not read");
            });
            Report::Accounts(views.ok())
        });
    }

    pub(super) async fn on_accounts(
        &mut self,
        views: Option<Vec<AccountView>>,
    ) -> Result<(), StoreError> {
        self.is_looking_at_accounts = false;
        let Some(views) = views else {
            return Ok(());
        };
        self.ctx.shown.take_accounts(&views);
        self.tell_left_out(&views).await;
        let refused = self.refused_accounts().await;
        for account in self
            .followed
            .union(&self.leads)
            .cloned()
            .collect::<Vec<_>>()
        {
            if self.is_ready() && !self.heard.contains(&account) {
                // It was linked or got its setup after the set. Without this it
                // would only be read with the next connection.
                self.is_missing(&account);
            }
            let view = views.iter().find(|view| view.account == account);
            self.on_account(&account, view, refused.contains(&account));
        }
        Ok(())
    }

    /// A line in the log for each follower that gets no entries because only
    /// paper accounts do. It is told again only after it has been one.
    async fn tell_left_out(&mut self, views: &[AccountView]) {
        if !self.ctx.paper_only {
            return;
        }
        let setups = match self.ctx.store.found_setups(&self.ctx.user).await {
            Ok(found) => found.rows,
            // Whoever needs them tells that they cannot be read.
            Err(_) => return,
        };
        let removed = &self.ctx.removed;
        let on = setups
            .iter()
            .filter(|setup| setup.state == SetupState::On && !removed.is_not_off(&setup.id));
        let rows = on.flat_map(|setup| setup.followers.iter().map(move |row| (setup, row)));
        let left_out = rows.filter(|(_, row)| !is_paper(views, &row.account));
        let left_out: BTreeMap<_, _> = left_out
            .map(|(setup, row)| (row.account.clone(), setup.id.clone()))
            .collect();
        for (account, setup) in &left_out {
            if !self.told_left_out.contains(account) {
                tracing::warn!(
                    setup,
                    account = account.0,
                    "a follower is not a paper account, so it gets no entries"
                );
            }
        }
        self.told_left_out = left_out.into_keys().collect();
    }

    fn on_account(&mut self, account: &AccountId, view: Option<&AccountView>, is_refused: bool) {
        let read_at = view.and_then(|view| view.last_update_at);
        let is_ready = view.is_some_and(|view| view.status == AccountReadiness::Ready);
        if !self.away.contains_key(account) {
            if !is_ready || is_refused {
                let away = Away {
                    by_feed: false,
                    read_at: Some(read_at),
                };
                self.away.insert(account.clone(), away);
            }
            return;
        }
        let Some(away) = self.away.get_mut(account).filter(|_| is_ready) else {
            return;
        };
        let before = *away.read_at.get_or_insert(read_at);
        match read_at > before {
            true => self.read_again(account),
            false => self.ask_to_read(account),
        }
    }

    /// Accounts for which an exit was refused, as the alert says that is open.
    async fn refused_accounts(&self) -> BTreeSet<AccountId> {
        let alerts = self.ctx.store.open_alerts(&self.ctx.user).await;
        let alerts = alerts.unwrap_or_else(|error| {
            tracing::error!(%error, "the open alerts were not read");
            Vec::new()
        });
        let of_login = alerts
            .into_iter()
            .filter(|row| row.alert.kind == AlertKind::LoginNeeded);
        of_login.filter_map(|row| row.alert.account).collect()
    }

    /// An account that logs in while the feed is open may get no new snapshot.
    fn ask_to_read(&self, account: &AccountId) {
        let (ctx, account) = (self.ctx.clone(), account.clone());
        tokio::spawn(async move {
            let (cirrus, account) = (&ctx.cirrus, &account);
            let call = |token| async move { cirrus.refresh(&token, account).await };
            if let Err(error) = with_login(&ctx, call).await {
                tracing::warn!(account = account.0, %error, "an account was not read again");
            }
        });
    }

    fn read_again(&self, account: &AccountId) {
        let (ctx, account) = (self.ctx.clone(), account.clone());
        let report = self.report.clone();
        tokio::spawn(async move {
            let (cirrus, of) = (&ctx.cirrus, &account);
            let call = |token| async move { cirrus.orders(&token, of).await };
            match with_login(&ctx, call).await {
                Ok(Some(orders)) => {
                    // Nobody listens any more when the loop has ended.
                    let _ = report.send(Report::Back(account, orders));
                }
                Ok(None) => {}
                Err(error) => tracing::warn!(account = of.0, %error, "the orders were not read"),
            }
        });
    }

    /// An exit is tried all the same, because Cirrus can be wrong about the
    /// login, and it says in more than one way that it cannot exit now.
    pub(super) async fn tell_who_must_log_in(&mut self) {
        for (account, key) in self.exits_due.clone() {
            if self.away.contains_key(&account) && self.told_waiting.insert(account.clone()) {
                self.ctx.raise(texts::exit_waits(&account, &key)).await;
            }
        }
    }

    pub(super) async fn on_back(
        &mut self,
        account: &AccountId,
        orders: &[OrderData],
    ) -> Result<(), StoreError> {
        if !self.away.contains_key(account) {
            return Ok(());
        }
        self.hear(account, orders);
        take_orders(&self.ctx, account, orders, true).await;
        self.is_back(account).await;
        self.on_lead_rows(account, &oldest_first(orders), Seen::AfterReconnect)
            .await?;
        self.sweep().await?;
        self.ask_what_is_owed(Some(account)).await;
        Ok(())
    }

    async fn is_back(&mut self, account: &AccountId) {
        self.away.remove(account);
        self.told_waiting.remove(account);
        self.solve(AlertKind::LoginNeeded, Some(account)).await;
    }

    /// None for every account.
    pub(super) async fn solve(&self, kind: AlertKind, account: Option<&AccountId>) {
        let solved = Solved {
            kinds: vec![kind],
            account: account.cloned(),
            key: None,
            setup_id: None,
            copy_id: None,
        };
        let solve = self.ctx.store.solve_alerts(&self.ctx.user, &solved);
        if let Err(error) = solve.await {
            tracing::error!(?kind, %error, "an alert was not closed");
        }
    }
}
