//! Exits that get lost and are cleared up later, or whose one lot fails and goes
//! with the next exit, against the same trades with every exit filled at once.
//! Both must end with the same units, shares and units sold. That holds as well
//! when an exit was settled as never placed and its order fills after all.
//!
//! `left_out.rs` has examples of what is left out here.

use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_exit_failed, on_exit_unknown, plan_exit, units_due, units_too_many,
    Book, CatchUp, Copy, CopyKind, CopyState, LeadOrder, Setup, Side,
};

use crate::common::*;
use crate::position::LOT;
use crate::world::Checked;

#[derive(Clone, Copy, Debug)]
enum Fate {
    Answered,
    /// Nobody answers. So many orders later it is known that this many of ten
    /// lots have filled. The others are sold then.
    Lost {
        orders: usize,
        tenths: i64,
        after_all: Option<AfterAll>,
    },
    /// Only for an exit of nothing but a lot that is due. The shares of others
    /// ask for the units again, and rounding both to lots at once is not the
    /// same as one after the other.
    Fails,
}

/// The others were settled as never placed, and their order fills after all, so
/// many orders later. By then the next exit has not sold them.
#[derive(Clone, Copy, Debug)]
struct AfterAll {
    orders: usize,
    next: Next,
}

/// What the next exit is doing when that order fills.
#[derive(Clone, Copy, Debug)]
enum Next {
    /// It never reaches the broker, and that is known so many orders later.
    Lost { orders: usize },
    /// The order fills right after it.
    Failed,
    /// It sells what is still due then.
    OnItsWay,
}

#[derive(Clone, Copy, Debug)]
struct Trade {
    is_buy: bool,
    lots: i64,
    fate: Fate,
}

fn after_all() -> impl Strategy<Value = AfterAll> {
    let next = prop_oneof![
        3 => (0..5usize).prop_map(|orders| Next::Lost { orders }),
        1 => Just(Next::Failed),
        1 => Just(Next::OnItsWay),
    ];
    (0..4usize, next).prop_map(|(orders, next)| AfterAll { orders, next })
}

fn trades() -> impl Strategy<Value = Vec<Trade>> {
    let fate = prop_oneof![
        2 => Just(Fate::Answered),
        4 => (0..5usize, 0..=10i64, prop::option::of(after_all())).prop_map(
            |(orders, tenths, after_all)| Fate::Lost { orders, tenths, after_all }
        ),
        2 => Just(Fate::Fails),
    ];
    // More sells than buys, so that a position is closed in many steps.
    let trade = (prop::bool::weighted(0.4), 1..8i64, fate);
    let trade = trade.prop_map(|(is_buy, lots, fate)| Trade {
        is_buy,
        lots: if is_buy { lots } else { 1 + lots / 3 },
        fate,
    });
    prop::collection::vec(trade, 1..25)
}

/// An exit without an answer.
struct Lost {
    /// When it is known what became of it.
    at: usize,
    exit: Copy,
    filled: i64,
    after_all: Option<AfterAll>,
}

struct Run {
    setup: Setup,
    book: Book,
    lost: Vec<Lost>,
    /// Exits that were settled, and when their orders fill after all.
    settled: Vec<(usize, Copy)>,
    /// What all exits together have sold and bought.
    exited: i64,
    names: usize,
}

impl Run {
    fn new(size: Decimal) -> Run {
        Run {
            setup: setup(&[follower("F", times(size))]),
            book: lead_holds(0),
            lost: Vec::new(),
            settled: Vec::new(),
            exited: 0,
            names: 0,
        }
    }

    fn trade(&mut self, at: usize, trade: Trade) {
        let side = if trade.is_buy { Side::Buy } else { Side::Sell };
        let units = side.sign() * trade.lots * LOT;
        self.find(at);
        // An entry is not sent while units of the other side are held, so an
        // exit that is lost would keep it from being copied.
        let after = net(&self.book, &key("I1")) + units;
        let is_turning = held_by_f(&self.book) * side.sign() < 0 && after * side.sign() > 0;
        let fate = if is_turning {
            self.find(usize::MAX);
            Fate::Answered
        } else {
            trade.fate
        };
        let order = LeadOrder {
            lot_size: LOT,
            ..ended(order(&format!("O{at}"), side, units.abs()))
        };
        let step = step(&self.book, &self.setup, &order);
        self.book = step.book;
        for copy in step.copies {
            match copy.kind {
                _ if copy.state != CopyState::Pending => {}
                CopyKind::Entry { .. } => self.book = settle(&self.book, &copy),
                CopyKind::Exit { .. } => self.exit(at, copy, fate),
            }
        }
    }

    /// It has its units from now on.
    fn plan(&mut self, exit: Copy) -> Copy {
        let (book, units) = plan_exit(&self.book, &exit);
        self.book = book;
        Copy { units, ..exit }
    }

    fn exit(&mut self, at: usize, exit: Copy, fate: Fate) {
        let exit = self.plan(exit);
        let units = exit.units;
        // What is lost counts as sold when a lot is due.
        let due: i64 = self.book.held.iter().map(|row| row.lot_due).sum();
        let lost = self.book.in_doubt.iter();
        let lost: i64 = lost.map(|row| row.units - row.not_due).sum();
        let is_lot = due == lost + units;
        match fate {
            Fate::Lost {
                orders,
                tenths,
                after_all,
            } if units > 0 => {
                let filled = units / LOT * tenths / 10 * LOT;
                self.lose(at + orders, exit, filled, after_all);
            }
            Fate::Fails if units > 0 && is_lot => {
                self.book = on_exit_failed(&self.book, &exit);
            }
            _ => self.end(at, &exit, units),
        }
    }

