//! A book as it stands on this day and with what is known of its contracts by
//! now. It is worked out before each update of the lead is counted, and once a
//! second, so nothing depends on the moment at which a day begins.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tradinx_core::{
    is_new_close, start_day, with_close_seen, with_closes, with_expired, with_expiry,
    with_multiplier, AccountId, Book, Held, InstrumentId,
};

use super::super::hours::has_opened;
use super::super::market::market_seldom;
use super::super::quotes::Prices;
use super::super::Ctx;
use crate::india;

/// What is known of the contracts of one book.
#[derive(Clone, Debug, Default)]
pub struct Contracts {
    pub last_days: Vec<(InstrumentId, NaiveDate)>,
    /// The previous closes, each with the day of the price that it came with. Not one
    /// that came with a price from before the opening: it can be the right one or an
    /// older one, and nobody can say which.
    pub closes: BTreeMap<InstrumentId, (NaiveDate, Decimal)>,
    /// The last prices of a day before today, as far as they are known.
    pub last_prices: Prices,
    /// Those whose market has opened today.
    pub opened: BTreeSet<InstrumentId>,
    pub multipliers: Vec<(AccountId, InstrumentId, Decimal)>,
}

/// Whatever has filled must be counted before. It changes little, and mostly
/// nothing: a changed book is written as a whole.
pub fn book_of_today(book: &Book, contracts: &Contracts, today: NaiveDate) -> Book {
    let last_days = contracts.last_days.iter();
    // First without what is over by what the book knows. A new last day can be of a
    // new contract with the same number.
    let rest = with_expired(book, today);
    let known = last_days.fold(rest, |book, (instrument, last_day)| {
        with_expiry(&book, instrument, *last_day, today)
    });
    let closes = contracts.closes.iter();
    let seen = closes.fold(known, |book, (instrument, (day, close))| {
        with_close_seen(&book, instrument, *day, *close)
    });
    let held = with_expired(&seen, today);
    let closes = &new_closes(&held, contracts, today);
    let started = with_day(&held, closes, &contracts.last_prices, today);
    let factors = contracts.multipliers.iter();
    let priced = factors.fold(started, |book, (account, id, factor)| {
        with_multiplier(&book, account, id, *factor)
    });
    with_closes(&priced, closes, &contracts.opened)
}

/// Without those that a feed has kept from an earlier day.
fn new_closes(book: &Book, contracts: &Contracts, today: NaiveDate) -> Prices {
    let closes = contracts.closes.iter();
    let new = closes.filter(|(id, (_, close))| is_new_close(book, id, *close, today));
    new.map(|(id, (_, close))| (id.clone(), *close)).collect()
}

/// A row of which no price is known stays on its day. Otherwise it would count
/// from what it has cost, and an old loss would be one of today as soon as a
/// price comes.
fn with_day(book: &Book, closes: &Prices, last_prices: &Prices, today: NaiveDate) -> Book {
    let is_known = |row: &Held| {
        let instrument = &row.key.instrument;
        closes.contains_key(instrument) || last_prices.contains_key(instrument)
    };
    let rows = |before: &[Held], started: Vec<Held>| -> Vec<Held> {
        let rows = before.iter().zip(started);
        let rows = rows.map(|(before, row)| {
            if is_known(before) {
                row
            } else {
                before.clone()
            }
        });
        rows.collect()
    };
    let started = start_day(book, closes, last_prices, today);
    Book {
        held: rows(&book.held, started.held.clone()),
        by_hand: rows(&book.by_hand, started.by_hand.clone()),
        ..started
    }
}

/// False for units whose loss of this day has no base yet.
pub fn has_begun(row: &Held, today: NaiveDate) -> bool {
    row.units == 0 || row.day >= today && row.has_known_base()
}

/// The last prices, without those of units from an earlier day whose market has
/// not opened today. Nothing can be lost with these yet, whatever their price
/// says. And without those of units that have not begun this day, because nobody
/// knows yet from which price: an old loss would be one of today. `book` is the
/// one of today.
pub fn prices_that_count(ctx: &Ctx, book: &Book) -> Prices {
    let now = ctx.clock.now();
    let of = |is_it: &dyn Fn(&Held) -> bool| -> BTreeSet<&InstrumentId> {
        let rows = book.held.iter().chain(&book.by_hand);
        let rows = rows.filter(|row| is_it(row));
        rows.map(|row| &row.key.instrument).collect()
    };
    let carried = of(&|row| row.carried.is_some());
    let not_begun = of(&|row| !has_begun(row, india::day(now)));
    let prices = ctx.quotes.last().into_iter();
    let counted = prices.filter(|(id, _)| {
        let is_open = || has_opened(market_seldom(ctx, id).as_ref(), now);
        !not_begun.contains(id) && (!carried.contains(id) || is_open())
    });
    counted.collect()
}

