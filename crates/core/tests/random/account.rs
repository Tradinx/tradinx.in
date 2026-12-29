//! The book against what an account really has, whatever the user, the lead and
//! lost exits do to it.
//!
//! The model of `open` says for every unit whose it is. So it cannot let the user
//! sell some of those that the rules hold: which of them went, nobody can say.
//! This one asks for less, and so for more kinds of events: no exit has less than
//! no units, the book never has less than the account, and in the end nobody
//! holds anything.

use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, done_by_hand, exit_by_hand, holds_other_side, on_copy_ended, on_exit_dropped,
    on_exit_failed, on_exit_unknown, on_units_gone, plan_exit, take_lead_position, units_by_hand,
    units_due, Book, CatchUp, Copy, CopyKind, CopyState, FollowerState, Setup, Side,
};

use crate::common::*;
use crate::world::Checked;

const ROUNDS: usize = 4;

#[derive(Clone, Copy, Debug)]
enum Fate {
    Fills,
    Fails,
    /// Nobody answers, and so many units have filled.
    Lost(i64),
}

#[derive(Clone, Copy, Debug)]
enum Event {
    /// Below 0 it sells.
    Lead(i64),
    /// The next thing of the first copy in line.
    Work(Fate),
    /// It becomes known what the oldest lost exit has filled.
    Settle,
    /// An exit that had ended fills so many units after all.
    FillEnded(i64),
    /// The user sells so many in the app of the broker, and it is seen.
    UserSells(i64),
    /// The lead really holds so many.
    Take(i64),
    Press,
    Done,
    Login,
    /// The follower stops, or goes on.
    Switch,
}

fn events() -> impl Strategy<Value = Vec<Event>> {
    let fate = prop_oneof![
        4 => Just(Fate::Fills),
        1 => Just(Fate::Fails),
        3 => (0..6i64).prop_map(Fate::Lost),
    ];
    let event = prop_oneof![
        6 => (1..5i64).prop_map(Event::Lead),
        6 => (-5..0i64).prop_map(Event::Lead),
        14 => fate.prop_map(Event::Work),
        2 => Just(Event::Settle),
        1 => (1..5i64).prop_map(Event::FillEnded),
        3 => (1..5i64).prop_map(Event::UserSells),
        3 => (-4..5i64).prop_map(Event::Take),
        2 => Just(Event::Press),
        3 => Just(Event::Done),
        1 => Just(Event::Login),
        1 => Just(Event::Switch),
    ];
    let start = prop_oneof![1 => Just(Vec::new()), 4 => lost_exit()];
    let events = prop::collection::vec(event, 1..25);
    (start, events).prop_map(|(start, events)| [start, events].concat())
}

/// Everything here is about exits of which nobody knows what became. So most
/// histories begin with one, on either side.
fn lost_exit() -> impl Strategy<Value = Vec<Event>> {
    let units = (2..5i64, 1..5i64, any::<bool>(), 0..9i64);
    units.prop_map(|(opens, closes, is_long, filled)| {
        let sign = if is_long { 1 } else { -1 };
        vec![
            Event::Lead(sign * opens),
            Event::Work(Fate::Fills),
            Event::Lead(-sign * closes.min(opens)),
            Event::Work(Fate::Fills),
            Event::Work(Fate::Lost(filled)),
        ]
    })
}

struct World {
    setup: Setup,
    book: Book,
    /// What is really there, with its sign.
    account: i64,
    line: Vec<Copy>,
    /// With the units that have filled.
    lost: Vec<(Copy, i64)>,
    ended: Vec<Copy>,
    names: usize,
}

impl World {
    fn new(size: Decimal) -> World {
        World {
            setup: setup(&[follower("F", times(size))]),
            book: lead_holds(0),
            account: 0,
            line: Vec::new(),
            lost: Vec::new(),
            ended: Vec::new(),
            names: 0,
        }
    }

    fn copied(&self) -> i64 {
        held_by_f(&self.book) + units_by_hand(&self.book, &account("F"), &key("I1"))
    }

