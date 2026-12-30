//! What a new day changes in a book, and what it does not.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx_core::{CopyKind, FollowerState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::house::*;
use crate::world::{DAY, HOUR, MINUTE};

/// The order books of a new day are empty.
pub fn forget_orders(house: &House) {
    for order in house.fake().orders() {
        house.fake().leave_out_order(&order.order_tag);
    }
}

/// First without a restart, and then with one on a day that begins while the
/// service does not run.
#[tokio::test]
async fn a_new_day_makes_no_fills() {
    let (house, service) = House::at_night("new_day", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    let sent = house.sends();

    house.until_tomorrow().await;
    forget_orders(&house);
    house.fake().script(Behaviour::DropStream);
    house.looked_at().await;

    assert_eq!((house.held("F1").await, house.sends()), (75, sent));
    let row = house.book().await.unwrap().held.remove(0);
    assert_eq!(row.day, house.day());

    service.stop().await;
    // Monday, 10:00 in India.
    house.world.time.pass(2 * DAY + 10 * HOUR);
    let _service = house.start().await;
    house.looked_at().await;
    assert_eq!((house.held("F1").await, house.sends()), (75, sent));
    assert_eq!(house.alerts().await, []);

    // New orders are copied as on any day.
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    assert_eq!(house.copies("F1").await.len(), 2);
}

/// Nine days later the number belongs to a new contract, and the service has run all
/// the time. The old last day is heard once more after the units are bought.
#[tokio::test]
async fn a_new_contract_with_the_number_of_an_old_one_is_copied() {
    let (house, _service) = House::at_night("number_again", &["F1"]).await;
    let ends = |day: &str| {
        let day = Some(day.to_string());
        let change = |found: &mut FakeInstrument| found.expiry = day;
        house.fake().change_instrument(INSTRUMENT, change);
    };
    ends("2027-01-15");
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.until_tomorrow().await;
    for account in ["L1", "F1"] {
        let fake = house.fake();
        fake.change_position(account, INSTRUMENT, key(INSTRUMENT).product, -75);
    }
    house.until_held("F1", 0).await;
    house.world.time.pass(9 * DAY + 10 * HOUR);
    house.new_stream().await;
    house.looked_at().await;
    let sent = house.sends();

    house.lead(Side::Buy, 75);

    house.until_held("F1", 75).await;
    house.looked_at().await;
    let nets = house.book().await.unwrap().lead_net;
    assert_eq!(
        (house.held("F1").await, nets),
        (75, vec![(key(INSTRUMENT), 75)])
    );
    ends("2027-02-26");
    house.new_stream().await;
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    assert_eq!(house.sends(), sent + 2);
    let last = house.copies("F1").await.pop().unwrap();
    assert!(matches!(last.kind, CopyKind::Exit { .. }));
}

/// The service was down from the last day of the old contract until the day on
/// which the lead bought the new one, or until the day after it.
#[tokio::test]
async fn units_of_a_new_contract_do_not_end_with_the_old_one_after_a_stop() {
    for days_late in [0, 1] {
        let name = format!("number_stop_{days_late}");
        let (house, service) = House::at_night(&name, &["F1"]).await;
        let ends = |day: &str| {
            let day = Some(day.to_string());
            let change = |found: &mut FakeInstrument| found.expiry = day;
            house.fake().change_instrument(INSTRUMENT, change);
        };
        ends("2027-01-15");
        house.lead(Side::Buy, 75);
        house.until_held("F1", 75).await;
        house.looked_at().await;
        assert_eq!(house.book().await.unwrap().expiries.len(), 1);
        service.stop().await;
        forget_orders(&house);
        for account in ["L1", "F1"] {
            let fake = house.fake();
            fake.change_position(account, INSTRUMENT, key(INSTRUMENT).product, -75);
        }
        ends("2027-02-26");
        // Monday, 10:00 in India.
        house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
        house.lead(Side::Buy, 75);
        house.world.time.pass(days_late * DAY + 5 * MINUTE);

        let _service = house.start().await;
        house.looked_at().await;

        let book = house.book().await.unwrap();
        assert_eq!(book.lead_net, [(key(INSTRUMENT), 75)], "{days_late}");
        assert_eq!(house.held("F1").await, 0);
        house.lead(Side::Sell, 75);
        house.caught_up().await;
        assert_eq!((house.position("L1"), house.position("F1")), (0, 0));
    }
}

#[tokio::test]
async fn an_expired_contract_is_closed_in_the_book() {
    let (house, _service) = House::at_night("expired", &["F1"]).await;
    house.fake().change_instrument(INSTRUMENT, |found| {
        found.expiry = Some("2027-01-15".into());
    });
    house.lead(Side::Buy, 75);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .pass_until("the units are not held", || async {
            house.held("F1").await == 150 && house.open_copies().await.is_empty()
        })
        .await;
    let sent = house.sends();

    house.until_tomorrow().await;

    let book = house.book().await.unwrap();
    let held = book.held.iter().filter(|row| row.units != 0);
    let held: Vec<_> = held.map(|row| (&row.key, row.units)).collect();
    assert_eq!(held, [(&key(OTHER), 75)]);
    assert_eq!(book.lead_net, [(key(OTHER), 75)]);
    // The broker goes on listing it. That is no change of the lead's position.
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(house.position("F1"), 75);
    assert_eq!((house.sends(), house.alerts().await), (sent, vec![]));
}

/// The first position row can come after the fill was counted.
#[tokio::test]
async fn the_factor_of_a_contract_comes_with_its_position() {
    let (house, _service) = House::holding("factor", &["F1"], 75).await;
    assert_eq!(house.book().await.unwrap().held[0].multiplier, dec!(1));

    house
        .fake()
        .change_instrument(INSTRUMENT, |found| found.multiplier = Some(dec!(100)));

    house
        .pass_until("the factor is not in the book", || async {
            house.book().await.unwrap().held[0].multiplier == dec!(100)
        })
        .await;
    // 2 x 75 x 100 is above the limit of 10,000.
    house.price(dec!(98));
    house
        .pass_until("the loss is not seen", || async {
            house.state_of("S1", "F1").await != FollowerState::On
        })
        .await;
}

/// Its fill was heard only after midnight.
#[tokio::test]
async fn a_fill_of_yesterday_is_counted_before_its_contract_is_over() {
    let (house, service) = House::at_night("late_expiry", &["F1"]).await;
    house.fake().change_instrument(INSTRUMENT, |found| {
        found.expiry = Some("2027-01-15".into());
    });
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.looked_at().await;
    service.stop().await;
    house.lead(Side::Sell, 75);
    house.world.time.pass(30 * MINUTE);

    let _service = house.start().await;
    house.looked_at().await;

    let book = house.book().await.unwrap();
    assert_eq!(book.lead_net, []);
    assert_eq!(house.held("F1").await, 0);
    let opened = house.entries("F1").await;
    let opened = opened.iter().filter(|copy| copy.side == Side::Sell);
    assert_eq!(opened.count(), 0);
}

/// The same while the service runs and has no stream over midnight.
#[tokio::test]
async fn a_contract_is_not_over_while_orders_can_be_missing() {
    let (house, _service) = House::at_night("blind_expiry", &["F1"]).await;
    house.fake().change_instrument(INSTRUMENT, |found| {
        found.expiry = Some("2027-01-15".into());
    });
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.looked_at().await;
    house.fake().script(Behaviour::CloseStream {
        code: 4000,
        times: 10_000,
    });
    house.fake().script(Behaviour::DropStream);
    house.pass(10).await;
    house.lead(Side::Sell, 75);
    house.until_tomorrow().await;
    let book = house.book().await.unwrap();
    assert_eq!(book.lead_net, [(key(INSTRUMENT), 75)]);

    house.fake().clear_script();
    house.new_stream().await;
    house
        .pass_until("the contract is not over", || async {
            house.held("F1").await == 0
        })
        .await;

    // The sale can be counted before the contract is over. Then a row of 0 units stays
    // until the book is tidied.
    let nets = house.book().await.unwrap().lead_net;
    assert!(nets.iter().all(|(_, net)| *net == 0), "{nets:?}");
    let sold = house.entries("F1").await;
    let sold = sold.iter().filter(|copy| copy.side == Side::Sell);
    assert_eq!(sold.count(), 0);
}

/// The same for a sale that could not be saved before midnight.
#[tokio::test]
async fn a_contract_is_not_over_while_a_sale_of_the_lead_is_not_saved() {
    let (house, _service) = House::at_night("unsaved_expiry", &["F1"]).await;
    house.fake().change_instrument(INSTRUMENT, |found| {
        found.expiry = Some("2027-01-15".into());
    });
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.looked_at().await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    house.until_tomorrow().await;
    let failing = house.alert(AlertKind::CopyingFailed).await;
    assert!(failing.is_some());

    house.world.db.refuse_setup("books", None).await;
    house
        .pass_until("the contract is not over", || async {
            house.alert(AlertKind::CopyingFailed).await.is_none() && house.held("F1").await == 0
        })
        .await;
    house.looked_at().await;

    assert_eq!(house.book().await.unwrap().lead_net, []);
    let sold = house.entries("F1").await;
    let sold = sold.iter().filter(|copy| copy.side == Side::Sell);
    assert_eq!(sold.count(), 0);
}

/// A write of the whole book takes long, and it holds up what comes next. What
/// is over is taken out once a day, and not after every order.
#[tokio::test]
async fn a_look_does_not_write_the_book_after_an_exit() {
    let (house, _service) = House::holding("no_writes", &["F1"], 75).await;
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    let closed = house.book().await.unwrap();
    assert_eq!(closed.lead_net, [(key(INSTRUMENT), 0)]);
    house.looked_at().await;
    assert_eq!(house.book().await.unwrap(), closed);
}

#[tokio::test]
async fn what_is_over_is_taken_out_the_next_day() {
    let (house, _service) = House::at_night("tidy", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    house.until_tomorrow().await;
    let book = house.book().await.unwrap();
    assert_eq!((book.lead_net, book.held), (vec![], vec![]));
}
