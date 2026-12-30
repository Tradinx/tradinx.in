//! What must be known of the lead before copying begins. Two things must hold
//! together, or a fill is in only one of its orders and its positions:
//!
//! 1. Every fill of the orders is in the positions: they were read some time
//!    after the last fill that is known.
//! 2. Every fill of the positions is in the orders: Cirrus has read the order
//!    book some time after the positions, and the feed has told all of it.
//!
//! Cirrus can read both at the same moment each time. So positions are kept
//! until the order book is new enough, as long as nothing fills.

use std::collections::BTreeSet;
use std::fmt;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use tradinx_cirrus::{AccountPositions, AccountView, OrderData};
use tradinx_core::{AccountId, InstrumentId, LeadOrder};

use super::super::known::{nets_of, Nets};
use super::super::login::with_login;
use super::super::orders::lead_order;
use super::super::Ctx;
use super::state::UserLoop;
use crate::india;

/// A fill can be missing in positions that Cirrus read this soon after it: the
/// broker needs some time, and so does the read. For the same reason one can be
/// missing in an order book that was read this soon after the positions.
const LAG: TimeDelta = TimeDelta::seconds(7);
/// So long after a fill the orders and the positions are usually read, each
/// some time after the other. Later than that it is not the fill that keeps a
/// setup from being turned on.
const TRADING: TimeDelta = TimeDelta::seconds(30);

/// Why a setup is not on yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotReady {
    /// There is no live feed, or no copy of the service is in charge.
    NoFeed,
    LeadNotLoggedIn,
    /// Cirrus has not read the orders or the positions of the lead since then.
    OrdersNotRead,
    /// An order of the lead has filled, and nobody knows what it is.
    OrderNotUsable,
    /// Its orders and its positions do not fit together.
    LeadIsTrading,
    /// What is saved could not be read or changed.
    DatabaseAway,
    /// The access was removed, and the setup could not be saved as off. It counts as
    /// off, and that is tried again all the time.
    BeingTurnedOff,
}

impl fmt::Display for NotReady {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NotReady::NoFeed => "There is no live connection to Cirrus. Try again.",
            NotReady::LeadNotLoggedIn => {
                "The lead account is not logged in to its broker. Log in there and try again."
            }
            NotReady::OrdersNotRead => {
                "The orders of the lead account could not be read. Check its broker login and try \
                 again."
            }
            NotReady::OrderNotUsable => {
                "The lead account has an order of today that cannot be read. Try again on the next \
                 trading day, or choose another lead."
            }
            NotReady::LeadIsTrading => "The lead is trading now. Try again.",
            NotReady::DatabaseAway => "The database cannot be reached. Try again.",
            NotReady::BeingTurnedOff => {
                "This setup copies and exits nothing any more, but it could not be saved as turned \
                 off yet. That is tried again all the time."
            }
        })
    }
}

/// What Cirrus says about the lead now. None where it did not answer.
#[derive(Default)]
pub struct LeadRead {
    /// None when there was nobody to ask about.
    lead: Option<AccountId>,
    pub(super) accounts: Option<Vec<AccountView>>,
    positions: Option<AccountPositions>,
    orders: Option<Vec<OrderData>>,
}

impl LeadRead {
    pub(super) fn of_no_setup() -> LeadRead {
        LeadRead {
            accounts: Some(Vec::new()),
            ..LeadRead::default()
        }
    }

    /// When Cirrus had last read the order book by then.
    fn orders_read_at(&self, lead: &AccountId) -> Option<DateTime<Utc>> {
        let mut accounts = self.accounts.iter().flatten();
        let view = accounts.find(|view| view.account == *lead);
        view.and_then(|view| view.last_update_at)
    }
}

/// The open positions of the lead as Cirrus has read them.
#[derive(Clone)]
pub struct ReadPositions {
    lead: AccountId,
    at: DateTime<Utc>,
    nets: Nets,
}

/// What of the lead must be of one moment.
pub(super) enum Meant {
    /// A new book counts from all of it.
    Everything,
    /// Only this contract, and only orders that can have filled on this day.
    Contract(InstrumentId, NaiveDate),
}

impl Meant {
    fn has(&self, instrument: &InstrumentId) -> bool {
        match self {
            Meant::Everything => true,
            Meant::Contract(own, _) => own == instrument,
        }
    }

    fn has_order(&self, row: &OrderData) -> bool {
        let is_of_the_day = match self {
            Meant::Everything => true,
            Meant::Contract(_, day) => can_fill_on(row, *day),
        };
        is_of_the_day && self.has(&row.instrument_token)
    }

    /// Those that are open.
    fn nets(&self, nets: Nets) -> Nets {
        let nets = nets.into_iter();
        nets.filter(|(key, net)| *net != 0 && self.has(&key.instrument))
            .collect()
    }
}

/// An order from the evening before fills in the morning, and keeps the time at which
/// it was made. One that ended before this day has no other fills any more.
fn can_fill_on(row: &OrderData, day: NaiveDate) -> bool {
    let has_changed = row
        .broker_updated_at
        .is_some_and(|at| india::day(at) == day);
    india::day(row.created_at) == day || has_changed || !row.state.is_final()
}

impl UserLoop {
    /// An account that logs in or is linked while the feed is open may never get
    /// a set of its own. Then it is read, like one that comes back.
    pub(super) fn hear_of(&mut self, account: &AccountId) -> Result<(), NotReady> {
        if self.away.contains_key(account) {
            return Err(NotReady::LeadNotLoggedIn);
        }
        if !self.heard.contains(account) {
            self.is_missing(account);
            return Err(NotReady::OrdersNotRead);
        }
        Ok(())
    }

