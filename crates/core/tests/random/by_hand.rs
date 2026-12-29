//! Units that go only by hand, in the model of `open`: the user takes over the
//! lead's position, presses "Exit now", marks units as done, or sells some.
//!
//! No rule may ever touch them. So everything that a rule does is done a second
//! time with a book that has none of them, and must be the same.

use proptest::prelude::*;
use tradinx_core::{
    done_by_hand, done_in_doubt, exit_by_hand, on_copy_ended, on_exit_dropped, on_exit_failed,
    on_exit_unknown, on_units_closed_unseen, on_units_gone, open_units, plan_exit, put_aside,
    take_lead_position, units_by_hand, units_due, units_too_many, Book, Copy, CopyKind,
    FollowerState, LeadOrder, NotYet, OpenUnits, Side, Whose,
};

use crate::common::*;
use crate::open::{in_doubt, place, Fate, Place, World, FOLLOWERS, KEYS};
use crate::position::LOT;
use crate::world::Checked;

const ID: &str = "hand:";
/// What is left after an exit needs another one, and there can be two kinds.
const ROUNDS: usize = 4;

#[derive(Clone, Copy, Debug)]
pub enum Hand {
    /// The lead really holds so many lots.
    Take {
        key: usize,
        lots: i64,
    },
    Press(usize),
    /// The same for units that the rules may exit too: at least so many lots, or all.
    Aside {
        at: usize,
        least: Option<i64>,
    },
    Done(usize),
    /// The same for units of which nobody knows whether an exit has sold them.
    DoneInDoubt(usize),
    /// The user sells some of them in the app of the broker.
    Sells {
        at: usize,
        lots: i64,
    },
    /// An order of which the book knows nothing has closed some, and the user says so.
    Unseen {
        at: usize,
        lots: i64,
    },
    /// Also a restart and a market that opens.
    Login(usize),
}

pub fn hands() -> impl Strategy<Value = Hand> {
    let at = || 0..4usize;
    prop_oneof![
        4 => (0..2usize, -4..8i64).prop_map(|(key, lots)| Hand::Take { key, lots }),
        4 => at().prop_map(Hand::Press),
        2 => (at(), prop::option::of(0..4i64)).prop_map(|(at, least)| Hand::Aside { at, least }),
        1 => (at(), 1..4i64).prop_map(|(at, lots)| Hand::Unseen { at, lots }),
        1 => at().prop_map(Hand::Done),
        1 => at().prop_map(Hand::DoneInDoubt),
        1 => (at(), 1..4i64).prop_map(|(at, lots)| Hand::Sells { at, lots }),
        2 => at().prop_map(Hand::Login),
    ]
}

/// What a follower has of one position that goes only by hand.
#[derive(Default)]
pub struct Aside {
    /// With their sign.
    pub units: i64,
    /// The exit on its way. Its units are None until it is worked out.
    exit: Option<Option<i64>>,
    lost: Vec<(String, Side, i64)>,
}

impl Aside {
    pub fn against(&self, side: Side) -> i64 {
        (-self.units * side.sign()).max(0)
    }

    /// `others` may be sold by exits of the rules.
    fn free(&self, others: i64) -> i64 {
        (self.units.abs() - self.lost_units() - others).max(0)
    }

    fn lost_of(&self, side: Side) -> impl Iterator<Item = (String, i64)> + '_ {
        let own = self.lost.iter().filter(move |(_, of, _)| *of == side);
        own.map(|(id, _, units)| (id.clone(), *units))
    }

    fn lost_units(&self) -> i64 {
        let lost = self.lost_of(closing(self.units));
        lost.map(|(_, units)| units).sum()
    }

    /// Units that lost exits of `side` may have sold, beyond those that go by hand.
    fn doubt_beyond(&self, side: Side) -> Vec<(String, i64)> {
        let mut left = self.against(side);
        let beyond = self.lost_of(side).map(|(id, units)| {
            let own = units.min(left);
            left -= own;
            (id, units - own)
        });
        beyond.filter(|(_, units)| *units > 0).collect()
    }

    pub fn close(&mut self, units: i64) {
        self.units -= self.units.signum() * units;
    }

    /// `others` may be sold by exits of the rules.
    fn open(&self, others: &[(String, i64)]) -> OpenUnits {
        let lost = self.lost_of(closing(self.units));
        let in_doubt = within(lost.chain(others.iter().cloned()), self.units.abs());
        let most = self.units.abs() - units_of(&in_doubt);
        let exiting = self.exit.map_or(0, |units| units.unwrap_or(most).min(most));
        OpenUnits {
            exiting,
            in_doubt,
            left: most - exiting,
        }
    }

    pub fn is_gone(&mut self) {
        self.units = 0;
        self.lost.clear();
    }
}

