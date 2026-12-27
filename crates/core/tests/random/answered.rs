//! Exits that get lost and are cleared up later, or whose one lot fails and goes
//! with the next exit, against the same trades with every exit filled at once.
//! Both must end with the same units, shares and units sold.
//!
//! `left_out.rs` has examples of what is left out here.

use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_exit_failed, on_exit_unknown, plan_exit, Book, CatchUp, Copy,
    CopyKind, CopyState, LeadOrder, Setup, Side,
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
    },
    /// Only for an exit of nothing but a lot that is due. The shares of others
    /// ask for the units again, and rounding both to lots at once is not the
    /// same as one after the other.
    Fails,
}

#[derive(Clone, Copy, Debug)]
struct Trade {
    is_buy: bool,
    lots: i64,
    fate: Fate,
}

fn trades() -> impl Strategy<Value = Vec<Trade>> {
    let fate = prop_oneof![
        2 => Just(Fate::Answered),
        4 => (0..5usize, 0..=10i64).prop_map(|(orders, tenths)| Fate::Lost { orders, tenths }),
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

struct Run {
    setup: Setup,
    book: Book,
    lost: Vec<(usize, Copy, i64)>,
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

    fn exit(&mut self, at: usize, exit: Copy, fate: Fate) {
        let (book, units) = plan_exit(&self.book, &exit);
        self.book = book;
        let exit = Copy { units, ..exit };
        // What is lost counts as sold when a lot is due.
        let due: i64 = self.book.held.iter().map(|row| row.lot_due).sum();
        let lost: i64 = self.lost.iter().map(|(_, exit, _)| exit.units).sum();
        let is_lot = due == lost + units;
        match fate {
            Fate::Lost { orders, tenths } if units > 0 => {
                self.book = on_exit_unknown(&self.book, &exit);
                let filled = units / LOT * tenths / 10 * LOT;
                self.lost.push((at + orders, exit, filled));
            }
            Fate::Fails if units > 0 && is_lot => {
                self.book = on_exit_failed(&self.book, &exit);
            }
            _ => self.end(&exit, units),
        }
    }

    fn end(&mut self, exit: &Copy, filled: i64) {
        self.exited += exit.side.sign() * filled;
        let book = fill(&self.book, exit, filled);
        self.book = on_copy_ended(&book, &exit.id);
        self.catch_up();
    }

    fn find(&mut self, at: usize) {
        while let Some(place) = self.lost.iter().position(|(due, ..)| *due <= at) {
            let (_, exit, filled) = self.lost.remove(place);
            self.end(&exit, filled);
        }
    }

    fn catch_up(&mut self) {
        self.names += 1;
        let (f, key, id) = (account("F"), key("I1"), format!("next:{}", self.names));
        if let CatchUp::Exit(due) = catch_up(&self.book, &self.setup, &f, &key, &id, now()) {
            self.book = due.0;
            self.exit(0, due.1, Fate::Answered);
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
