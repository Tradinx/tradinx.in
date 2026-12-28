//! The results of every day are the same whether units are put aside or not: one
//! account with the same fills and prices, and a book that puts units aside
//! next to one that never does.

use chrono::{Days, NaiveDate};
use tradinx_core::{
    day_pnl, kept_today, on_average_changed, on_copy_ended, on_copy_filled, start_day, with_closes,
    with_multiplier, Copy, CopyKind,
};

use crate::common::hand::{i1, pressed, taken};
use crate::*;

type Prices = BTreeMap<tradinx_core::InstrumentId, Decimal>;

#[derive(Clone, Debug)]
enum Happens {
    /// The lead turns out to hold this many tenths of what it had.
    PutAside(i64),
    /// An exit fills: one of the user when it can, or else one of the rules.
    Sells {
        units: i64,
        price: i64,
        is_by_hand: bool,
    },
    Buys {
        units: i64,
        price: i64,
    },
    /// The broker corrects the average of the last entry.
    Corrected(i64),
    /// The broker gives the factor.
    Factor,
    /// A new day, from the close or the last price.
    Night {
        price: i64,
        is_close: bool,
    },
    /// The close comes only now.
    Close(i64),
}

fn happens() -> impl Strategy<Value = Happens> {
    let price = || 80..120i64;
    let sells = (1..9i64, price(), any::<bool>());
    prop_oneof![
        4 => (0..10i64).prop_map(Happens::PutAside),
        4 => sells.prop_map(|(units, price, is_by_hand)| Happens::Sells { units, price, is_by_hand }),
        2 => (1..9i64, price()).prop_map(|(units, price)| Happens::Buys { units, price }),
        1 => (-5..6i64).prop_map(Happens::Corrected),
        1 => Just(Happens::Factor),
        2 => (price(), any::<bool>()).prop_map(|(price, is_close)| Happens::Night { price, is_close }),
        1 => price().prop_map(Happens::Close),
    ]
}

fn at(price: i64) -> Prices {
    BTreeMap::from([(i1().instrument, Decimal::from(price))])
}

/// The same account in two books. Only the first puts units aside.
struct Pair {
    books: [Book; 2],
    /// The last entry, and the day it filled on.
    entry: (Copy, NaiveDate),
    lead: i64,
    day: NaiveDate,
    names: usize,
    /// Until something is sold both have the same units open.
    has_sold: bool,
}