/// So many tenths of the units, in whole lots.
pub fn part(units: i64, tenths: i64) -> i64 {
    units / LOT * tenths / 10 * LOT
}

fn closing(units: i64) -> Side {
    match units > 0 {
        true => Side::Sell,
        false => Side::Buy,
    }
}

/// Never more than `most` together.
fn within(doubt: impl Iterator<Item = (String, i64)>, most: i64) -> Vec<(String, i64)> {
    let mut left = most;
    let open = doubt.map(|(id, units)| {
        let open = left.min(units);
        left -= open;
        (id, open)
    });
    open.filter(|(_, units)| *units > 0).collect()
}

fn units_of(doubt: &[(String, i64)]) -> i64 {
    doubt.iter().map(|(_, units)| units).sum()
}

pub fn is_by_hand(copy: &Copy) -> bool {
    copy.id.starts_with(ID)
}

/// The book as if nobody had ever put anything aside.
pub fn without_hand(book: &Book) -> Book {
    let exiting = book.exiting.iter().filter(|exit| !exit.is_by_hand);
    let in_doubt = book.in_doubt.iter().filter(|lost| !lost.is_by_hand);
    Book {
        by_hand: vec![],
        exiting: exiting.cloned().collect(),
        in_doubt: in_doubt.cloned().collect(),
        ..book.clone()
    }
}

impl World {
    pub fn hand(&mut self, hand: Hand) -> Checked {
        let at = |at: usize| (FOLLOWERS[at / 2], KEYS[at % 2]);
        match hand {
            Hand::Take { key, lots } => self.take_over(KEYS[key], lots * LOT),
            Hand::Press(place) => self.press(at(place)),
            Hand::Aside { at: place, least } => self.put_aside(at(place), least),
            Hand::Unseen { at: place, lots } => {
                self.closed_unseen(at(place), lots * LOT);
                Ok(())
            }
            Hand::Done(place) => {
                self.done(at(place));
                Ok(())
            }
            Hand::DoneInDoubt(place) => self.done_in_doubt(at(place)),
            Hand::Sells { at: place, lots } => {
                self.user_sells(at(place), lots * LOT);
                Ok(())
            }
            Hand::Login(place) => self.login(at(place)),
        }
    }

    fn take_over(&mut self, key_id: &'static str, net: i64) -> Checked {
        let own = self.positions.iter().filter(|(at, _)| at.1 == key_id);
        if own.clone().any(|(_, position)| position.is_open_to_doubt()) {
            return Ok(());
        }
        let lead = &self.leads[key_id];
        let mut entries = self
            .line
            .iter()
            .filter(|copy| matches!(copy.kind, CopyKind::Entry { .. }));
        let is_entering = entries.any(|copy| place(copy).1 == key_id);
        let expected = match () {
            () if is_entering => Some(NotYet::OnItsWay),
            () if own.clone().any(|(_, own)| own.sells_too_much(lead)) => Some(NotYet::OnItsWay),
            () if own.clone().any(|(_, own)| own.has_lost_too_much()) => Some(NotYet::InDoubt),
            () => None,
        };
        // Nobody has heard of the order that made the difference.
        let units = net - lead.net;
        let side = if units > 0 { Side::Buy } else { Side::Sell };
        let id = format!("unheard:{}", self.seen.len());
        let order = LeadOrder {
            key: key(key_id),
            lot_size: LOT,
            ..ended(order(&id, side, units.abs()))
        };
        let orders = if units == 0 { vec![] } else { vec![order] };
        let taken = take_lead_position(&self.book, &key(key_id), net, &orders, today());
        prop_assert_eq!(taken.as_ref().err(), expected.as_ref());
        let Ok(book) = taken else {
            return Ok(());
        };
        self.book = book;
        self.seen.extend(orders);
        let before = lead.net;
        let closes = self.leads.get_mut(key_id).unwrap().turns_out(net);
        for (at, position) in self.positions.iter_mut().filter(|(at, _)| at.1 == key_id) {
            position.is_between |= position.is_waiting() && !closes.is_empty();
            let units = position.put_aside(&closes, before, net);
            self.asides.get_mut(at).unwrap().units += units;
        }
        Ok(())
    }

