//! Turns one update of a lead order into the copies for every follower.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::book::{Book, Exiting, LeadOrder, LeadProgress, Planned, Waiting};
use crate::copy::{Copy, CopyKind, CopyState};
use crate::entry::{
    check_entry, entry_limit, entry_lots, india_date, Conditions, SkipReason, AT_MARKET,
};
use crate::exit::Share;
use crate::exposure::{exposure, is_leaving};
use crate::fills::{late_price, see, Fill, Seen};
use crate::held::{close_unheld_shares, closing_side, owes_an_exit, units_against, with_missed};
use crate::pieces::as_one;
use crate::setup::{Follower, Setup};
use crate::types::{AccountId, Segment, Side};

/// What one update of a lead order leads to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub book: Book,
    pub fill: Option<Fill>,
    /// Exits first, then entries.
    pub copies: Vec<Copy>,
    /// Lead order ID and price, for its entries that wait for a price.
    pub late_price: Option<(String, Decimal)>,
}

/// Takes one update of a lead order. The same update again gives an equal book
/// and no copies.
///
/// When a follower is stopped or the setup is turned off, its waiting entries
/// are cancelled, what filled is counted and `on_copy_ended` is called, all
/// before the next lead update. An entry that fills later could end up on a
/// side the lead has left in the meantime.
pub fn on_lead_order(
    book: &Book,
    setup: &Setup,
    order: &LeadOrder,
    tick: Decimal,
    own_app: &str,
    seen: Seen,
    conditions: &Conditions,
) -> Step {
    let orders = std::slice::from_ref(order);
    on_lead_orders(book, setup, orders, tick, own_app, seen, conditions)
}

/// The same for orders that count as one, as `together` gives them. An update of one of
/// them that comes later is given alone.
pub fn on_lead_orders(
    book: &Book,
    setup: &Setup,
    orders: &[LeadOrder],
    tick: Decimal,
    own_app: &str,
    seen: Seen,
    conditions: &Conditions,
) -> Step {
    let Some((book, order)) = &as_one(book, orders) else {
        return Step {
            book: book.clone(),
            fill: None,
            copies: Vec::new(),
            late_price: None,
        };
    };
    let (after, fill) = see(book, &setup.lead, order, own_app, seen, conditions.now);
    let (after, price) = match &fill {
        Some(fill) => (after, fill.price),
        None => match late_price(&after, order, own_app) {
            Some((priced, price)) => (priced, Some(price)),
            None => (after, None),
        },
    };
    let step = Step {
        late_price: waiting_price(book, order, price),
        book: after,
        fill,
        copies: Vec::new(),
    };
    match Update::find(book, &step, setup, order, tick, conditions) {
        Some(update) => update.with_copies(&step),
        None => step,
    }
}

/// The price, when an entry of this order was waiting before the update.
fn waiting_price(
    book: &Book,
    order: &LeadOrder,
    price: Option<Decimal>,
) -> Option<(String, Decimal)> {
    let order_id = order.order_id.as_ref()?;
    let is_waited_for = book
        .waiting
        .iter()
        .any(|row| row.lead_order_id == *order_id);
    price
        .filter(|_| is_waited_for)
        .map(|price| (order_id.clone(), price))
}

/// An update that filled units or ended the order.
struct Update<'a> {
    setup: &'a Setup,
    order: &'a LeadOrder,
    order_id: &'a str,
    tick: Decimal,
    conditions: &'a Conditions,
    fill: Option<&'a Fill>,
    progress: &'a LeadProgress,
    /// The lead's net after the update.
    net: i64,
    is_ending: bool,
    lot_size: i64,
}