    fn event(&mut self, event: Event) -> Checked {
        match event {
            Event::Lead(units) => self.lead(units),
            Event::Work(fate) if !self.line.is_empty() => return self.work(fate),
            Event::Settle if !self.lost.is_empty() => self.settle(),
            Event::FillEnded(units) if !self.ended.is_empty() => {
                let exit = self.ended.remove(0);
                let filled = self.closed_by(&exit, units.min(exit.units));
                self.book = fill(&self.book, &exit, filled);
            }
            Event::UserSells(units) => self.user_sells(units),
            Event::Take(net) => self.take(net),
            Event::Press => self.press(),
            Event::Done => self.done(),
            Event::Login => self.login(),
            Event::Switch => {
                let state = &mut self.setup.followers[0].state;
                *state = match state {
                    FollowerState::Stopped => FollowerState::On,
                    _ => FollowerState::Stopped,
                };
            }
            Event::Work(_) | Event::Settle | Event::FillEnded(_) => {}
        }
        Ok(())
    }

    fn name(&mut self, kind: &str) -> String {
        self.names += 1;
        format!("{kind}:{}", self.names)
    }

    fn lead(&mut self, units: i64) {
        let side = if units > 0 { Side::Buy } else { Side::Sell };
        let id = self.name("O");
        let step = step(
            &self.book,
            &self.setup,
            &ended(order(&id, side, units.abs())),
        );
        self.book = step.book;
        let copies = step.copies.into_iter();
        self.line
            .extend(copies.filter(|copy| copy.state == CopyState::Pending));
    }

    fn work(&mut self, fate: Fate) -> Checked {
        let copy = self.line.remove(0);
        match copy.kind {
            CopyKind::Entry { .. } => {
                let is_wanted = self.setup.is_copying(&copy.follower)
                    && !holds_other_side(&self.book, &copy.follower, &copy.key, copy.side);
                if is_wanted {
                    self.book = fill(&self.book, &copy, copy.units);
                    self.account += copy.side.sign() * copy.units;
                }
                self.book = on_copy_ended(&self.book, &copy.id);
                Ok(())
            }
            CopyKind::Exit { .. } if copy.units == 0 => self.work_out(copy),
            CopyKind::Exit { .. } => {
                self.send(copy, fate);
                Ok(())
            }
        }
    }

    fn work_out(&mut self, exit: Copy) -> Checked {
        let is_by_hand = exit.id.starts_with("hand:");
        if !is_by_hand && !self.setup.is_copying(&exit.follower) {
            self.book = on_exit_dropped(&self.book, &exit);
            return Ok(());
        }
        let (book, units) = plan_exit(&self.book, &exit);
        prop_assert!(units >= 0, "{units} units of {}", exit.id);
        self.book = book;
        match units {
            0 => self.end(&exit),
            _ => self.line.insert(0, Copy { units, ..exit }),
        }
        Ok(())
    }

    fn send(&mut self, exit: Copy, fate: Fate) {
        let is_due = units_due(&self.book, &exit) > 0;
        match fate {
            Fate::Lost(units) if is_due => {
                let filled = self.closed_by(&exit, units.min(exit.units));
                self.book = on_exit_unknown(&self.book, &exit);
                self.lost.push((exit, filled));
            }
            Fate::Fills if is_due => {
                let filled = self.closed_by(&exit, exit.units);
                self.book = fill(&self.book, &exit, filled);
                if filled < exit.units {
                    self.see();
                }
                self.end(&exit);
            }
            _ => {
                self.book = on_exit_failed(&self.book, &exit);
                self.ended.extend(is_due.then_some(exit));
            }
        }
    }

    /// An exit never sells more than the account has.
    fn closed_by(&mut self, exit: &Copy, units: i64) -> i64 {
        let there = (-self.account * exit.side.sign()).max(0);
        let filled = units.min(there);
        self.account += exit.side.sign() * filled;
        filled
    }

    fn end(&mut self, exit: &Copy) {
        self.book = on_copy_ended(&self.book, &exit.id);
        self.login();
    }

    fn settle(&mut self) {
        let (exit, filled) = self.lost.remove(0);
        if self.is_in_doubt(&exit) {
            self.book = fill(&self.book, &exit, filled);
            self.end(&exit);
        }
    }

    /// False once its units are written off.
    fn is_in_doubt(&self, exit: &Copy) -> bool {
        let mut lost = self.book.in_doubt.iter();
        lost.any(|lost| lost.copy_id == exit.id)
    }

