//! Units of a contract that is over stay in the book when nobody knew its last day
//! in time and its number was used again.

use tradinx_core::Side;
use tradinx_fake_cirrus::FakeInstrument;

use crate::day::forget_orders;
use crate::house::*;
use crate::lead_position::{changed, until_told};
use crate::world::{DAY, HOUR};

/// The lead and F1 have bought 75 of the new contract. The broker has taken the
/// 75 of the old one out, the book has not, and Cirrus still says the last day of
/// the old one.
pub async fn old_and_new(name: &str) -> (House, Service) {
    let (house, service) = House::at_night(name, &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.looked_at().await;
    service.stop().await;
    forget_orders(&house);
    for account in ["L1", "F1"] {
        let fake = house.fake();
        fake.change_position(account, INSTRUMENT, key(INSTRUMENT).product, -75);
    }
    // Monday, 10:00 in India.
    house.world.time.pass(2 * DAY + 10 * HOUR);
    let service = house.start().await;
    in_charge(&service).await;
    // Soon after that the lead is asked about, and then nothing of it is copied.
    house.pass_with_looks(3).await;
    house.lead(Side::Buy, 75);
    // No time passes, because an entry that waits for too long is not sent.
    house
        .until("F1 has not copied it", || async {
            house.held("F1").await == 150 && house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!((counted(&house).await, house.position("F1")), (150, 75));
    let change = |found: &mut FakeInstrument| found.expiry = Some("2027-01-15".into());
    house.fake().change_instrument(INSTRUMENT, change);
    let service = again(&house, service).await;
    (house, service)
}

async fn again(house: &House, service: Service) -> Service {
    service.stop().await;
    let service = house.start().await;
    house.looked_at().await;
    service
}

async fn counted(house: &House) -> i64 {
    let nets = house.book().await.unwrap().lead_net;
    nets.iter().map(|(_, units)| units).sum()
}

/// The lead holds this in the book, and nothing is on its way.
async fn until_counted(house: &House, units: i64) {
    let is_counted =
        || async { counted(house).await == units && house.open_copies().await.is_empty() };
    house
        .pass_until("the order is not counted", is_counted)
        .await;
}

/// Without the alert nobody knows why followers get orders for a position that the
/// lead does not have.
#[tokio::test]
async fn units_of_an_old_contract_are_told_until_the_user_has_answered() {
    let (house, mut service) = old_and_new("old_units").await;
    until_told(&house, true).await;
    assert_eq!((counted(&house).await, house.position("L1")), (150, 75));

    // The lead sells its 75, goes short by 75 and buys them back.
    let trades = [
        (Side::Sell, 0, 75),
        (Side::Sell, -75, 0),
        (Side::Buy, 0, 75),
    ];
    for (side, held, in_book) in trades {
        house.lead(side, 75);
        until_counted(&house, in_book).await;
        assert_eq!(house.position("L1"), held);
        for _ in 0..2 {
            house.pass(40).await;
            house.looked_at().await;
            let told = changed(&house).await.map(|row| row.alert.text);
            let part = match held {
                -75 => "holds 75 (sold, to be bought back) of I1".to_string(),
                _ => format!("holds {held} of I1"),
            };
            assert!(
                told.as_ref().is_some_and(|text| text.contains(&part)),
                "{told:?}"
            );
            service = again(&house, service).await;
        }
    }
}