    /// The orders behind a position that was taken over change nothing any more,
    /// whenever they are heard.
    pub fn check_seen(&self) -> Checked {
        for order in &self.seen {
            let step = step(&self.book, &self.setup, order);
            prop_assert_eq!(&step.copies, &vec![]);
            prop_assert_eq!(&step.book, &self.book);
        }
        Ok(())
    }

    fn press(&mut self, at: Place) -> Checked {
        self.names += 1;
        let id = format!("{ID}{}", self.names);
        let given = exit_by_hand(&self.book, &account(at.0), &key(at.1), &id, now());
        let others = units_of(&self.doubt_beyond(at));
        let aside = self.asides.get_mut(&at).unwrap();
        let is_expected = aside.exit.is_none() && aside.free(others) > 0;
        prop_assert_eq!(given.is_some(), is_expected);
        if let Some((book, copy)) = given {
            prop_assert!(aside.against(copy.side) > 0);
            aside.exit = Some(None);
            self.book = book;
            self.line.push(copy);
        }
        Ok(())
    }

    fn put_aside(&mut self, at: Place, least: Option<i64>) -> Checked {
        let least = least.map(|lots| lots * LOT);
        let whose = least.map_or(Whose::All, Whose::AtLeast);
        let doubted = units_of(&self.named_of_held(at));
        let by_hand = self.asides[&at].open(&self.doubt_beyond(at)).left;
        let least = least.map(|units| units - by_hand);
        let is_on_its_way = self.line.iter().any(|copy| place(copy) == at);
        let put = put_aside(&self.book, &account(at.0), &key(at.1), whose);
        prop_assert_eq!(put.is_err(), is_on_its_way, "at {:?}", at);
        if let Ok(book) = put {
            self.book = book;
            let position = self.positions.get_mut(&at).unwrap();
            let units = position.gives(&self.leads[at.1], least, doubted);
            self.asides.get_mut(&at).unwrap().units += units;
        }
        Ok(())
    }

    fn done(&mut self, at: Place) {
        self.book = done_by_hand(&self.book, &account(at.0), &key(at.1));
        let others = self.doubt_beyond(at);
        let aside = self.asides.get_mut(&at).unwrap();
        let left = aside.open(&others).left;
        aside.close(left);
        let missing = self.missing(at);
        self.goes(at, left);
        // They are gone, or they are the user's own from now on.
        self.leaves(at, (left - missing).max(0));
    }

    /// The user has sold what the exit has not, or keeps it. All of it is theirs.
    fn done_in_doubt(&mut self, at: Place) -> Checked {
        let mut lost = self.lost.iter();
        let Some(which) = lost.position(|(exit, _)| place(exit) == at && self.is_in_doubt(exit))
        else {
            return Ok(());
        };
        let (exit, filled) = self.lost[which].clone();
        // What the alert about this exit names.
        let named = |doubt: Vec<(String, i64)>| {
            let mut doubt = doubt.into_iter();
            doubt.find(|(id, _)| *id == exit.id).map_or(0, |of| of.1)
        };
        let others = self.doubt_beyond(at);
        let of_held = named(self.named_of_held(at));
        let by_hand = named(self.asides[&at].open(&others).in_doubt);
        let position = &self.positions[&at];
        let all = position.not_of_the_lead(&self.leads[at.1]);
        let of_rules = named(in_doubt(position, all));
        if of_rules + of_held + by_hand == 0 {
            // An alert that names nothing has closed by itself.
            return Ok(());
        }
        let is_on_its_way = self.line.iter().any(|copy| place(copy) == at);
        let done = done_in_doubt(&self.book, &exit.id);
        prop_assert_eq!(done.is_err(), is_on_its_way, "at {:?}", at);
        let Ok(book) = done else {
            return Ok(());
        };
        self.book = book;
        self.lost.remove(which);
        let position = self.positions.get_mut(&at).unwrap();
        let aside = self.asides.get_mut(&at).unwrap();
        aside.lost.retain(|(id, ..)| *id != exit.id);
        aside.close(by_hand);
        let of_rules = of_rules + of_held;
        position.close(&exit, of_rules, &self.leads[at.1]);
        if of_rules > 0 {
            // Nobody says that it is ahead of its share, only that these are gone.
            position.keeps_at_most(position.net.abs());
        }
        if !is_by_hand(&exit) {
            position.end(&exit.id, &self.leads[at.1]);
        }
        let all = of_rules + by_hand;
        self.goes(at, all);
        self.leaves(at, (all - filled).max(0));
        Ok(())
    }

