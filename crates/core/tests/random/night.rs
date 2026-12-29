//! A night in the middle of everything: orders that go on after it, are listed
//! again or grow after their end, and exits that nobody knows the end of.

use chrono::{Days, NaiveDate};
use tradinx_core::{
    day_pnl, done_by_hand, exit_by_hand, on_copy_ended, on_copy_filled, on_exit_dropped,
    on_exit_unknown, plan_exit, prune, take_lead_position, Copy, CopyKind, CopyState, Follower,
    FollowerState, OrderState, Setup, Size,
};

use crate::prune::{check_night, check_same_book, morning, without_old_orders};
use crate::*;

const ORDERS: usize = 8;
/// A broker shows an order at most so many days later.
const LONGEST_LISTED: u64 = 7;

#[derive(Clone, Debug)]
enum Happens {
    /// An order of the lead fills this many more lots, also after its end.
    Fills {
        order: usize,
        lots: i64,
        is_end: bool,
    },
    /// The next copy of a position ends. An exit can be lost.
    Settles {
        pick: usize,
        tenths: i64,
        is_lost: bool,
    },
    /// It becomes known what a lost exit has filled.
    Found {
        pick: usize,
        tenths: i64,
    },
    Resized(Size),
    Turned(FollowerState),
    /// The lead really holds this many units.
    TakesOver(i64),
    /// "Exit now", or "mark as done".
    Asks {
        is_done: bool,
    },
}

fn happens() -> impl Strategy<Value = Happens> {
    let tenths = || prop_oneof![3 => Just(10i64), 1 => 0..10i64];
    let size = (1..30i64).prop_map(|tenths| Size::Multiplier(Decimal::new(tenths, 1)));
    let state = prop_oneof![
        2 => Just(FollowerState::On),
        1 => Just(FollowerState::Stopped),
    ];
    let lead = (0..ORDERS, 0..5i64, any::<bool>());
    prop_oneof![
        8 => lead.prop_map(|(order, lots, is_end)| Happens::Fills { order, lots, is_end }),
        8 => (0..9usize, tenths(), prop::bool::weighted(0.3))
            .prop_map(|(pick, tenths, is_lost)| Happens::Settles { pick, tenths, is_lost }),
        2 => (0..9usize, tenths()).prop_map(|(pick, tenths)| Happens::Found { pick, tenths }),
        1 => size.prop_map(Happens::Resized),
        1 => state.prop_map(Happens::Turned),
        3 => (-6..9i64).prop_map(Happens::TakesOver),
        3 => prop::bool::weighted(0.2).prop_map(|is_done| Happens::Asks { is_done }),
    ]
}

/// What the lead's broker has.
#[derive(Clone, Default)]
struct Orders(BTreeMap<usize, LeadOrder>);

impl Orders {
    /// Even orders buy and odd ones sell.
    fn fill(&mut self, i: usize, lots: i64, is_end: bool, day: NaiveDate) -> LeadOrder {
        let side = [Buy, Sell][i % 2];
        let day = day.to_string().replace('-', "");
        let new = || order(&format!("{day}-O{i}"), side, 0);
        let before = self.0.remove(&i).unwrap_or_else(new);
        let after = LeadOrder {
            filled_units: before.filled_units + lots,
            state: match before.state.is_final() || is_end {
                true => OrderState::Cancelled,
                false => before.state,
            },
            ..before
        };
        self.0.insert(i, after.clone());
        after
    }
}

/// A book with its copies, like in the service.
#[derive(Clone)]
struct Night {
    setup: Setup,
    book: Book,
    queue: Vec<Copy>,
    lost: Vec<Copy>,
    asked: usize,
}

impl Night {
    fn take(&mut self, update: &LeadOrder) {
        let step = step(&self.book, &self.setup, update);
        self.book = step.book;
        let copies = step.copies.into_iter();
        let open = copies.filter(|copy| copy.state == CopyState::Pending);
        self.queue.extend(open);
    }

    fn settle(&mut self, pick: usize, tenths: i64, is_lost: bool, day: NaiveDate) {
        if self.queue.is_empty() {
            return;
        }
        let picked = self.queue[pick % self.queue.len()].clone();
        let is_same = |copy: &Copy| copy.follower == picked.follower && copy.key == picked.key;
        let first = self.queue.iter().position(is_same).unwrap();
        let copy = self.queue.remove(first);
        let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
        let (book, units) = match is_exit {
            true => plan_exit(&self.book, &copy),
            false => (self.book.clone(), copy.units),
        };
        let copy = Copy { units, ..copy };
        if is_exit && is_lost {
            self.book = on_exit_unknown(&book, &copy);
            self.lost.push(copy);
            return;
        }
        self.book = ended_with(&book, &copy, units * tenths / 10, day);
    }