impl<'a> Update<'a> {
    fn find(
        before: &Book,
        step: &'a Step,
        setup: &'a Setup,
        order: &'a LeadOrder,
        tick: Decimal,
        conditions: &'a Conditions,
    ) -> Option<Update<'a>> {
        let order_id = order.order_id.as_deref()?;
        let progress = step.book.progress(order_id)?;
        let was_done = before.progress(order_id).is_some_and(|saved| saved.is_done);
        let is_ending = progress.is_done && !was_done;
        (step.fill.is_some() || is_ending).then(|| Update {
            setup,
            order,
            order_id,
            tick,
            conditions,
            fill: step.fill.as_ref(),
            progress,
            net: step.book.net(&order.key),
            is_ending,
            lot_size: order.lot_size.max(1),
        })
    }

    fn with_copies(&self, step: &Step) -> Step {
        let followers = || self.setup.followers.iter();
        let step = followers().fold(step.clone(), |step, follower| self.exit(step, follower));
        let step = self.closed_for_late_fills(step);
        let step = self.missed_by_idle(self.missed(step));
        let copying = followers().filter(|follower| self.is_copying(follower));
        copying.fold(step, |step, follower| self.entry(step, follower))
    }

    /// The entries before this fill hold less of what it closed. Those that it
    /// gives come after this.
    fn closed_for_late_fills(&self, step: Step) -> Step {
        let Some(fill) = self.fill else {
            return step;
        };
        let book = step.book.with_closed(&fill.key, &fill.parts, &step.copies);
        Step { book, ..step }
    }

    /// Those that do not copy keep their units when the lead closes its own.
    fn missed(&self, step: Step) -> Step {
        let Some(share) = self.closed().filter(|_| self.fill.is_some()) else {
            return step;
        };
        let (key, side) = (&self.order.key, self.order.side);
        let rows = step.book.held.iter().map(|row| {
            let is_meant = row.key == *key && row.units * side.sign() < 0;
            match is_meant && !self.setup.is_copying(&row.account) {
                true => with_missed(row, &share),
                false => row.clone(),
            }
        });
        let book = Book {
            held: rows.collect(),
            ..step.book.clone()
        };
        Step { book, ..step }
    }

    /// A follower that is stopped gets no entry, so nothing else says later that it
    /// has missed one.
    fn missed_by_idle(&self, step: Step) -> Step {
        let is_opening = self.fill.is_some_and(|fill| fill.opens > 0);
        let followers = self.setup.followers.iter();
        let idle = followers.filter(|follower| is_opening && !self.is_copying(follower));
        idle.fold(step, |step, follower| {
            let book = self.with_cover_missed(&step.book, &follower.account);
            Step { book, ..step }
        })
    }

    /// Changes nothing unless this order buys an option.
    fn with_cover_missed(&self, book: &Book, account: &AccountId) -> Book {
        match self.cover_day() {
            Some(day) => book.with_missed_cover(account, &self.order.key.instrument, day),
            None => book.clone(),
        }
    }

    fn cover_day(&self) -> Option<NaiveDate> {
        let is_option = self.order.segment == Some(Segment::Options);
        let is_cover = is_option && self.order.side == Side::Buy;
        is_cover.then(|| india_date(self.conditions.now))
    }

    fn is_copying(&self, follower: &Follower) -> bool {
        self.setup.is_copying(&follower.account)
    }

    /// Adds the follower's exit, when there is one. Without an exit, a follower
    /// that holds nothing still loses its share of what was closed.
    fn exit(&self, step: Step, follower: &Follower) -> Step {
        let account = &follower.account;
        let Some((side, share)) = self.exit_due(&step.book, follower) else {
            let book = match (self.fill, self.closed()) {
                (Some(fill), Some(share)) => close_unheld_shares(&step.book, account, fill, &share),
                _ => step.book.clone(),
            };
            return Step { book, ..step };
        };
        let copy = Copy {
            side,
            ..self.copy(follower, "exit", CopyKind::Exit { share }, 0)
        };
        let book = with_exit(&step.book, &copy);
        with_copy(step, book, copy)
    }

    /// The side of the follower's exit and what it is for. At most one per
    /// update.
    fn exit_due(&self, book: &Book, follower: &Follower) -> Option<(Side, Share)> {
        if !self.is_copying(follower) {
            return None;
        }
        self.left_behind(book, follower).or_else(|| {
            let closed = self.closed();
            let share = closed.filter(|share| self.is_due_for(book, follower, share))?;
            Some((self.order.side, share))
        })
    }

    /// A full exit for a follower that holds units on a side where the lead had
    /// nothing before this fill: they are left over from an earlier position.
    /// When it is this fill that leaves the side, `closed` gives the full exit.
    /// There is none while one is on its way: a second one would also end the
    /// entries that wait behind the first.
    fn left_behind(&self, book: &Book, follower: &Follower) -> Option<(Side, Share)> {
        let (account, key) = (&follower.account, &self.order.key);
        let fill = self.fill?;
        let side = closing_side(book, account, key)?;
        let is_due = has_left(fill.net_before, side) && !is_leaving(book, account, key, side);
        let share = Share {
            parts: fill.parts.clone(),
            is_flat: true,
        };
        is_due.then_some((side, share))
    }

    /// What this update closed. An order that ends without a fill closes
    /// nothing more, but may still owe its one lot.
    fn closed(&self) -> Option<Share> {
        let parts = match self.fill {
            Some(fill) if fill.closes > 0 => fill.parts.clone(),
            None if self.progress.closed_units > 0 => Vec::new(),
            _ => return None,
        };
        Some(Share {
            parts,
            is_flat: has_left(self.net, self.order.side),
        })
    }

    /// True when the follower may have to exit for what this update closed: it
    /// has a part in it or still owes an exit, or an entry that waits was for
    /// the closed units.
    fn is_due_for(&self, book: &Book, follower: &Follower, share: &Share) -> bool {
        let (account, key, side) = (&follower.account, &self.order.key, self.order.side);
        let is_holding = units_against(book, account, key, side) > 0;
        if self.fill.is_none() {
            let planned = book.planned_for(account, self.order_id);
            let is_leaving = share.is_flat && is_leaving(book, account, key, side);
            let has_closed = planned.has_closed && planned.exit_units == 0;
            return is_holding && has_closed && !is_leaving;
        }
        let mut waiting = book.waiting.iter();
        let is_waiting = waiting.any(|row| {
            let mut parts = share.parts.iter();
            let is_for = share.is_flat || parts.any(|part| part.order_id == row.lead_order_id);
            row.account == *account && row.key == *key && is_for
        });
        let is_part = share.is_flat || !share.parts.is_empty();
        let is_owing = || owes_an_exit(book, account, key, side, self.lot_size);
        is_waiting || is_holding && (is_part || is_owing())
    }

    /// Adds the follower's entry, or the reason why there is none.
    fn entry(&self, step: Step, follower: &Follower) -> Step {
        let opened = self.progress.opened_units;
        if let Some(fill) = self.fill.filter(|fill| fill.opens > 0) {
            let planned = self.lots_before(&step.book, follower, opened - fill.opens);
            let lots = entry_lots(&follower.size, self.whole_lots(opened), planned);
            if lots > 0 {
                return self.enter(step, follower, fill, planned, lots);
            }
        }
        let is_below_one_lot =
            self.is_ending && opened > 0 && self.lots_before(&step.book, follower, opened) == 0;
        if !is_below_one_lot {
            return step;
        }
        let copy = self.copy(follower, "entry", CopyKind::Entry { limit: None }, 0);
        let book = self.with_cover_missed(&step.book, &follower.account);
        with_copy(step, book, skipped(copy, SkipReason::BelowOneLot))
    }

    fn enter(&self, step: Step, follower: &Follower, fill: &Fill, planned: u32, lots: u32) -> Step {
        let units = i64::from(lots).saturating_mul(self.lot_size);
        let copy = |limit| self.copy(follower, "entry", CopyKind::Entry { limit }, units);
        let book = step.book.with_planned(Planned {
            entry_lots: planned.saturating_add(lots),
            ..step.book.planned_for(&follower.account, self.order_id)
        });
        match self.limit(&step.book, follower, fill, lots) {
            Ok(limit) => {
                let copy = copy(limit);
                let book = Book {
                    waiting: with_last(&book.waiting, self.waiting(&copy)),
                    ..book.with_entry_given(&copy)
                };
                with_copy(step, book, copy)
            }
            Err(reason) => {
                let book = self.with_cover_missed(&book, &follower.account);
                with_copy(step, book, skipped(copy(None), reason))
            }
        }
    }

    /// The limit of an allowed entry. None while the lead's price is not known.
    fn limit(
        &self,
        book: &Book,
        follower: &Follower,
        fill: &Fill,
        lots: u32,
    ) -> Result<Option<Decimal>, SkipReason> {
        let exposure = exposure(book, &follower.account, &self.order.key, self.order.side);
        check_entry(
            self.setup,
            follower,
            fill,
            self.order.segment,
            lots,
            exposure,
            self.conditions,
        )?;
        let Some(price) = fill.price else {
            // Any price will do, so there is none to wait for.
            return Ok(follower.max_gap_pct.is_none().then_some(AT_MARKET));
        };
        entry_limit(self.order.side, price, follower.max_gap_pct, self.tick)
            .map(Some)
            .ok_or(SkipReason::NoPrice)
    }

    /// Lots that count as planned once the order has opened `opened` units.
    /// Lots the follower missed, for example while it was stopped, count too,
    /// so they are not caught up.
    fn lots_before(&self, book: &Book, follower: &Follower, opened: i64) -> u32 {
        let planned = book.planned_for(&follower.account, self.order_id);
        let due = entry_lots(&follower.size, self.whole_lots(opened), 0);
        planned.entry_lots.max(due)
    }

    fn whole_lots(&self, units: i64) -> Decimal {
        Decimal::from(units / self.lot_size)
    }

    fn waiting(&self, copy: &Copy) -> Waiting {
        Waiting {
            copy_id: copy.id.clone(),
            lead_order_id: copy.lead_order_id.clone(),
            account: copy.follower.clone(),
            key: copy.key.clone(),
            side: copy.side,
            units: copy.units,
            lot_size: copy.lot_size,
            cover_day: self.cover_day(),
        }
    }

    /// A new copy. Without a fill its ID ends in `-end`, so it differs from
    /// the copy of the last fill.
    fn copy(&self, follower: &Follower, name: &str, kind: CopyKind, units: i64) -> Copy {
        let (fill_id, ending) = match self.fill {
            Some(fill) => (fill.id.clone(), ""),
            None => {
                let (lead, total) = (&self.setup.lead.0, self.progress.filled_units);
                (format!("{lead}:{}:{total}", self.order_id), "-end")
            }
        };
        Copy {
            id: format!("{fill_id}:{}:{name}{ending}", follower.account.0),
            setup_id: self.setup.id.clone(),
            fill_id,
            lead_order_id: self.order_id.to_string(),
            follower: follower.account.clone(),
            key: self.order.key.clone(),
            kind,
            side: self.order.side,
            units,
            lot_size: self.lot_size,
            state: CopyState::Pending,
            reason: None,
            message: None,
            client_tag: None,
            order_ids: Vec::new(),
            refused: Vec::new(),
            tries: Vec::new(),
            is_written_off: false,
            still_open: Vec::new(),
            found_gone: 0,
            closed_late: 0,
            never_placed: 0,
            closed_too_many: 0,
            maybe_too_many: 0,
            known_too_many: 0,
            is_left_behind: false,
            asked_while: None,
            filled_units: 0,
            average_price: None,
            attempt: 0,
            created_at: self.conditions.now,
            sent_at: None,
        }
    }
}