    /// All orders of the lead, when the feed and a read agree about those that are
    /// meant.
    pub(super) fn orders_to_begin(
        &self,
        lead: &AccountId,
        read: &LeadRead,
        meant: &Meant,
    ) -> Result<Vec<LeadOrder>, NotReady> {
        let mut orders = Vec::new();
        for row in self.rows.of(lead) {
            let (has_filled, is_meant) = (row.filled_qty > 0, meant.has_order(row));
            if has_filled && id_of(row).is_none() {
                if is_meant {
                    // It would look like a new one as soon as it gets its ID.
                    return Err(NotReady::OrderNotUsable);
                }
                continue;
            }
            match lead_order(row) {
                Ok(order) => orders.push(order),
                Err(error) if has_filled && is_meant => {
                    tracing::warn!(tag = row.order_tag, %error, "an order of a lead cannot be used");
                    return Err(NotReady::OrderNotUsable);
                }
                Err(error) => {
                    tracing::warn!(tag = row.order_tag, %error, "an order of a lead is left out");
                }
            }
        }
        let read = read.orders.as_ref().ok_or(NotReady::OrdersNotRead)?;
        let is_meant = |row: &&OrderData| meant.has_order(row);
        let known = self.rows.of(lead).filter(is_meant);
        match fills(read.iter().filter(is_meant)) == fills(known) {
            true => Ok(orders),
            false => Err(NotReady::LeadIsTrading),
        }
    }

    /// Why the order book is not new enough yet. Each fill makes the wait for it
    /// begin anew.
    pub(super) fn why_not_every_order(&self, lead: &AccountId, meant: &Meant) -> NotReady {
        let now = self.ctx.clock.now();
        let last = self.last_fill(lead, meant);
        match last.is_some_and(|last| now - last < TRADING) {
            true => NotReady::LeadIsTrading,
            false => NotReady::OrdersNotRead,
        }
    }

    /// Positions that have every fill that is known. Those that were `kept` from
    /// an earlier look are better, because the order book must be newer.
    pub(super) fn positions_to_keep(
        &self,
        lead: &AccountId,
        kept: Option<ReadPositions>,
        read: &LeadRead,
        meant: &Meant,
    ) -> Result<ReadPositions, NotReady> {
        // The setup can have got another lead since the read began.
        let positions = read.positions.as_ref();
        let positions = positions.filter(|_| read.lead.as_ref() == Some(lead));
        let positions = positions.ok_or(NotReady::OrdersNotRead)?;
        let newest = ReadPositions {
            lead: lead.clone(),
            at: positions.updated_at.ok_or(NotReady::OrdersNotRead)?,
            nets: meant.nets(nets_of(&positions.data)),
        };
        let told = self.ctx.known.nets(lead).map(|nets| meant.nets(nets));
        if told.is_some_and(|told| told != newest.nets) {
            return Err(NotReady::LeadIsTrading);
        }
        let last = self.last_fill(lead, meant);
        let has_all = |row: &ReadPositions| last.is_none_or(|last| row.at >= last + LAG);
        let kept = kept.filter(|kept| kept.is_like(&newest) && has_all(kept));
        let best = kept.or_else(|| Some(newest).filter(has_all));
        best.ok_or(NotReady::LeadIsTrading)
    }

    fn last_fill(&self, lead: &AccountId, meant: &Meant) -> Option<DateTime<Utc>> {
        let now = self.ctx.clock.now();
        self.rows.last_fill(lead, now, |row| meant.has_order(row))
    }
}

/// True when the order book was read long enough after these positions.
pub(super) fn has_every_order(
    positions: &ReadPositions,
    lead: &AccountId,
    read: &LeadRead,
) -> bool {
    let read_at = read.orders_read_at(lead);
    read_at.is_some_and(|read_at| read_at >= positions.at + LAG)
}

impl ReadPositions {
    fn is_like(&self, other: &ReadPositions) -> bool {
        self.lead == other.lead && self.nets == other.nets
    }

    pub(super) fn into_nets(self) -> Nets {
        self.nets
    }
}

fn id_of(row: &OrderData) -> Option<&str> {
    row.order_id.as_deref().filter(|id| !id.is_empty())
}

/// The ID and the filled units of each order that has one of them.
fn fills<'a>(rows: impl IntoIterator<Item = &'a OrderData>) -> BTreeSet<(Option<&'a str>, i64)> {
    let rows = rows.into_iter().map(|row| (id_of(row), row.filled_qty));
    rows.filter(|(id, filled)| id.is_some() || *filled > 0)
        .collect()
}

/// In this order: the orders are at least as new as the time that the account
/// gives for them. In the end Cirrus is asked to read the lead again, so that
/// the next look is a newer one.
pub(super) async fn read_lead(ctx: &Ctx, lead: &AccountId) -> LeadRead {
    let cirrus = &ctx.cirrus;
    let positions = |token| async move { cirrus.positions(&token, lead).await };
    let positions = with_login(ctx, positions).await;
    let accounts = with_login(ctx, |token| async move { cirrus.accounts(&token).await }).await;
    let orders = with_login(
        ctx,
        |token| async move { cirrus.orders(&token, lead).await },
    )
    .await;
    let refresh = |token| async move { cirrus.refresh(&token, lead).await };
    if let Err(error) = with_login(ctx, refresh).await {
        tracing::warn!(account = lead.0, %error, "a lead was not read again");
    }
    LeadRead {
        lead: Some(lead.clone()),
        accounts: accounts.ok(),
        positions: positions.ok().flatten(),
        orders: orders.ok().flatten(),
    }
}
