//! Random exits of which nobody knows what became, or that are dropped before
//! they are worked out, beside units of the user.
//!
//! `Account` is what the broker has. The book only hears of it what the service
//! would hear.

use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, closable, on_copy_ended, on_exit_dropped, on_exit_failed, on_exit_unknown,
    on_late_fill, on_units_gone, open_units, owed_units, plan_exit, Book, CatchUp, Copy, CopyKind,
    CopyState, LeadOrder, OpenUnits, Setup, Side,
};

use crate::common::*;
use crate::world::Checked;

/// What becomes of the next exit that is sent.
#[derive(Clone, Copy, Debug)]
enum Fate {
    Fills,
    Refused,
    /// The follower was stopped before its units were worked out.
    Dropped,
    /// Nobody answers. That is cleared up so many events later.
    Lost {
        is_placed: bool,
        /// Of ten lots.
        tenths: i64,
        for_events: usize,
    },
}

#[derive(Clone, Debug)]
enum Event {
    Lead {
        is_buy: bool,
        lots: i64,
        /// The entry of it is given up, and fills this much later.
        late_by: Option<usize>,
    },
    /// The user trades by hand.
    User { lots: i64 },
    /// The user closes all that the account holds.
    CloseAll,
}

fn fate() -> impl Strategy<Value = Fate> {
    let lost = (any::<bool>(), 0..=10i64, 0..8usize);
    let lost = lost.prop_map(|(is_placed, tenths, for_events)| Fate::Lost {
        is_placed,
        tenths,
        for_events,
    });
    prop_oneof![
        5 => Just(Fate::Fills),
        1 => Just(Fate::Refused),
        1 => Just(Fate::Dropped),
        4 => lost,
    ]
}

fn events() -> impl Strategy<Value = Vec<(Event, Fate, bool)>> {
    let late = prop::option::weighted(0.25, 0..5usize);
    let lead = (any::<bool>(), 1..9i64, late);
    let lead = lead.prop_map(|(is_buy, lots, late_by)| Event::Lead {
        is_buy,
        lots,
        late_by,
    });
    let event = prop_oneof![
        8 => lead,
        2 => (-6..7i64).prop_map(|lots| Event::User { lots }),
        1 => Just(Event::CloseAll),
    ];
    prop::collection::vec((event, fate(), prop::bool::weighted(0.3)), 1..30)
}

/// All with their sign.
#[derive(Default)]
struct Account {
    copied: i64,
    own: i64,
}

impl Account {
    /// What an exit for so many units closes: Cirrus never opens a position.
    fn exit(&mut self, side: Side, units: i64) -> Result<i64, TestCaseError> {
        let against = |net: i64| (-net * side.sign()).max(0);
        let closes = units.min(against(self.copied + self.own));
        let copied = against(self.copied);
        prop_assert!(closes <= copied, "sells {closes} of {copied} copied units");
        self.copied += side.sign() * closes;
        Ok(closes)
    }
}

struct Lost {
    exit: Copy,
    filled: i64,
    at: usize,
}

struct Doubt {
    setup: Setup,
    lot: i64,
    book: Book,
    account: Account,
    exits: Vec<Copy>,
    lost: Vec<Lost>,
    late: Vec<(usize, Copy)>,
    names: usize,
    /// True once an order was found that closed more than was held. An alert
    /// tells the user, and the book knows nothing of those units.
    is_over: bool,
}

fn doubted(open: &OpenUnits) -> i64 {
    open.in_doubt.iter().map(|(_, units)| *units).sum()
}

impl Doubt {
    fn new(setup: Setup, lot: i64) -> Doubt {
        Doubt {
            setup,
            lot,
            book: lead_holds(0),
            account: Account::default(),
            exits: Vec::new(),
            lost: Vec::new(),
            late: Vec::new(),
            names: 0,
            is_over: false,
        }
    }

    fn owed(&self) -> i64 {
        owed_units(&self.book, &account("F"), &key("I1"))
    }

    fn open(&self) -> OpenUnits {
        self.open_in(&self.book)
    }

    fn open_in(&self, book: &Book) -> OpenUnits {
        open_units(book, Some(&self.setup), &account("F"), &key("I1"))
    }

