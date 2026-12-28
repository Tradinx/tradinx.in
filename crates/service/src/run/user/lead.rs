//! From an update of a lead to copies that are saved and on their way.

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::NaiveDate;
use tradinx_cirrus::OrderData;
use tradinx_core::{
    day_of, on_lead_order, with_expired, AccountId, Book, Conditions, LeadOrder, Seen, Setup,
    SetupState,
};

use super::super::market::{tick_now, until_answered};
use super::super::orders::lead_order;
use super::conflicts::Conflicts;
use super::daily::with_stops;
use super::state::{Report, UserLoop};
use super::today::{book_of_today, contracts_of};
use crate::days::Days;
use crate::open::holds_copied;
use crate::store::{Found, StoreError};

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// So often is one order tried while the database does not answer. After that
/// its setup is one that fails, and the others go on.
const MOST_OUTAGES: u32 = 3;

/// Growing waits while the database is away.
pub(super) struct Waits(Duration);

impl Default for Waits {
    fn default() -> Self {
        Waits(FIRST_WAIT)
    }
}

impl UserLoop {
    /// Waits before the next try. Fails when this loop is to end.
    pub(super) async fn wait(&self, waits: &mut Waits) -> Result<(), StoreError> {
        tokio::select! {
            () = self.stop.cancelled() => return Err(StoreError::LeaseLost),
            () = self.ctx.clock.pause(waits.0) => {}
        }
        waits.0 = (waits.0 * 2).min(LONGEST_WAIT);
        Ok(())
    }

    /// The orders are in the order in which they are to be counted. Nothing
    /// happens for an account that is no lead.
    pub(super) async fn on_lead_rows(
        &mut self,
        account: &AccountId,
        rows: &[OrderData],
        seen: Seen,
    ) -> Result<(), StoreError> {
        if !self.leads.contains(account) {
            return Ok(());
        }
        let orders = usable(account, rows);
        let setups = self.setups_patiently().await?;
        for setup in &setups.unreadable {
            if setup.account.as_ref() == Some(account) {
                self.cannot_read(setup, &orders).await;
            }
        }
        for setup in setups.rows {
            if setup.lead == *account {
                self.count_in(&setup, &orders, seen).await?;
            }
        }
        Ok(())
    }

    async fn setups_patiently(&self) -> Result<Found<Setup>, StoreError> {
        let mut waits = Waits::default();
        loop {
            match self.ctx.store.found_setups(&self.ctx.user).await {
                Err(StoreError::Unavailable) => self.wait(&mut waits).await?,
                result => return result,
            }
        }
    }