/// True when a lead with this net holds nothing that an order of `side` would
/// close.
pub(crate) fn has_left(net: i64, side: Side) -> bool {
    net * side.sign() >= 0
}

/// The book with this exit on its way.
pub(crate) fn with_exit(book: &Book, copy: &Copy) -> Book {
    let to_take = match &copy.kind {
        CopyKind::Exit { share } => Some(share.clone()),
        CopyKind::Entry { .. } => None,
    };
    let row = Exiting {
        copy_id: copy.id.clone(),
        account: copy.follower.clone(),
        key: copy.key.clone(),
        side: copy.side,
        is_flat: to_take.as_ref().is_some_and(|share| share.is_flat),
        to_take,
        units: 0,
        lot: 0,
        is_by_hand: false,
    };
    Book {
        exiting: with_last(&book.exiting, row),
        ..book.clone()
    }
}

fn skipped(copy: Copy, reason: SkipReason) -> Copy {
    Copy {
        state: CopyState::Skipped,
        reason: Some(reason),
        ..copy
    }
}

fn with_copy(step: Step, book: Book, copy: Copy) -> Step {
    Step {
        book,
        copies: with_last(&step.copies, copy),
        ..step
    }
}

pub(crate) fn with_last<T: Clone>(list: &[T], item: T) -> Vec<T> {
    list.iter().cloned().chain([item]).collect()
}
