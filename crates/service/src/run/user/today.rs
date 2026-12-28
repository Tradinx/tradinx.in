//! A book as it stands on this day and with what is known of its contracts by
//! now. It is worked out before each update of the lead is counted, and once a
//! second, so nothing depends on the moment at which a day begins.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tradinx_core::{
    prune, start_day, with_closes, with_expired, with_expiry, with_multiplier, AccountId, Book,
    Held, InstrumentId,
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
    /// The previous closes that were heard today.
    pub closes: Prices,
    pub last_prices: Prices,
    /// Those whose market has opened today.
    pub opened: BTreeSet<InstrumentId>,
    pub multipliers: Vec<(AccountId, InstrumentId, Decimal)>,
}

/// Whatever has filled must be counted before.
pub fn book_of_today(book: &Book, contracts: &Contracts, today: NaiveDate) -> Book {
    let last_days = contracts.last_days.iter();
    let known = last_days.fold(book.clone(), |book, (instrument, last_day)| {
        with_expiry(&book, instrument, *last_day)
    });
    let held = with_expired(&known, today);
    let started = start_day(&held, &contracts.closes, &contracts.last_prices, today);
    let factors = contracts.multipliers.iter();
    let priced = factors.fold(prune(&started, today), |book, (account, id, factor)| {
        with_multiplier(&book, account, id, *factor)
    });
    with_closes(&priced, &contracts.closes, &contracts.opened)
}

/// Asks Cirrus for what it does not know, and goes on without it.
pub fn contracts_of(ctx: &Ctx, book: &Book) -> Contracts {
    let (now, quotes) = (ctx.clock.now(), &ctx.quotes);
    let all = instruments(book);
    let markets = all.iter().filter_map(|id| {
        let market = market_seldom(ctx, id)?;
        Some((id.clone(), market.expiry?.parse().ok()?))
    });
    let last_days = markets.chain(quotes.expiries(&all)).collect();
    let held = || book.held.iter().chain(&book.by_hand);
    let opened = held().map(|row| row.key.instrument.clone());
    let opened = opened.filter(|id| has_opened(market_seldom(ctx, id).as_ref(), now));
    let factor = |row: &Held| {
        let (account, instrument) = (&row.account, &row.key.instrument);
        let factor = ctx.known.known_multiplier(account, instrument)?;
        Some((account.clone(), instrument.clone(), factor))
    };
    Contracts {
        last_days,
        closes: quotes.closes(india::day(now)),
        last_prices: quotes.last(),
        opened: opened.collect(),
        multipliers: held().filter_map(factor).collect(),
    }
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

    #[test]
    fn an_old_loss_does_not_count_on_the_new_day() {
        assert_eq!(result(&book(), &known(), friday()), dec!(-140));

        let after = book_of_today(&book(), &known(), monday());

        assert_eq!(result(&after, &known(), monday()), Decimal::ZERO);
        let units: Vec<i64> = after.held.iter().map(|row| row.units).collect();
        assert_eq!((units, after.lead_net), (vec![10, 10], book().lead_net));
    }

    /// Before the market opens it can still be the close of the day before that.
    #[test]
    fn a_close_counts_until_the_market_has_opened() {
        let with = |close, opened: &[&str]| Contracts {
            closes: [(id("I1"), close)].into(),
            opened: opened.iter().map(|name| id(name)).collect(),
            ..known()
        };
        let first = book_of_today(&book(), &with(dec!(103), &[]), monday());
        assert_eq!(result(&first, &known(), monday()), dec!(-50));
        let second = book_of_today(&first, &with(dec!(99), &[]), monday());
        assert_eq!(result(&second, &known(), monday()), dec!(-10));

        let late = book_of_today(&second, &with(dec!(110), &["I1"]), monday());
        assert_eq!(late, second);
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

    #[test]
    fn what_no_later_step_needs_is_dropped() {
        let empty = Held {
            units: 0,
            ..row("I1")
        };
        let book = Book {
            held: vec![empty, row("I2")],
            ..book()
        };
        assert_eq!(book_of_today(&book, &known(), friday()).held.len(), 2);
        assert_eq!(book_of_today(&book, &known(), monday()).held.len(), 1);
    }

    /// It is worked out every second, and only a change is saved.
    #[test]
    fn the_second_time_changes_nothing() {
        let contracts = Contracts {
            last_days: vec![(id("I1"), friday()), (id("I2"), friday() + Days::new(9))],
            closes: [(id("I2"), dec!(97))].into(),
            multipliers: vec![(AccountId("F1".into()), id("I2"), dec!(2))],
            ..known()
        };
        let once = book_of_today(&book(), &contracts, monday());
        assert_ne!(once, book());
        assert_eq!(book_of_today(&once, &contracts, monday()), once);
    }
}