    fn user_sells(&mut self, at: Place, units: i64) {
        let there = self.accounts[&at].abs();
        let left = there - units.min(there);
        if there == 0 || self.may_have_more(at) {
            return;
        }
        let (all, open) = (self.copied[&at].abs(), self.may_have_sold(at));
        // When nobody can say who has sold them, they still count.
        let gone = (all - left - open).max(0);
        if left > 0 && gone > self.asides[&at].units.abs() {
            // Those of the lead are tested in `gone`.
            return;
        }
        self.book = on_units_gone(&self.book, &account(at.0), &key(at.1), left);
        if left == 0 {
            return self.all_gone(at);
        }
        self.asides.get_mut(&at).unwrap().close(gone);
        self.goes(at, gone);
        self.leaves(at, there - left);
    }

    fn closed_unseen(&mut self, at: Place, units: i64) {
        // Those of the lead are tested in `gone`.
        let most = self.asides[&at].units.abs();
        if units > most.min(self.accounts[&at].abs()) || self.may_have_more(at) {
            return;
        }
        self.book = on_units_closed_unseen(&self.book, &account(at.0), &key(at.1), units);
        self.asides.get_mut(&at).unwrap().close(units);
        self.goes(at, units);
        self.leaves(at, units);
    }

    /// A lost exit for the other side may have added units that nobody wanted. An
    /// alert names them when it is found. When the user sells some before that,
    /// this model could not say whether they are of those.
    fn may_have_more(&self, at: Place) -> bool {
        let mut lost = self.lost.iter().map(|(exit, _)| exit);
        lost.any(|exit| {
            let adds = exit.side.sign() * self.copied[&at] >= 0;
            place(exit) == at && adds && self.is_in_doubt(exit)
        })
    }

    /// Units that lost exits of the rules may have sold, beyond those that the
    /// rules hold.
    fn doubt_beyond(&self, at: Place) -> Vec<(String, i64)> {
        let side = closing(self.asides[&at].units);
        self.positions[&at].doubt_beyond(side)
    }

    /// Units that lost exits by hand may have sold, beyond those that go by hand.
    pub fn hand_beyond(&self, at: Place) -> Vec<(String, i64)> {
        self.asides[&at].doubt_beyond(closing(self.positions[&at].net))
    }

    /// Those of them that are named: what the rules cannot sell because of them.
    fn named_of_held(&self, at: Place) -> Vec<(String, i64)> {
        let position = &self.positions[&at];
        let of_rules = position.not_of_the_lead(&self.leads[at.1]);
        let doubted = units_of(&in_doubt(position, of_rules));
        let side = closing(position.net);
        let lost = position.lost.iter().filter(|lost| lost.side == side);
        let lost: i64 = lost.map(|lost| lost.units).sum();
        let beyond = self.hand_beyond(at);
        let free = (position.net.abs() - lost - units_of(&beyond)).max(0);
        within(beyond.into_iter(), (of_rules - doubted - free).max(0))
    }

    /// All units of exits that are on their way or lost.
    fn may_have_sold(&self, at: Place) -> i64 {
        let is_own = |exit: &&Copy| place(exit) == at && exit.side.sign() * self.copied[&at] < 0;
        let is_exit = |copy: &&Copy| matches!(copy.kind, CopyKind::Exit { .. });
        let line = self.line.iter().filter(is_exit).filter(is_own);
        let lost = self.lost.iter().map(|(exit, _)| exit).filter(is_own);
        let lost = lost.filter(|exit| self.is_in_doubt(exit));
        line.chain(lost).map(|exit| exit.units).sum()
    }