    fn doubted(&self) -> i64 {
        doubted(&self.open())
    }

    fn event(&mut self, at: usize, event: &Event, fate: Fate) -> Checked {
        match event {
            Event::User { lots } => self.account.own += lots * self.lot,
            Event::CloseAll => self.account.own = -self.account.copied,
            Event::Lead {
                is_buy,
                lots,
                late_by,
            } => {
                let side = if *is_buy { Side::Buy } else { Side::Sell };
                let order = LeadOrder {
                    lot_size: self.lot,
                    ..ended(order(&format!("O{at}"), side, lots * self.lot))
                };
                self.lead(at, &order, late_by.map(|by| at + by), fate)?;
            }
        }
        Ok(())
    }

    fn lead(&mut self, at: usize, order: &LeadOrder, late: Option<usize>, fate: Fate) -> Checked {
        let step = step(&self.book, &self.setup, order);
        self.book = step.book;
        for copy in step.copies {
            match copy.kind {
                _ if copy.state != CopyState::Pending => {}
                CopyKind::Exit { .. } => self.exits.push(copy),
                CopyKind::Entry { .. } => {
                    self.send_exits(at, fate)?;
                    match late {
                        Some(due) => {
                            self.book = on_copy_ended(&self.book, &copy.id);
                            self.late.push((due, copy));
                        }
                        None => {
                            let (book, _, filled) = settle_part(&self.book, &copy, 10);
                            self.book = book;
                            self.account.copied += copy.side.sign() * filled;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The first one meets `fate`, and the others fill.
    fn send_exits(&mut self, at: usize, fate: Fate) -> Checked {
        let mut fate = fate;
        while !self.exits.is_empty() {
            let exit = self.exits.remove(0);
            self.send(at, &exit, fate)?;
            fate = Fate::Fills;
        }
        Ok(())
    }

    fn send(&mut self, at: usize, exit: &Copy, fate: Fate) -> Checked {
        if matches!(fate, Fate::Dropped) {
            return self.drop_exit(exit);
        }
        let free = closable(&self.book, &exit.follower, &exit.key, exit.side);
        let (book, units) = plan_exit(&self.book, exit);
        self.book = book;
        prop_assert!(units <= free, "{units} of {free} that are free");
        let exit = Copy {
            units,
            ..exit.clone()
        };
        match fate {
            _ if units == 0 => self.end(&exit),
            Fate::Dropped => unreachable!("it is not worked out"),
            Fate::Fills => {
                let filled = self.account.exit(exit.side, units)?;
                self.book = fill(&self.book, &exit, filled);
                if filled < units {
                    // Another try finds the account flat, or turned.
                    self.write_off();
                }
                self.end(&exit)
            }
            Fate::Refused => {
                let doubted = self.doubted();
                self.book = on_exit_failed(&self.book, &exit);
                let open = self.open();
                // One that may have sold them has them, or nobody.
                let is_there = self.doubted() - doubted + open.exiting + open.left >= units;
                prop_assert!(is_there, "it is still to be sold");
                Ok(())
            }
            Fate::Lost {
                is_placed,
                tenths,
                for_events,
            } => {
                let most = units / self.lot * tenths / 10 * self.lot;
                let placed = if is_placed { most } else { 0 };
                self.lose(exit, placed, at + for_events)
            }
        }
    }

    /// Nobody answers. What was placed fills all the same.
    fn lose(&mut self, exit: Copy, placed: i64, at: usize) -> Checked {
        let filled = self.account.exit(exit.side, placed)?;
        self.book = on_exit_unknown(&self.book, &exit);
        prop_assert!(self.doubted() >= exit.units, "it may be sold");
        self.lost.push(Lost { exit, filled, at });
        Ok(())
    }

    /// As much is owed as if it had been worked out and then not sold. The one
    /// lot that is due at the end of an order can be more than that. What was in
    /// doubt by then counts: a lost exit may take over the units of this one.
    fn drop_exit(&mut self, exit: &Copy) -> Checked {
        let (planned, units) = plan_exit(&self.book, exit);
        self.book = on_exit_dropped(&self.book, exit);
        let doubted = doubted(&self.open_in(&planned));
        let planned = owed_units(&planned, &exit.follower, &exit.key);
        prop_assert_eq!(self.owed(), planned.max(units + doubted));
        Ok(())
    }

    /// The account has none of the copied units left. What it holds now is the
    /// user's.
    fn write_off(&mut self) {
        self.book = on_units_gone(&self.book, &account("F"), &key("I1"), 0);
        self.account = Account {
            copied: 0,
            own: self.account.copied + self.account.own,
        };
    }

    fn end(&mut self, exit: &Copy) -> Checked {
        self.book = on_copy_ended(&self.book, &exit.id);
        self.catch_up()
    }

    fn catch_up(&mut self) -> Checked {
        self.names += 1;
        let (f, key, id) = (account("F"), key("I1"), format!("next:{}", self.names));
        if let CatchUp::Exit(due) = catch_up(&self.book, &self.setup, &f, &key, &id, now()) {
            let units = plan_exit(&due.0, &due.1).1;
            prop_assert!(units > 0, "an exit of nothing would go on for ever");
            self.book = due.0;
            self.exits.push(due.1);
        }
        Ok(())
    }

    /// Clears up the exits and the entries whose time has come.
    fn clear_up(&mut self, at: usize) -> Checked {
        while let Some(place) = self.lost.iter().position(|lost| lost.at <= at) {
            let Lost { exit, filled, .. } = self.lost.remove(place);
            // Its units may have been written off.
            let mut doubts = self.book.in_doubt.iter();
            if doubts.any(|row| row.copy_id == exit.id) {
                let held = self.book.held_by(&exit.follower, &exit.key);
                let held = held.map_or(0, |row| -exit.side.sign() * row.units);
                self.is_over |= filled - exit.filled_units > held.max(0);
                self.book = fill(&self.book, &exit, filled);
                self.end(&exit)?;
            }
        }
        while let Some(place) = self.late.iter().position(|(due, _)| *due <= at) {
            let (_, entry) = self.late.remove(place);
            let (units, one, day) = (entry.units, Decimal::ONE, today());
            let price = Decimal::ONE_HUNDRED;
            self.account.copied += entry.side.sign() * units;
            self.book = on_late_fill(&self.book, &entry, units, price, one, day).book;
            self.catch_up()?;
        }
        Ok(())
    }

    /// Whatever the follower holds and the lead does not has an exit, is in
    /// doubt, or is named by an alert.
    fn check_nothing_is_forgotten(&self) -> Checked {
        let open = self.open();
        prop_assert_eq!(open.exiting + self.doubted() + open.left, self.owed());
        prop_assert!(open.exiting == 0 || !self.book.exiting.is_empty());
        prop_assert!(open.left == 0 || self.book.exiting.is_empty());
        Ok(())
    }

    /// Once everything is cleared up, the book is right again.
    fn check_settled(&self) -> Checked {
        prop_assert_eq!(&self.book.in_doubt, &vec![]);
        prop_assert_eq!(&self.book.exiting, &vec![]);
        let held = held_by_f(&self.book);
        prop_assert_eq!(held, self.account.copied);
        prop_assert_eq!(self.owed(), self.open().left);
        Ok(())
    }
}

proptest! {
    #![proptest_config(crate::config())]

    #[test]
    fn exits_in_doubt_never_sell_more_than_was_copied(
        events in events(), lot in crate::events::lot_size(),
        size in prop_oneof![Just(dec!(1)), Just(dec!(0.5)), Just(dec!(3))],
    ) {
        let mut doubt = Doubt::new(setup(&[follower("F", times(size))]), lot);
        for (at, (event, fate, is_slow)) in events.iter().enumerate() {
            doubt.event(at, event, *fate)?;
            if !is_slow {
                doubt.send_exits(at, *fate)?;
            }
            doubt.clear_up(at)?;
            if doubt.is_over {
                return Ok(());
            }
            doubt.check_nothing_is_forgotten()?;
        }
        doubt.clear_up(usize::MAX)?;
        if doubt.is_over {
            return Ok(());
        }
        doubt.send_exits(usize::MAX, Fate::Fills)?;
        doubt.check_nothing_is_forgotten()?;
        doubt.check_settled()?;
    }
}