    fn lose(&mut self, at: usize, exit: Copy, filled: i64, after_all: Option<AfterAll>) {
        self.book = on_exit_unknown(&self.book, &exit);
        self.lost.push(Lost {
            at,
            exit,
            filled,
            after_all,
        });
    }

    fn fill(&mut self, exit: &Copy, units: i64) {
        self.exited += exit.side.sign() * units;
        self.book = fill(&self.book, exit, exit.filled_units + units);
    }

    fn end(&mut self, at: usize, exit: &Copy, filled: i64) {
        self.fill(exit, filled);
        self.book = on_copy_ended(&self.book, &exit.id);
        if let Some(next) = self.next() {
            self.exit(at, next, Fate::Answered);
        }
    }

    /// All that is lost until now is found, the oldest first, and then the
    /// orders that show up after all.
    fn find(&mut self, at: usize) {
        while let Some(place) = self.lost.iter().position(|lost| lost.at <= at) {
            let lost = self.lost.remove(place);
            // It has not sold again what an older order has closed.
            let too_many = units_too_many(&self.book, &lost.exit, lost.filled);
            let filled = lost.filled - too_many;
            match lost.after_all {
                Some(after_all) if filled < lost.exit.units => {
                    self.settle(at.min(lost.at), &lost.exit, filled, after_all);
                }
                _ => self.end(at.min(lost.at), &lost.exit, filled),
            }
            self.show_up(at);
        }
        self.show_up(at);
    }

    /// The rest of the exit seems never to have been placed.
    fn settle(&mut self, at: usize, exit: &Copy, filled: i64, after_all: AfterAll) {
        self.fill(exit, filled);
        self.book = on_copy_ended(&self.book, &exit.id);
        let settled = Copy {
            filled_units: exit.filled_units + filled,
            average_price: Some(dec!(100)),
            ..exit.clone()
        };
        let Some(next) = self.next() else {
            return;
        };
        let next = self.plan(next);
        match after_all.next {
            Next::Lost { orders } => {
                self.lose(at + orders, next, 0, None);
                self.settled.push((at + after_all.orders, settled));
            }
            Next::Failed => {
                self.book = on_exit_failed(&self.book, &next);
                self.fill_after_all(&settled);
                self.catch_up();
            }
            Next::OnItsWay => {
                self.fill_after_all(&settled);
                let units = units_due(&self.book, &next).min(next.units);
                self.end(at, &next, units);
            }
        }
    }

    fn show_up(&mut self, at: usize) {
        while let Some(place) = self.settled.iter().position(|(due, _)| *due <= at) {
            let (_, exit) = self.settled.remove(place);
            self.fill_after_all(&exit);
        }
    }

    /// One whose units were sold again would close too many, so it has really
    /// never been placed.
    fn fill_after_all(&mut self, exit: &Copy) {
        if units_too_many(&self.book, exit, exit.units) == 0 {
            self.fill(exit, exit.units - exit.filled_units);
        }
    }

    fn next(&mut self) -> Option<Copy> {
        self.names += 1;
        let (f, key, id) = (account("F"), key("I1"), format!("next:{}", self.names));
        match catch_up(&self.book, &self.setup, &f, &key, &id, now()) {
            CatchUp::Exit(due) => {
                self.book = due.0;
                Some(due.1)
            }
            _ => None,
        }
    }

    fn catch_up(&mut self) {
        if let Some(next) = self.next() {
            self.exit(0, next, Fate::Answered);
        }
    }

    /// Everything is found, and what is due goes.
    fn finish(&mut self) {
        self.find(usize::MAX);
        self.catch_up();
    }

    fn shares(&self) -> Vec<(String, Decimal)> {
        let rows = self.book.held.iter();
        let shares = rows.flat_map(|row| row.shares.clone());
        shares.map(|(id, units)| (id, units.round_dp(9))).collect()
    }
}

fn check_same(lost: &Run, answered: &Run) -> Checked {
    let held = |run: &Run| (held_by_f(&run.book), run.exited);
    prop_assert_eq!(held(lost), held(answered), "units held, and exited");
    prop_assert_eq!(lost.shares(), answered.shares());
    let due = lost.book.held.iter().map(|row| row.lot_due).sum::<i64>();
    prop_assert_eq!(due, 0);
    prop_assert_eq!(&lost.book.in_doubt, &vec![]);
    Ok(())
}

proptest! {
    #![proptest_config(crate::config())]

    #[test]
    fn lost_exits_end_like_answered_ones(
        trades in trades(),
        size in prop_oneof![
            Just(dec!(0.34)), Just(dec!(0.5)), Just(dec!(0.7)), Just(dec!(1)), Just(dec!(1.6)),
        ],
    ) {
        let (mut lost, mut answered) = (Run::new(size), Run::new(size));
        for (at, trade) in trades.into_iter().enumerate() {
            lost.trade(at, trade);
            answered.trade(at, Trade { fate: Fate::Answered, ..trade });
        }
        lost.finish();
        answered.finish();
        check_same(&lost, &answered)?;
    }
}