    /// False once its units are written off.
    pub fn is_in_doubt(&self, exit: &Copy) -> bool {
        let at = place(exit);
        let mut by_hand = self.asides[&at].lost.iter();
        let mut lost = self.positions[&at].lost.iter();
        by_hand.any(|(id, ..)| *id == exit.id) || lost.any(|lost| lost.id == exit.id)
    }

    /// Units that count as copied and that are not in the account, without what
    /// the lost exits have filled. The user has sold them. Below 0 there are more
    /// in the account.
    fn missing(&self, at: Place) -> i64 {
        let lost = self.lost.iter().filter(|(exit, _)| place(exit) == at);
        let lost = lost.filter(|(exit, _)| self.is_in_doubt(exit));
        let lost: i64 = lost.map(|(exit, filled)| exit.side.sign() * filled).sum();
        let missing = self.copied[&at] - self.accounts[&at] + lost;
        match self.copied[&at] {
            0 => -missing.abs(),
            copied => missing * copied.signum(),
        }
    }

    /// True when some are missing that an order of `side` would close.
    pub fn is_short_of(&self, at: Place, side: Side) -> bool {
        self.copied[&at] * side.sign() < 0 && self.missing(at) > 0
    }

    pub fn buys(&mut self, at: Place, units: i64) {
        *self.copied.get_mut(&at).unwrap() += units;
        *self.accounts.get_mut(&at).unwrap() += units;
    }

    /// So many units are gone from the account, whoever knows it.
    fn leaves(&mut self, at: Place, units: i64) {
        let account = self.accounts.get_mut(&at).unwrap();
        *account -= account.signum() * units.min(account.abs());
    }

    /// What becomes of an exit that is sent, and how many units fill. It never
    /// sells more than the account has.
    pub fn really(&mut self, exit: &Copy, fate: Fate) -> Result<(Fate, i64), TestCaseError> {
        let at = place(exit);
        // One for the other side closes nothing that was copied, see `closes`.
        let there = match self.copied[&at] * exit.side.sign() < 0 {
            true => (-self.accounts[&at] * exit.side.sign()).max(0),
            false => exit.units,
        };
        if self.missing(at) == 0 && !self.positions[&at].is_open_to_doubt() {
            // A late fill can have closed some of its units, so it is asked again.
            let units = exit.units.min(units_due(&self.book, exit));
            prop_assert!(units <= there, "{units} of {there} at {at:?}");
        }
        let (fate, filled) = match fate {
            Fate::Fills if there == 0 => (Fate::Gone, 0),
            Fate::Fills => (fate, exit.units.min(there)),
            Fate::Lost(tenths) => (fate, part(exit.units, tenths).min(there)),
            Fate::Fails | Fate::Gone => (fate, 0),
        };
        *self.accounts.get_mut(&at).unwrap() += exit.side.sign() * filled;
        Ok((fate, filled))
    }

    /// The book never has less than the account, or somebody would hold units
    /// that nobody knows of. It can have more for a while.
    pub fn check_account(&self, at: Place) -> Checked {
        let missing = self.missing(at);
        prop_assert!(missing >= 0, "{missing} too few at {at:?}");
        Ok(())
    }

    /// Everybody copies again, the lead closes everything, it becomes known what
    /// was lost, and the user presses "Exit now" wherever something is left. Then
    /// neither the book nor the account has anything.
    pub fn check_the_end(&mut self) -> Checked {
        let followers = self.setup.followers.iter_mut();
        followers.for_each(|row| row.state = FollowerState::On);
        for id in KEYS {
            let net = self.leads[id].net;
            let side = if net > 0 { Side::Sell } else { Side::Buy };
            if net != 0 {
                self.lead(&format!("end:{id}"), id, side, net.abs())?;
            }
        }
        for _ in 0..ROUNDS {
            self.work_all()?;
            while !self.lost.is_empty() {
                self.settle()?;
            }
            self.work_all()?;
            for at in 0..FOLLOWERS.len() * KEYS.len() {
                self.hand(Hand::Login(at))?;
                self.hand(Hand::Press(at))?;
            }
        }
        for (at, account) in &self.accounts {
            prop_assert_eq!((self.copied[at], *account), (0, 0), "at {:?}", at);
        }
        Ok(())
    }