/// Asks Cirrus for what it does not know, and goes on without it.
pub fn contracts_of(ctx: &Ctx, book: &Book) -> Contracts {
    let (now, quotes) = (ctx.clock.now(), &ctx.quotes);
    let all = instruments(book);
    let last_days = all
        .iter()
        .filter_map(|id| Some((id.clone(), last_day_of(ctx, id)?)));
    let last_days = last_days.collect();
    let held = || book.held.iter().chain(&book.by_hand);
    let opened = held().map(|row| row.key.instrument.clone());
    let opened = opened.filter(|id| has_opened(market_seldom(ctx, id).as_ref(), now));
    let factor = |row: &Held| {
        let (account, instrument) = (&row.account, &row.key.instrument);
        let factor = ctx.known.known_multiplier(account, instrument)?;
        Some((account.clone(), instrument.clone(), factor))
    };
    let is_from_the_market =
        |id: &InstrumentId, at| has_opened(market_seldom(ctx, id).as_ref(), at);
    let closes = all.iter().filter_map(|id| {
        let (at, close) = quotes.close(id)?;
        is_from_the_market(id, at).then(|| (id.clone(), (india::day(at), close)))
    });
    Contracts {
        last_days,
        closes: closes.collect(),
        last_prices: quotes.before(india::day(now)),
        opened: opened.collect(),
        multipliers: held().filter_map(factor).collect(),
    }
}

/// The last day of the contract that has this number now, as far as it is known. An
/// account can still list an older one.
pub fn last_day_of(ctx: &Ctx, instrument: &InstrumentId) -> Option<NaiveDate> {
    let market = market_seldom(ctx, instrument).and_then(|market| market.expiry);
    let of_market = market.and_then(|day| day.parse().ok());
    of_market.max(ctx.quotes.expiry(instrument))
}

/// Those that the lead or a follower holds.
fn instruments(book: &Book) -> BTreeSet<InstrumentId> {
    let held = book.held.iter().chain(&book.by_hand).map(|row| &row.key);
    let of_the_lead = book.lead_net.iter().map(|(key, _)| key);
    let all = held.chain(of_the_lead);
    all.map(|key| key.instrument.clone()).collect()
}

#[cfg(test)]
mod tests {
    use chrono::Days;
    use rust_decimal_macros::dec;
    use tradinx_core::{day_pnl, is_over};

    use super::*;
    use crate::samples::{held, key};

    fn friday() -> NaiveDate {
        "2027-01-15".parse().unwrap()
    }

    fn monday() -> NaiveDate {
        "2027-01-18".parse().unwrap()
    }

    fn id(name: &str) -> InstrumentId {
        InstrumentId(name.into())
    }

    /// 10 bought at 100 on Friday. 50 was lost with others.
    fn row(instrument: &str) -> Held {
        Held {
            realised_today: dec!(-50),
            ..held("F1", instrument, 10)
        }
    }

    fn book() -> Book {
        let nets = [(key("I1"), 10), (key("I2"), 10)];
        Book {
            held: vec![row("I1"), row("I2")],
            ..Book::begin("S1", &[], &nets)
        }
    }

    /// The last price of I1 and I2 is 98.
    fn known() -> Contracts {
        let prices: Prices = [(id("I1"), dec!(98)), (id("I2"), dec!(98))].into();
        Contracts {
            last_prices: prices,
            ..Contracts::default()
        }
    }

    fn net(book: &Book, instrument: &str) -> i64 {
        let mut nets = book.lead_net.iter();
        let net = nets.find(|(own, _)| *own == key(instrument));
        net.map_or(0, |(_, units)| *units)
    }

    fn result(book: &Book, contracts: &Contracts, today: NaiveDate) -> Decimal {
        day_pnl(book, &AccountId("F1".into()), &contracts.last_prices, today)
    }

    /// A row that holds nothing stays on its day. It must not hide what another
    /// account loses with the same contract.
    #[test]
    fn only_open_units_wait_for_the_base_of_their_day() {
        let empty = Held {
            units: 0,
            ..row("I1")
        };
        let begun = [&row("I1"), &empty].map(|row| has_begun(row, monday()));
        assert_eq!(begun, [false, true]);
        assert!(has_begun(&row("I1"), friday()));
    }