    fn login(&mut self) {
        let id = self.name("next");
        let (of, key) = (account("F"), key("I1"));
        if let CatchUp::Exit(due) = catch_up(&self.book, &self.setup, &of, &key, &id, now()) {
            if plan_exit(&due.0, &due.1).1 != 0 {
                self.book = due.0;
                self.line.push(due.1);
            }
        }
    }

    /// Those that are in the account and in the book.
    fn see(&mut self) {
        let is_same_side = self.account.signum() == self.copied().signum();
        let left = if is_same_side { self.account.abs() } else { 0 };
        self.book = on_units_gone(&self.book, &account("F"), &key("I1"), left);
    }

    fn user_sells(&mut self, units: i64) {
        if self.account == 0 || self.may_have_added() {
            return;
        }
        self.account -= self.account.signum() * units.min(self.account.abs());
        self.see();
    }

    /// A lost exit for the other side can only have added units, and nobody can say
    /// whether the user sells one of those.
    fn may_have_added(&self) -> bool {
        let copied = self.copied();
        let adds = |exit: &Copy| exit.side.sign() * copied >= 0 && self.is_in_doubt(exit);
        self.lost.iter().any(|(exit, _)| adds(exit))
    }

    fn take(&mut self, net: i64) {
        if let Ok(book) = take_lead_position(&self.book, &key("I1"), net, &[], today()) {
            self.book = book;
        }
    }

    fn press(&mut self) {
        let id = self.name("hand");
        if let Some((book, copy)) = exit_by_hand(&self.book, &account("F"), &key("I1"), &id, now())
        {
            self.book = book;
            self.line.push(copy);
        }
    }

    /// Whatever the book takes out, the user has taken care of. Some of them can be
    /// gone from the account before.
    fn done(&mut self) {
        let (before, missing) = (self.copied(), self.missing());
        self.book = done_by_hand(&self.book, &account("F"), &key("I1"));
        let done = (before - self.copied()).abs();
        let sold = (done - missing.max(0)).max(0);
        self.account -= self.account.signum() * sold.min(self.account.abs());
    }

    /// Units of the book that are not in the account, without those that lost
    /// exits have sold. Below 0 the account has some that nobody knows of.
    fn missing(&self) -> i64 {
        let lost = self.lost.iter().filter(|(exit, _)| self.is_in_doubt(exit));
        let lost: i64 = lost.map(|(exit, filled)| exit.side.sign() * filled).sum();
        let missing = self.copied() - self.account + lost;
        match self.copied() {
            0 => -missing.abs(),
            copied => missing * copied.signum(),
        }
    }

    fn check(&self) -> Checked {
        let of_exits = self.book.exiting.iter().map(|exit| exit.units);
        let of_lost = self.book.in_doubt.iter().map(|lost| lost.units);
        prop_assert!(of_exits.chain(of_lost).all(|units| units >= 0));
        let missing = self.missing();
        prop_assert!(missing >= 0, "{missing} that nobody knows of");
        Ok(())
    }

    /// The lead closes everything, all exits become known, the position is read,
    /// and the user presses "Exit now" as long as something is left.
    fn check_the_end(&mut self) -> Checked {
        self.setup.followers[0].state = FollowerState::On;
        let net = net(&self.book, &key("I1"));
        if net != 0 {
            self.lead(-net);
        }
        for _ in 0..ROUNDS {
            while !self.line.is_empty() {
                self.work(Fate::Fills)?;
                self.check()?;
            }
            while !self.lost.is_empty() {
                self.settle();
                self.check()?;
            }
            self.see();
            self.login();
            self.press();
        }
        prop_assert_eq!((self.copied(), self.account), (0, 0));
        Ok(())
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 5 * crate::config().cases, ..crate::config() })]

    #[test]
    fn nobody_holds_units_that_the_book_does_not_know(
        events in events(), size in prop_oneof![Just(dec!(1)), Just(dec!(2)), Just(dec!(0.5))],
    ) {
        let mut world = World::new(size);
        for event in events {
            world.event(event)?;
            world.check()?;
        }
        world.check_the_end()?;
    }
}
