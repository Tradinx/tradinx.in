//! Contracts that end while the lead trades, and whose number is used again. Their
//! last days are known, are unknown for a while, or are still those of an older
//! contract.

use chrono::{Days, NaiveDate};
use tradinx_core::{
    before_late, day_of, done_by_hand, is_over, lead_differs, on_copy_ended, on_copy_filled,
    plan_exit, prune, take_lead_position, with_expired, with_expiry, Copy, CopyKind, CopyState,
};

use crate::prune::morning;
use crate::*;

#[derive(Clone, Copy, Debug)]
enum Happens {
    /// The lead buys or sells so many.
    Trades(i64),
    /// So many days go by.
    Waits(u64),
    /// From now on Cirrus says the last day of the contract of now, of the one
    /// before, or none.
    Says(Option<usize>),
    Stops,
    Starts,
    /// The user has seen what the lead really holds.
    Done,
    /// The user has exited what goes only by hand.
    HasExited,
}

fn happens() -> impl Strategy<Value = Happens> {
    let units = prop_oneof![1..5i64, -4..0i64];
    let says = prop_oneof![Just(None), Just(Some(0)), Just(Some(1))];
    prop_oneof![
        8 => units.prop_map(Happens::Trades),
        5 => (1..5u64).prop_map(Happens::Waits),
        4 => says.prop_map(Happens::Says),
        2 => Just(Happens::Stops),
        3 => Just(Happens::Starts),
        2 => Just(Happens::Done),
        1 => Just(Happens::HasExited),
    ]
}

/// What is really so, and what the book must have made of it.
struct Truth {
    /// The last days of the contracts that have the number one after the other.
    last_days: Vec<NaiveDate>,
    today: NaiveDate,
    /// What the lead holds at its broker, who takes out what is over.
    real: i64,
    /// The last day of the newest units that the book has, once there are some.
    newest: Option<NaiveDate>,
    /// The latest last day that the book was told.
    told: Option<NaiveDate>,
    /// False while the book has units of a contract that is over, and could not
    /// know it before units of the next one came.
    is_exact: bool,
}

impl Truth {
    fn contract(&self) -> usize {
        let is_open = |last_day: &NaiveDate| *last_day >= self.today;
        self.last_days.iter().position(is_open).unwrap()
    }

    fn last_day(&self) -> NaiveDate {
        self.last_days[self.contract()]
    }

    fn passes(&mut self, days: u64) {
        let before = self.contract();
        self.today = self.today + Days::new(days);
        if self.contract() != before {
            self.real = 0;
        }
    }

    /// `day` has come for the book.
    fn comes(&mut self, day: NaiveDate) {
        let Some(newest) = self.newest.filter(|last_day| *last_day < day) else {
            return;
        };
        // Once it was told a later one, the older units go with that.
        let ends = self.told.filter(|told| *told < day);
        self.is_exact = ends >= Some(newest);
        if self.is_exact {
            self.newest = None;
        }
    }
}

struct Orders {
    count: usize,
    /// Those that the service has not heard, with the last day of their contract.
    unheard: Vec<(LeadOrder, NaiveDate)>,
}

struct Contracts {
    truth: Truth,
    orders: Orders,
    says: Option<NaiveDate>,
    is_up: bool,
    book: Book,
}

fn filled(book: &Book, copy: &Copy, day: NaiveDate) -> Book {
    if copy.state != CopyState::Pending {
        return book.clone();
    }
    let (book, units) = match copy.kind {
        CopyKind::Exit { .. } => plan_exit(book, copy),
        CopyKind::Entry { .. } => (book.clone(), copy.units),
    };
    let (price, one) = (Decimal::ONE_HUNDRED, Decimal::ONE);
    let book = on_copy_filled(&book, copy, units, price, one, day);
    on_copy_ended(&book, &copy.id)
}

/// Units that the lead has bought or sold with a known order.
fn with_an_order(book: &Book) -> i64 {
    let layers = book.lead_layers.iter();
    let layers = layers.filter(|layer| day_of(&layer.order_id).is_some());
    layers.map(|layer| layer.units).sum()
}

impl Contracts {
    fn new(lengths: &[u64]) -> Contracts {
        let days = lengths.iter().scan(today(), |day, length| {
            *day = *day + Days::new(*length);
            Some(*day)
        });
        Contracts {
            truth: Truth {
                last_days: days.collect(),
                today: today(),
                real: 0,
                newest: None,
                told: None,
                is_exact: true,
            },
            orders: Orders {
                count: 0,
                unheard: vec![],
            },
            says: None,
            is_up: true,
            book: lead_holds(0),
        }
    }

