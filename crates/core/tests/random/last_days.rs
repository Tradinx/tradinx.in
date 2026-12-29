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
    /// The same, but nobody hears of it at once.
    Misses(i64),
    /// The service hears of all that it has missed.
    Hears,
    /// The broker corrects an order of the last days: it has filled one unit more.
    Corrects(usize),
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
        8 => units.clone().prop_map(Happens::Trades),
        1 => units.prop_map(Happens::Misses),
        1 => Just(Happens::Hears),
        2 => (0..5usize).prop_map(Happens::Corrects),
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
    /// True while the book has only units from before the start. A last day that is
    /// over does not end those, because nobody knows when they were traded.
    is_from_before: bool,
    /// The last contract of which an order came after it was over, by its last day.
    /// Such units can stay until "Done".
    too_late: Option<NaiveDate>,
    /// The latest last day that was over once the book had heard it.
    ended: Option<NaiveDate>,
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
        // Once it was told a later one, the older units go with that.
        let ends = self.told.filter(|told| *told < day);
        self.ended = self.ended.max(ends);
        let Some(newest) = self.newest.filter(|last_day| *last_day < day) else {
            return;
        };
        let has_ended = ends >= Some(newest);
        self.is_exact = has_ended && self.too_late.is_none();
        if has_ended {
            self.newest = None;
        }
    }
}

struct Orders {
    count: usize,
    /// The newest last, with the last day of their contract.
    heard: Vec<(LeadOrder, NaiveDate)>,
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
    fn new(lengths: &[u64], before: i64) -> Contracts {
        let days = lengths.iter().scan(today(), |day, length| {
            *day = *day + Days::new(*length);
            Some(*day)
        });
        let last_days: Vec<NaiveDate> = days.collect();
        Contracts {
            truth: Truth {
                newest: (before != 0).then_some(last_days[0]),
                last_days,
                today: today(),
                real: before,
                told: None,
                is_exact: true,
                is_from_before: true,
                too_late: None,
                ended: None,
            },
            orders: Orders {
                count: 0,
                heard: vec![],
                unheard: vec![],
            },
            says: None,
            is_up: true,
            book: lead_holds(before),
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
        let is_from_before = self.truth.is_from_before;
        let heard = says.filter(|day| *day >= today || !is_from_before);
        self.truth.told = self.truth.told.max(heard);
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
        self.truth.newest = self.truth.newest.max(Some(last_day));
        self.truth.is_from_before = false;
        // It comes too late for the contract that it was for.
        let is_behind =
            self.is_up || self.truth.newest > Some(last_day) || self.truth.ended >= Some(last_day);
        if last_day < self.truth.today && is_behind {
            self.truth.too_late = self.truth.too_late.max(Some(last_day));
            self.truth.is_exact = false;
        }
        self.orders.heard.push((order.clone(), last_day));
    }

    fn trade(&mut self, units: i64, is_heard: bool) {
        self.orders.count += 1;
        let day = self.truth.today.to_string().replace('-', "");
        let side = if units > 0 { Buy } else { Sell };
        let id = format!("{day}-{}", self.orders.count);
        let order = ended(order(&id, side, units.abs()));
        self.truth.real += units;
        let last_day = self.truth.last_day();
        match is_heard {
            true => self.count(&order, last_day),
            false => self.orders.unheard.push((order, last_day)),
        }
    }

    fn hear(&mut self) {
        for (order, last_day) in std::mem::take(&mut self.orders.unheard) {
            self.count(&order, last_day);
        }
    }

    /// Every order that was missed is counted first.
    fn start(&mut self) {
        self.hear();
        self.is_up = true;
        self.look();
    }

    /// `back` orders before the newest one that the service has heard.
    fn correct(&mut self, back: usize) {
        let oldest = self.truth.today - Days::new(7);
        let day = |row: &LeadOrder| row.order_id.as_deref().and_then(day_of);
        let mut recent = self.orders.heard.iter().rev();
        let found = recent.nth(back);
        let found = found.filter(|(row, _)| day(row) >= Some(oldest));
        let Some((heard, last_day)) = found.cloned() else {
            return;
        };
        let id = heard.order_id.clone().unwrap();
        let more = ended(order(&id, heard.side, heard.filled_units + 1));
        if last_day == self.truth.last_day() {
            self.truth.real += heard.side.sign();
        }
        let is_other = |row: &LeadOrder| row.order_id != heard.order_id;
        self.orders.heard.retain(|(row, _)| is_other(row));
        self.count(&more, last_day);
    }

    /// The orders of that moment are seen with it.
    fn done(&mut self) {
        let missed = std::mem::take(&mut self.orders.unheard);
        let missed: Vec<_> = missed.into_iter().map(|(order, _)| order).collect();
        let taken = take_lead_position(
            &self.book,
            &key("I1"),
            self.truth.real,
            &missed,
            self.truth.today,
        );
        self.book = taken.expect("nothing is on its way");
        (self.truth.is_exact, self.truth.too_late) = (true, None);
        self.truth.newest = (self.truth.real != 0).then(|| self.truth.last_day());
        self.truth.is_from_before = false;
    }

    fn go_on(&mut self, happens: Happens) {
        match happens {
            Happens::Trades(units) => self.trade(units, self.is_up),
            Happens::Misses(units) => self.trade(units, false),
            Happens::Hears if self.is_up => self.hear(),
            Happens::Corrects(back) if self.is_up => self.correct(back),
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
            Happens::Done | Happens::HasExited | Happens::Hears | Happens::Corrects(_) => {}
        }
        if self.is_up {
            self.look();
        }
    }

    fn check(&self) -> Checked {
        if !self.is_up || !self.orders.unheard.is_empty() {
            return Ok(());
        }
        let (book, real) = (&self.book, self.truth.real);
        let differs = lead_differs(book, &[(key("I1"), real)]);
        if self.truth.is_exact {
            prop_assert_eq!(&differs, &vec![]);
        }
        // Nobody is told of those until the number is used again: nothing trades them.
        let is_harmless = self.truth.too_late.is_some() && self.truth.newest <= self.truth.too_late;
        let is_told = differs.is_empty() || !is_over(book, &key("I1").instrument);
        prop_assert!(is_told || is_harmless, "nobody hears of {:?}", differs);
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
        before in -3..4i64,
        events in prop::collection::vec(happens(), 1..40),
    ) {
        let mut contracts = Contracts::new(&lengths, before);
        for event in events {
            contracts.go_on(event);
            contracts.check()?;
        }
    }
}