    fn find(&mut self, pick: usize, tenths: i64, day: NaiveDate) {
        if self.lost.is_empty() {
            return;
        }
        let copy = self.lost.remove(pick % self.lost.len());
        self.book = ended_with(&self.book, &copy, copy.units * tenths / 10, day);
    }

    /// All copies of a follower that is stopped end first.
    fn turn(&mut self, state: &FollowerState) {
        self.change(|follower| Follower {
            state: state.clone(),
            ..follower.clone()
        });
        if *state != FollowerState::Stopped {
            return;
        }
        let copies = std::mem::take(&mut self.queue);
        self.book = copies
            .iter()
            .fold(self.book.clone(), |book, copy| match copy.kind {
                CopyKind::Exit { .. } => on_exit_dropped(&book, copy),
                CopyKind::Entry { .. } => on_copy_ended(&book, &copy.id),
            });
    }

    fn ask(&mut self, is_done: bool) {
        self.asked += 1;
        let (account, key, id) = (account("F"), key("I1"), format!("hand:{}", self.asked));
        if is_done {
            self.book = done_by_hand(&self.book, &account, &key);
        } else if let Some((book, copy)) = exit_by_hand(&self.book, &account, &key, &id, now()) {
            self.book = book;
            self.queue.push(copy);
        }
    }

    fn change(&mut self, change: impl Fn(&Follower) -> Follower) {
        self.setup.followers = self.setup.followers.iter().map(change).collect();
    }

    fn go_on(&mut self, happens: &Happens, orders: &Orders, day: NaiveDate) {
        match happens {
            Happens::Fills { order, .. } => self.take(&orders.0[order]),
            Happens::Settles {
                pick,
                tenths,
                is_lost,
            } => self.settle(*pick, *tenths, *is_lost, day),
            Happens::Found { pick, tenths } => self.find(*pick, *tenths, day),
            Happens::Resized(size) => self.change(|follower| Follower {
                size: size.clone(),
                ..follower.clone()
            }),
            Happens::Turned(state) => self.turn(state),
            Happens::TakesOver(net) => {
                // Not while something is open, and then nothing changes.
                let taken = take_lead_position(&self.book, &key("I1"), *net, &[], day);
                self.book = taken.unwrap_or_else(|_| self.book.clone());
            }
            Happens::Asks { is_done } => self.ask(*is_done),
        }
    }
}

fn ended_with(book: &Book, copy: &Copy, units: i64, day: NaiveDate) -> Book {
    let (price, one) = (Decimal::ONE_HUNDRED, Decimal::ONE);
    let book = on_copy_filled(book, copy, units, price, one, day);
    on_copy_ended(&book, &copy.id)
}

fn trade(orders: &mut Orders, happens: &Happens, day: NaiveDate) {
    if let Happens::Fills {
        order,
        lots,
        is_end,
    } = happens
    {
        orders.fill(*order, *lots, *is_end, day);
    }
}

fn check(whole: &Night, pruned: &Night, day: NaiveDate) -> Checked {
    prop_assert_eq!(&whole.queue, &pruned.queue);
    prop_assert_eq!(&whole.lost, &pruned.lost);
    let last = BTreeMap::from([(key("I1").instrument, Decimal::from(107))]);
    for follower in &whole.setup.followers {
        let pnl = |night: &Night| day_pnl(&night.book, &follower.account, &last, day);
        prop_assert_eq!(pnl(whole), pnl(pruned));
    }
    check_same_book(&whole.book, &pruned.book, day)
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_night_changes_nothing(
        before in prop::collection::vec(happens(), 1..25),
        after in prop::collection::vec(happens(), 1..25),
        days in 1..12u64, net in -8..9i64,
    ) {
        let mut orders = Orders::default();
        let mut whole = Night {
            setup: one_to_one(),
            book: lead_holds(net),
            queue: vec![],
            lost: vec![],
            asked: 0,
        };
        for event in &before {
            trade(&mut orders, event, today());
            whole.go_on(event, &orders, today());
        }

        let day = today() + Days::new(days);
        let book = morning(&whole.book, day);
        let mut pruned = Night { book: prune(&book, day), ..whole.clone() };
        whole.book = without_old_orders(&book, day);
        check(&whole, &pruned, day)?;
        check_night(&whole.book, &pruned.book)?;

        if days > LONGEST_LISTED {
            orders = Orders::default();
        }
        for order in orders.0.values() {
            whole.take(order);
            pruned.take(order);
            check(&whole, &pruned, day)?;
        }
        for event in &after {
            trade(&mut orders, event, day);
            whole.go_on(event, &orders, day);
            pruned.go_on(event, &orders, day);
            check(&whole, &pruned, day)?;
        }
    }
}