    /// What the service does once a second and before each order of today.
    fn look(&mut self) {
        let today = self.truth.today;
        let saved = serde_json::to_string(&self.book).unwrap();
        let book: Book = serde_json::from_str(&saved).unwrap();
        self.truth.comes(today);
        let rest = with_expired(&prune(&morning(&book, today), today), today);
        let instrument = key("I1").instrument;
        // It asks only for contracts that somebody holds.
        let has_some = !rest.lead_net.is_empty() || !rest.held.is_empty();
        let says = self.says.filter(|_| has_some || !rest.by_hand.is_empty());
        let known = says.map(|day| with_expiry(&rest, &instrument, day, today));
        self.book = with_expired(&known.unwrap_or(rest), today);
        self.truth.told = self.truth.told.max(says);
        self.truth.comes(today);
    }

    fn count(&mut self, order: &LeadOrder, last_day: NaiveDate) {
        let day = order.order_id.as_deref().and_then(day_of);
        match before_late(&self.book, order, self.truth.today) {
            Some(book) => self.book = book,
            None => self.look(),
        }
        self.truth.comes(day.unwrap());
        let step = step(&self.book, &one_to_one(), order);
        let copies = step.copies.iter();
        self.book = copies.fold(step.book.clone(), |book, copy| {
            filled(&book, copy, self.truth.today)
        });
        self.truth.newest = Some(last_day);
    }

    fn trade(&mut self, units: i64) {
        self.orders.count += 1;
        let day = self.truth.today.to_string().replace('-', "");
        let side = if units > 0 { Buy } else { Sell };
        let id = format!("{day}-{}", self.orders.count);
        let order = ended(order(&id, side, units.abs()));
        self.truth.real += units;
        let last_day = self.truth.last_day();
        match self.is_up {
            true => self.count(&order, last_day),
            false => self.orders.unheard.push((order, last_day)),
        }
    }

    /// Every order that was missed is counted first.
    fn start(&mut self) {
        self.is_up = true;
        for (order, last_day) in std::mem::take(&mut self.orders.unheard) {
            self.count(&order, last_day);
        }
        self.look();
    }

    fn done(&mut self) {
        let taken = take_lead_position(
            &self.book,
            &key("I1"),
            self.truth.real,
            &[],
            self.truth.today,
        );
        self.book = taken.expect("nothing is on its way");
        self.truth.is_exact = true;
        self.truth.newest = (self.truth.real != 0).then(|| self.truth.last_day());
    }

    fn go_on(&mut self, happens: Happens) {
        match happens {
            Happens::Trades(units) => self.trade(units),
            Happens::Waits(days) if self.is_up => {
                for _ in 0..days {
                    self.truth.passes(1);
                    self.look();
                }
            }
            Happens::Waits(days) => (0..days).for_each(|_| self.truth.passes(1)),
            Happens::Says(back) => {
                let contract = back.and_then(|back| self.truth.contract().checked_sub(back));
                self.says = contract.map(|contract| self.truth.last_days[contract]);
            }
            Happens::Stops => self.is_up = false,
            Happens::Starts => self.start(),
            Happens::Done if self.is_up => self.done(),
            Happens::HasExited if self.is_up => {
                self.book = done_by_hand(&self.book, &account("F"), &key("I1"));
            }
            Happens::Done | Happens::HasExited => {}
        }
        if self.is_up {
            self.look();
        }
    }

    fn check(&self) -> Checked {
        if !self.is_up {
            return Ok(());
        }
        let (book, real) = (&self.book, self.truth.real);
        let differs = lead_differs(book, &[(key("I1"), real)]);
        if self.truth.is_exact {
            prop_assert_eq!(&differs, &vec![]);
        }
        let is_told = differs.is_empty() || !is_over(book, &key("I1").instrument);
        prop_assert!(is_told, "nobody hears of {:?}", differs);
        // An entry against units that go only by hand is skipped.
        let copied = with_an_order(book);
        prop_assert!(held_by_f(book).abs() <= copied, "more than {copied}");
        Ok(())
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_number_that_is_used_again_takes_nothing_away_in_silence(
        lengths in prop::collection::vec(1..5u64, 200..201),
        events in prop::collection::vec(happens(), 1..40),
    ) {
        let mut contracts = Contracts::new(&lengths);
        for event in events {
            contracts.go_on(event);
            contracts.check()?;
        }
    }
}