    /// Never passes over an order: with the first that cannot be saved it ends.
    pub(super) async fn copy_orders(
        &mut self,
        setup_id: &str,
        orders: &[LeadOrder],
        seen: Seen,
    ) -> Result<(), StoreError> {
        let (mut orders, mut waits) = (orders.iter().peekable(), Waits::default());
        let (mut view, mut outages, mut conflicts) = (None, 0, Conflicts::default());
        while let Some(order) = orders.peek() {
            let result = match view.take() {
                Some(view) => self.copy_order(view, order, seen).await,
                None => match self.view(setup_id).await {
                    Ok(Some(view)) => self.copy_order(view, order, seen).await,
                    // It was deleted meanwhile, or does not copy.
                    Ok(None) => return Ok(()),
                    Err(error) => Err(error),
                },
            };
            match result {
                Ok(unchanged) => {
                    view = unchanged;
                    (waits, outages, conflicts) = (Waits::default(), 0, Conflicts::default());
                    orders.next();
                }
                Err(StoreError::Conflict | StoreError::NotFound) if conflicts.can_go_on() => {
                    conflicts.wait().await;
                }
                Err(error @ StoreError::Unavailable) if outages < MOST_OUTAGES => {
                    outages += 1;
                    tracing::error!(setup = setup_id, %error, "a fill of a lead waits");
                    self.wait(&mut waits).await?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// The setup and its book as they are saved. One that is off and holds copied
    /// units still counts what its lead does: it sends nothing, but the user is
    /// told when the lead is out.
    pub(super) async fn view(&self, setup_id: &str) -> Result<Option<(Setup, Book)>, StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let setup = store.setup(user, setup_id).await?;
        let book = store.book(user, setup_id).await?;
        let both = setup.zip(book);
        Ok(both.filter(|(setup, book)| setup.state != SetupState::Off || holds_copied(book)))
    }

    /// Gives the view back when this order changed nothing.
    async fn copy_order(
        &mut self,
        view: (Setup, Book),
        order: &LeadOrder,
        seen: Seen,
    ) -> Result<Option<(Setup, Book)>, StoreError> {
        let (setup, saved) = &view;
        let today = self.today();
        let days = &self.days_of(today).await?;
        // What an earlier day has left is counted on that day.
        let book = &match earlier_day(order, today) {
            Some(day) => with_expired(saved, day),
            None => book_of_today(saved, &contracts_of(&self.ctx, saved), today),
        };
        let as_today = &with_stops(setup, days, today);
        let tick = self.tick_of(order);
        // An exit needs no price, so nothing waits for the tick. The order is
        // given again when it is known, and then its entries get their limit.
        let given = LeadOrder {
            average_price: order.average_price.filter(|_| tick.is_some()),
            ..order.clone()
        };
        let (tick, conditions) = (
            tick.unwrap_or_default(),
            self.conditions(setup, book, (today, days)),
        );
        let own_app = &self.ctx.own_app;
        let step = on_lead_order(book, as_today, &given, tick, own_app, seen, &conditions);
        if step.book == *saved && step.copies.is_empty() {
            return Ok(Some(view));
        }
        self.ctx.save_step(setup, saved.version, &step).await?;
        self.start(&step.copies);
        if let Some((order_id, price)) = &step.late_price {
            self.price(&setup.id, order_id, *price, tick).await;
        }
        Ok(None)
    }

    /// Asks for it when it is not known, also for an order that has not filled
    /// yet.
    fn tick_of(&mut self, order: &LeadOrder) -> Option<rust_decimal::Decimal> {
        let instrument = &order.key.instrument;
        let tick = tick_now(&self.ctx, instrument);
        if tick.is_none() && self.ticks_asked.insert(instrument.clone()) {
            let (ctx, instrument) = (self.ctx.clone(), instrument.clone());
            self.aside(Report::TickAsked(instrument.clone()), async move {
                until_answered(&ctx, &instrument).await;
                Report::TickAsked(instrument)
            });
        }
        tick
    }

    fn conditions(&self, setup: &Setup, book: &Book, day: (NaiveDate, &Days)) -> Conditions {
        let accounts = || setup.followers.iter().map(|row| &row.account);
        let logged_in: BTreeSet<AccountId> = accounts()
            .filter(|account| self.is_logged_in(account))
            .cloned()
            .collect();
        Conditions {
            now: self.ctx.clock.now(),
            logged_in,
            day_pnl: self.day_results(setup, book, day),
            day_unreadable: accounts()
                .filter(|account| day.1.is_unreadable(account))
                .cloned()
                .collect(),
        }
    }
}

/// The day of an order that is not of today. One without a day is of now.
fn earlier_day(order: &LeadOrder, today: NaiveDate) -> Option<NaiveDate> {
    let day = order.order_id.as_deref().and_then(day_of);
    day.filter(|day| *day < today)
}

/// The form that the rules use. One that cannot be used is left out.
pub(super) fn usable(account: &AccountId, rows: &[OrderData]) -> Vec<LeadOrder> {
    let orders = rows.iter().filter_map(|row| {
        lead_order(row)
            .inspect_err(|error| {
                let (account, tag) = (&account.0, &row.order_tag);
                tracing::error!(account, tag, %error, "an order of a lead cannot be used");
            })
            .ok()
    });
    orders.collect()
}