    #[test]
    fn an_old_loss_does_not_count_on_the_new_day() {
        assert_eq!(result(&book(), &known(), friday()), dec!(-140));

        let after = book_of_today(&book(), &known(), monday());

        assert_eq!(result(&after, &known(), monday()), Decimal::ZERO);
        let units: Vec<i64> = after.held.iter().map(|row| row.units).collect();
        assert_eq!((units, after.lead_net), (vec![10, 10], book().lead_net));
    }

    /// It is only final once the market has opened.
    #[test]
    fn a_close_counts_until_the_market_has_opened() {
        let with = |close, opened: &[&str]| Contracts {
            closes: [(id("I1"), (monday(), close))].into(),
            opened: opened.iter().map(|name| id(name)).collect(),
            ..known()
        };
        let first = book_of_today(&book(), &with(dec!(103), &[]), monday());
        assert_eq!(result(&first, &known(), monday()), dec!(-50));
        let second = book_of_today(&first, &with(dec!(99), &[]), monday());
        assert_eq!(result(&second, &known(), monday()), dec!(-10));

        let late = book_of_today(&second, &with(dec!(110), &["I1"]), monday());
        assert_eq!(late.held, second.held);
    }

    /// Its account was away, and a price of Friday comes later.
    #[test]
    fn a_row_without_any_price_waits_for_one() {
        let nothing = Contracts::default();
        let first = book_of_today(&book(), &nothing, monday());
        assert_eq!(first, book());

        let after = book_of_today(&first, &known(), monday());

        assert_eq!(result(&after, &known(), monday()), Decimal::ZERO);
    }

    #[test]
    fn a_contract_whose_last_day_was_before_today_is_gone() {
        let contracts = Contracts {
            last_days: vec![(id("I1"), friday()), (id("I2"), monday())],
            ..known()
        };
        let still = book_of_today(&book(), &contracts, friday());
        assert_eq!(still.held.len(), 2);
        assert_eq!(net(&still, "I1"), 10);

        // Nobody has to say it again on the next day.
        let after = book_of_today(&still, &known(), monday());

        let units = |name: &str| {
            let rows = after.held.iter().filter(|row| row.key == key(name));
            rows.map(|row| row.units).sum::<i64>()
        };
        assert_eq!((units("I1"), units("I2")), (0, 10));
        assert_eq!((net(&after, "I1"), net(&after, "I2")), (0, 10));
        assert!(is_over(&after, &id("I1")));
    }

    /// The service was down from the last day of I1 until its number was used
    /// again.
    #[test]
    fn units_of_an_old_contract_do_not_go_on_as_those_of_a_new_one() {
        let old = with_expiry(&book(), &id("I1"), friday(), friday());
        let contracts = Contracts {
            last_days: vec![(id("I1"), monday() + Days::new(7))],
            ..known()
        };
        let after = book_of_today(&old, &contracts, monday());
        assert_eq!((net(&after, "I1"), net(&after, "I2")), (0, 10));
    }

    /// The service still knows it, because it runs for so long.
    #[test]
    fn the_last_day_of_an_older_contract_takes_nothing_away() {
        let long_ago = friday() - Days::new(10);
        let contracts = Contracts {
            last_days: vec![(id("I1"), long_ago)],
            ..known()
        };
        assert_eq!(book_of_today(&book(), &contracts, friday()), book());
    }

    #[test]
    fn a_factor_counts_as_soon_as_it_is_known() {
        let contracts = Contracts {
            multipliers: vec![(AccountId("F1".into()), id("I1"), dec!(100))],
            ..known()
        };
        let after = book_of_today(&book(), &contracts, friday());
        let factors: Vec<Decimal> = after.held.iter().map(|row| row.multiplier).collect();
        assert_eq!(factors, [dec!(100), dec!(1)]);
        assert_eq!(result(&after, &known(), friday()), dec!(-7070));
    }

    /// It is worked out every second, and only a change is saved.
    #[test]
    fn the_second_time_changes_nothing() {
        let contracts = Contracts {
            last_days: vec![(id("I1"), friday()), (id("I2"), friday() + Days::new(9))],
            closes: [(id("I2"), (monday(), dec!(97)))].into(),
            multipliers: vec![(AccountId("F1".into()), id("I2"), dec!(2))],
            ..known()
        };
        let once = book_of_today(&book(), &contracts, monday());
        assert_ne!(once, book());
        assert_eq!(book_of_today(&once, &contracts, monday()), once);
    }
}
