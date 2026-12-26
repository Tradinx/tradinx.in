//! Random entries that are given up and fill later, or never.

use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{
    catch_up, on_copy_ended, on_late_fill, Book, CatchUp, Copy, CopyKind, CopyState, LeadOrder,
    Setup, Side,
};

use crate::common::*;
use crate::events::*;
use crate::world::*;

/// One finished order of the lead, and what happens after it.
#[derive(Clone, Debug)]
struct Trade {
    is_buy: bool,
    lots: i64,
    /// The entry does not show up, and fills this many trades later.
    late_by: Option<usize>,
    /// The exits are only sent after the next trade.
    is_exit_slow: bool,
}

fn trades() -> impl Strategy<Value = Vec<Trade>> {
    let trade = (
        any::<bool>(),
        1..9i64,
        prop::option::weighted(0.4, 0..6usize),
        prop::bool::weighted(0.3),
    );
    let trade = trade.prop_map(|(is_buy, lots, late_by, is_exit_slow)| Trade {
        is_buy,
        lots,
        late_by,
        is_exit_slow,
    });
    prop::collection::vec(trade, 1..25)
}

struct Late {
    setup: Setup,
    lot: i64,
    book: Book,
    /// Exits that were not sent, the oldest first.
    exits: Vec<Copy>,
    /// Entries that were given up, and when they fill.
    given_up: Vec<(usize, Copy)>,
    /// True once a late fill met units of the other side. Those are gone, and
    /// nothing buys them back.
    has_crossed: bool,
}

impl Late {
    fn new(lot: i64) -> Late {
        Late {
            setup: copier(),
            lot,
            book: lead_holds(0),
            exits: Vec::new(),
            given_up: Vec::new(),
            has_crossed: false,
        }
    }

    fn trade(&mut self, at: usize, trade: &Trade) -> Checked {
        let side = if trade.is_buy { Side::Buy } else { Side::Sell };
        let order = LeadOrder {
            lot_size: self.lot,
            ..ended(order(&format!("O{at}"), side, trade.lots * self.lot))
        };
        let step = step(&self.book, &self.setup, &order);
        self.book = step.book;
        for copy in step.copies {
            if copy.state != CopyState::Pending {
                continue;
            }
            if matches!(copy.kind, CopyKind::Exit { .. }) {
                self.exits.push(copy);
                continue;
            }
            // An entry is only sent after the exits before it.
            self.send_exits()?;
            if let Some(by) = trade.late_by {
                self.book = on_copy_ended(&self.book, &copy.id);
                self.given_up.push((at + by, copy));
            } else {
                self.book = settle(&self.book, &copy);
            }
        }
        if !trade.is_exit_slow {
            self.send_exits()?;
        }
        Ok(())
    }

    fn send_exits(&mut self) -> Checked {
        while !self.exits.is_empty() {
            let exit = self.exits.remove(0);
            let before = held_by_f(&self.book);
            let (book, sent, _) = settle_part(&self.book, &exit, 10);
            prop_assert!(sent <= before.abs(), "sells {sent} of {before}");
            self.book = book;
        }
        self.catch_up("sent")
    }

    fn catch_up(&mut self, name: &str) -> Checked {
        let id = format!("{name}:{}", self.book.planned.len() + self.exits.len());
        let (f, key) = (account("F"), key("I1"));
        let due = catch_up(&self.book, &self.setup, &f, &key, &id, now());
        if let CatchUp::Exit(due) = due {
            let (book, exit) = *due;
            self.book = book;
            self.exits.push(exit);
            let again = catch_up(&self.book, &self.setup, &f, &key, &id, now());
            let is_flat = self.book.exiting.last().is_some_and(|row| row.is_flat);
            prop_assert!(!is_flat || again == CatchUp::Later, "two full exits");
        }
        Ok(())
    }

    fn fill_late(&mut self, at: usize) -> Checked {
        let is_due = |due: &usize| *due <= at;
        while let Some(place) = self.given_up.iter().position(|(due, _)| is_due(due)) {
            let (_, entry) = self.given_up.remove(place);
            let held = held_by_f(&self.book);
            self.has_crossed |= held * entry.side.sign() < 0;
            let (price, day) = (Decimal::ONE_HUNDRED, today());
            let (units, one) = (entry.units, Decimal::ONE);
            self.book = on_late_fill(&self.book, &entry, units, price, one, day).book;
            self.catch_up(&entry.id)?;
        }
        Ok(())
    }

    /// With nothing on its way: never on another side than the lead, never
    /// more than the lead, and as much when nothing was lost.
    fn check_settled(&self) -> Checked {
        let (lead, held) = (net(&self.book, &key("I1")), held_by_f(&self.book));
        prop_assert!(held * lead >= 0, "holds {held}, the lead {lead}");
        prop_assert!(held.abs() <= lead.abs(), "holds {held}, the lead {lead}");
        prop_assert!(self.has_crossed || held == lead, "{held} of {lead}");
        prop_assert_eq!(&self.book.exiting, &vec![]);
        Ok(())
    }
}

proptest! {
    #![proptest_config(crate::config())]

    #[test]
    fn late_entries_end_where_the_lead_is(trades in trades(), lot in crate::events::lot_size()) {
        let mut late = Late::new(lot);
        for (at, trade) in trades.iter().enumerate() {
            late.trade(at, trade)?;
            late.fill_late(at)?;
        }
        late.fill_late(usize::MAX)?;
        while !late.exits.is_empty() {
            late.send_exits()?;
        }
        late.check_settled()?;
    }

    // `World` compares every late fill, and what is owed after it, with the
    // second model. The orders fill in parts and come back after a close.
    #[test]
    fn late_fills_match_a_second_model(
        events in with_late_entries(rough_events(12)), setup in any_setup(), nets in nets(),
        lot in lot_size(),
    ) {
        for instruments in [1, 2] {
            let updates = updates(&events, instruments, lot);
            let mut world = World::new(setup.clone(), nets, lot);
            play(&mut world, &updates, World::check_flat)?;
            world.end()?;
            world.check_flat()?;
        }
    }

    // With everything filled in the end, a 1x follower holds what the lead has
    // opened since the start, however late it was.
    #[test]
    fn a_late_one_to_one_follower_ends_with_the_lead_units(
        events in with_late_entries(events(4)), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 1, lot);
        let mut world = World::new(copier(), nets, lot);
        play(&mut world, &updates, |_| Ok(()))?;
        world.end()?;
        let layers = world.book.lead_layers.iter();
        let own = layers.filter(|layer| layer.key == key("I1") && !layer.order_id.is_empty());
        let opened: i64 = own.map(|layer| layer.units).sum();
        let held = held_by_f(&world.book);
        prop_assert!(world.has_lost || held.abs() == opened, "{held} of {opened}");
        prop_assert!(held * net(&world.book, &key("I1")) >= 0);
    }
}