    fn work_all(&mut self) -> Checked {
        while !self.line.is_empty() {
            self.work(Fate::Fills, false)?;
        }
        Ok(())
    }

    fn login(&mut self, at: Place) -> Checked {
        if self.positions[&at].exits.is_empty() {
            self.next_of(at)?;
        }
        Ok(())
    }

    /// An exit has filled. What it closes beyond the copied units is not of them,
    /// and an alert names it: `too_many` are the units of that.
    pub fn closes(&mut self, exit: &Copy, units: i64, too_many: i64) {
        let at = place(exit);
        let against = (-self.copied[&at] * exit.side.sign()).max(0);
        let beyond = (units - against).max(0);
        assert!(too_many >= beyond, "{beyond} that no alert names");
        self.goes(at, units - beyond);
        *self.accounts.get_mut(&at).unwrap() -= exit.side.sign() * beyond;
    }

    /// So many units have left the account.
    fn goes(&mut self, at: Place, units: i64) {
        let copied = self.copied.get_mut(&at).unwrap();
        *copied -= copied.signum() * units.min(copied.abs());
    }

    /// The exit is worked out just before it is sent, also for a follower that
    /// is stopped.
    pub fn work_out_by_hand(&mut self, exit: Copy) -> Checked {
        let others = units_of(&self.doubt_beyond(place(&exit)));
        let aside = self.asides.get_mut(&place(&exit)).unwrap();
        let (book, units) = plan_exit(&self.book, &exit);
        prop_assert_eq!(units, aside.free(others));
        if units == 0 {
            aside.exit = None;
            self.book = on_exit_dropped(&book, &exit);
            return Ok(());
        }
        aside.exit = Some(Some(units));
        self.book = book;
        self.line.insert(0, Copy { units, ..exit });
        Ok(())
    }

    /// Asked again just before it is sent. An exit for which nothing is due any
    /// more is not sent.
    pub fn is_still_due(&self, exit: &Copy) -> bool {
        units_due(&self.book, exit) > 0
    }

    pub fn send_by_hand(&mut self, exit: Copy, fate: Fate) -> Checked {
        let at = place(&exit);
        let is_sent = self.is_still_due(&exit);
        let fate = if is_sent { fate } else { Fate::Fails };
        let (fate, filled) = self.really(&exit, fate)?;
        if matches!(fate, Fate::Fills) {
            self.fill_by_hand(&exit, filled)?;
        }
        let aside = self.asides.get_mut(&at).unwrap();
        aside.exit = None;
        match fate {
            Fate::Fills => self.book = on_copy_ended(&self.book, &exit.id),
            Fate::Fails => {
                self.book = on_exit_failed(&self.book, &exit);
                self.ended.extend(is_sent.then(|| exit.clone()));
            }
            Fate::Lost(_) => {
                self.book = on_exit_unknown(&self.book, &exit);
                aside.lost.push((exit.id.clone(), exit.side, exit.units));
                self.lost.push((exit, filled));
                return Ok(());
            }
            Fate::Gone => {
                self.book = on_units_gone(&self.book, &exit.follower, &exit.key, 0);
                self.book = on_copy_ended(&self.book, &exit.id);
                self.all_gone(at);
            }
        }
        self.next_of(at)
    }

    pub fn all_gone(&mut self, at: Place) {
        self.asides.get_mut(&at).unwrap().is_gone();
        self.positions.get_mut(&at).unwrap().is_gone();
        *self.copied.get_mut(&at).unwrap() = 0;
        *self.accounts.get_mut(&at).unwrap() = 0;
    }

    /// Those that go by hand first, and then what the rules may exit.
    fn fill_by_hand(&mut self, exit: &Copy, units: i64) -> Checked {
        let at = place(exit);
        let by_hand = units.min(self.asides[&at].against(exit.side));
        let (position, lead) = (&self.positions[&at], &self.leads[at.1]);
        if !position.is_open_to_doubt() {
            let due = match position.against(exit.side) {
                0 => 0,
                _ => position.not_of_the_lead(lead),
            };
            let beyond = (units - by_hand - due).max(0);
            prop_assert_eq!(units_too_many(&self.book, exit, units), beyond);
        }
        let too_many = units_too_many(&self.book, exit, units);
        self.book = fill(&self.book, exit, units);
        self.asides.get_mut(&at).unwrap().close(by_hand);
        let position = self.positions.get_mut(&at).unwrap();
        position.close(exit, units - by_hand, &self.leads[at.1]);
        self.closes(exit, units, too_many);
        Ok(())
    }