impl Pair {
    fn new(price: i64) -> Pair {
        let step = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 20));
        let entry = step.copies[0].clone();
        let pair = Pair {
            books: [step.book.clone(), step.book.clone()],
            entry: (entry.clone(), today()),
            lead: 20,
            day: today(),
            names: 0,
            has_sold: false,
        };
        let pair = pair.fills([&entry, &entry], 20, price);
        Pair {
            books: pair
                .books
                .clone()
                .map(|book| on_copy_ended(&book, &entry.id)),
            entry: (filled(&entry, 20, price), today()),
            ..pair
        }
    }

    fn fills(self, copies: [&Copy; 2], units: i64, price: i64) -> Pair {
        let filled = |i: usize| {
            let (price, one) = (Decimal::from(price), Decimal::ONE);
            on_copy_filled(&self.books[i], copies[i], units, price, one, self.day)
        };
        Pair {
            books: [filled(0), filled(1)],
            ..self
        }
    }

    fn each(self, change: impl Fn(&Book) -> Book) -> Pair {
        Pair {
            books: [change(&self.books[0]), change(&self.books[1])],
            ..self
        }
    }

    fn units(&self) -> i64 {
        held_by_f(&self.books[1])
    }

    fn after(self, happens: &Happens) -> Pair {
        let names = self.names + 1;
        let id = format!("C{names}");
        let me = Pair { names, ..self };
        let day = me.day;
        match *happens {
            Happens::PutAside(tenths) => {
                let lead = me.lead * tenths / 10;
                let [first, second] = me.books;
                let books = [taken(&first, lead), second];
                Pair { books, lead, ..me }
            }
            Happens::Sells {
                units,
                price,
                is_by_hand,
            } => me.sells(&id, units, price, is_by_hand),
            Happens::Buys { units, price } => me.buys(&id, units, price),
            Happens::Corrected(more) => me.corrected(more),
            Happens::Factor => me.each(|book| {
                with_multiplier(book, &account("F"), &i1().instrument, Decimal::from(50))
            }),
            Happens::Night { price, is_close } => {
                let (known, none) = (at(price), BTreeMap::new());
                let day = day + Days::new(1);
                let (closes, last) = if is_close {
                    (&known, &none)
                } else {
                    (&none, &known)
                };
                Pair { day, ..me }.each(|book| start_day(book, closes, last, day))
            }
            Happens::Close(price) => {
                let opened = [i1().instrument].into();
                me.each(|book| with_closes(book, &at(price), &opened))
            }
        }
    }

    fn sells(self, id: &str, units: i64, price: i64, is_by_hand: bool) -> Pair {
        let units = units.min(self.units());
        if units == 0 {
            return self;
        }
        let [first, second] = self.books.clone();
        let exit = exit(id, units);
        let (first, own) = match is_by_hand && by_hand(&first) > 0 {
            true => pressed(&first, id),
            false => (first, exit.clone()),
        };
        let pair = Pair {
            books: [first, second],
            has_sold: true,
            ..self
        };
        let pair = pair.fills([&own, &exit], units, price);
        pair.each(|book| on_copy_ended(book, id))
    }

    fn buys(self, id: &str, units: i64, price: i64) -> Pair {
        let entry = Copy {
            kind: CopyKind::Entry { limit: None },
            side: Buy,
            lead_order_id: id.to_string(),
            ..exit(id, units)
        };
        let pair = self.fills([&entry, &entry], units, price);
        Pair {
            entry: (filled(&entry, units, price), pair.day),
            ..pair
        }
    }

    fn corrected(self, more: i64) -> Pair {
        let (entry, filled_on) = self.entry.clone();
        let average = entry.average_price.unwrap() + Decimal::from(more);
        let pair = self.each(|book| on_average_changed(book, &entry, average, filled_on));
        let entry = Copy {
            average_price: Some(average),
            ..entry
        };
        Pair {
            entry: (entry, filled_on),
            ..pair
        }
    }

    fn check(&self) -> Checked {
        let units = |book: &Book| held_by_f(book) + by_hand(book);
        prop_assert_eq!(units(&self.books[0]), units(&self.books[1]));
        for last in [70, 101, 130] {
            let pnl = |book: &Book| day_pnl(book, &account("F"), &at(last), self.day);
            let [one, other] = self.books.each_ref().map(pnl);
            prop_assert!(is_about(one, other), "{} and {} at {}", one, other, last);
            let kept = |book: &Book| {
                let kept = kept_today(&BTreeMap::new(), book, &at(last), self.day);
                kept[&account("F")]
            };
            if !self.has_sold {
                let [one, other] = self.books.each_ref().map(kept);
                prop_assert!(is_about(one, other), "kept {} and {}", one, other);
            }
        }
        Ok(())
    }
}

fn by_hand(book: &Book) -> i64 {
    tradinx_core::units_by_hand(book, &account("F"), &i1())
}

fn filled(entry: &Copy, units: i64, price: i64) -> Copy {
    Copy {
        filled_units: units,
        average_price: Some(Decimal::from(price)),
        ..entry.clone()
    }
}

/// An exit of the rules, of which only the fill matters here.
fn exit(id: &str, units: i64) -> Copy {
    let held = run(&lead_holds(0), &one_to_one(), &[ended(order("X", Buy, 1))]);
    let step = step(&held, &one_to_one(), &order("Y", Sell, 1));
    Copy {
        id: id.to_string(),
        units,
        ..step.copies[0].clone()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_day_gives_the_same_with_units_in_either_list(
        price in 80..120i64, events in prop::collection::vec(happens(), 1..14),
    ) {
        let mut pair = Pair::new(price);
        for event in &events {
            pair = pair.after(event);
            pair.check()?;
        }
    }
}