    /// The rest of the exit goes on.
    pub fn fill_part(&mut self, by_hand: bool, tenths: i64) -> Checked {
        let is_meant = |copy: &Copy| {
            let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
            is_exit && copy.units > 0 && is_by_hand(copy) == by_hand
        };
        let Some(at) = self.line.iter().position(is_meant) else {
            return Ok(());
        };
        let exit = self.line[at].clone();
        let some = Copy {
            units: part(exit.units, tenths),
            ..exit.clone()
        };
        let (fate, filled) = self.really(&some, Fate::Fills)?;
        if filled == 0 || matches!(fate, Fate::Gone) {
            return Ok(());
        }
        let left = exit.units - filled;
        self.line[at].units = left;
        match by_hand {
            true => {
                self.asides.get_mut(&place(&exit)).unwrap().exit = Some(Some(left));
                self.fill_by_hand(&exit, filled)
            }
            false => {
                self.close(&exit, filled);
                Ok(())
            }
        }
    }

    /// The book does not know any more that the user had asked for it.
    pub fn fill_ended(&mut self, tenths: i64) -> Checked {
        if self.ended.is_empty() {
            return Ok(());
        }
        let exit = self.ended.remove(0);
        let some = Copy {
            units: part(exit.units, tenths),
            ..exit.clone()
        };
        let (fate, filled) = self.really(&some, Fate::Fills)?;
        if filled == 0 || matches!(fate, Fate::Gone) {
            return Ok(());
        }
        self.close(&exit, filled);
        self.next_of(place(&exit))
    }

    /// It becomes known what a lost exit has filled.
    pub fn settle_by_hand(&mut self, exit: &Copy, filled: i64) -> Checked {
        let at = place(exit);
        if !self.is_in_doubt(exit) {
            // Its units are written off.
            return Ok(());
        }
        self.fill_by_hand(exit, filled)?;
        self.book = on_copy_ended(&self.book, &exit.id);
        let lost = &mut self.asides.get_mut(&at).unwrap().lost;
        lost.retain(|(id, ..)| *id != exit.id);
        self.next_of(at)
    }

    pub fn check_by_hand(&self, at: Place) -> Checked {
        let (account, key) = (account(at.0), key(at.1));
        let (aside, held) = (&self.asides[&at], self.positions[&at].net);
        let by_hand = units_by_hand(&self.book, &account, &key);
        prop_assert_eq!(by_hand, aside.units, "by hand at {:?}", at);
        prop_assert!(by_hand * held >= 0, "two sides at {at:?}");
        let in_book = self.book.held_by(&account, &key).map_or(0, |row| row.units);
        prop_assert_eq!(in_book + by_hand, self.copied[&at], "all at {:?}", at);

        let open = |book: &Book| open_units(book, Some(&self.setup), &account, &key);
        let (all, of_rules) = (open(&self.book), open(&without_hand(&self.book)));
        let expected = aside.open(&self.doubt_beyond(at));
        if self.positions[&at].is_open_to_doubt() && !self.hand_beyond(at).is_empty() {
            return Ok(());
        }
        let named = self.named_of_held(at);
        let rest = |open: &OpenUnits| open.left + open.exiting;
        let of_both = rest(&of_rules) + rest(&expected) - units_of(&named);
        prop_assert_eq!(rest(&all), of_both, "open at {:?}", at);
        if named.is_empty() {
            prop_assert_eq!(all.left - of_rules.left, expected.left, "left at {:?}", at);
            prop_assert_eq!(all.exiting - of_rules.exiting, expected.exiting);
        }
        let mut in_doubt = of_rules.in_doubt;
        in_doubt.extend(named);
        for (id, units) in expected.in_doubt {
            // One exit can have sold units of both.
            match in_doubt.iter_mut().find(|(own, _)| *own == id) {
                Some((_, own)) => *own += units,
                None => in_doubt.push((id, units)),
            }
        }
        prop_assert_eq!(all.in_doubt, in_doubt);
        Ok(())
    }
}
