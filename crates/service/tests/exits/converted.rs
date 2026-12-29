//! Copied units that the user or the broker has moved to another product. An exit
//! finds the account flat then, although it holds them.

use tradinx::alerts::{Alert, AlertKind};
use tradinx_core::{CopyState, PositionKey, Product, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::desk::{account, key, INSTRUMENT};
use crate::room::*;

/// So many units of F1 are not `Mis` any more.
fn convert(room: &Room, to: Product, units: i64) {
    let fake = room.fake();
    fake.change_position("F1", INSTRUMENT, Product::Mis, -units);
    fake.change_position("F1", INSTRUMENT, to, units);
}

fn at(product: Product) -> PositionKey {
    PositionKey {
        product,
        ..key(INSTRUMENT)
    }
}

/// The only alert, which names no units of a book: they are in none any more. Another one
/// that says that they are gone would ask for a second order.
async fn only_alert(room: &Room) -> Alert {
    assert_eq!(room.gone().await, []);
    let alerts = room.alerts().await;
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    let alert = alerts[0].alert.clone();
    assert_eq!((alert.kind, alert.units), (AlertKind::ExitNeeded, None));
    alert
}

#[tokio::test]
async fn units_under_another_product_are_told_and_not_sold() {
    for (name, to, word) in [
        (
            "converted_nrml",
            Product::Carryforward,
            "an overnight position (NRML)",
        ),
        (
            "converted_cnc",
            Product::Delivery,
            "a delivery position (CNC)",
        ),
    ] {
        let mut room = Room::holding(name, &["F1"], 75).await;
        room.fake().lag_positions("F1");
        convert(&room, to, 75);

        let exit = room.sell("2", 75).await.remove(0);

        assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
        assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
        let alert = only_alert(&room).await;
        assert_eq!(alert.key, Some(at(to)));
        assert_eq!(alert.account, Some(account("F1")));
        let holds = format!("holds 75 units of I1 in account F1 as {word}");
        for part in [holds.as_str(), "units of your own", "\"Exit now\" does not"] {
            assert!(alert.text.contains(part), "{part}: {}", alert.text);
        }
        assert_eq!(room.desk.told(), [(exit.id, AlertKind::ExitNeeded)]);
        assert_eq!(room.fake().position("F1", INSTRUMENT, to), 75);
        assert_eq!(room.sells("F1").len(), 0);
    }
}

/// The rest of the units went with the exit.
#[tokio::test]
async fn a_part_that_was_converted_is_told_too() {
    let room = Room::holding("converted_part", &["F1"], 150).await;
    convert(&room, Product::Carryforward, 75);
    room.fake().script(Behaviour::FillPart(75));

    room.sell("2", 150).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (75, 0));
    let alert = only_alert(&room).await;
    assert_eq!(alert.key, Some(at(Product::Carryforward)));
    assert!(alert.text.contains("holds 75 units"), "{}", alert.text);
}

/// The user has sold the copied units, and those on the other side are no copied ones.
#[tokio::test]
async fn what_cannot_be_the_copied_units_is_not_told() {
    let room = Room::holding("converted_other", &["F1"], 75).await;
    room.by_hand("F1", Side::Sell, 75);
    let fake = room.fake();
    fake.change_position("F1", INSTRUMENT, Product::Carryforward, -75);
    fake.change_position("F1", crate::desk::SMALL, Product::Carryforward, 50);

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert!(room.alerts().await.is_empty());
}

/// Orders have closed them, and units of the user's own are under the other product.
#[tokio::test]
async fn units_that_orders_have_closed_are_not_looked_for_elsewhere() {
    let room = Room::holding("converted_closed", &["F1"], 75).await;
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    room.fake()
        .change_position("F1", INSTRUMENT, Product::Carryforward, 75);

    room.sell("2", 75).await;

    assert!(room.alerts().await.is_empty());
    let gone = room.gone().await.into_iter().map(|(kind, _)| kind);
    assert_eq!(gone.collect::<Vec<_>>(), [AlertKind::ClosedElsewhere]);
}

/// Nobody can say that they are gone.
#[tokio::test]
async fn an_account_that_cannot_be_read_is_told() {
    let room = Room::holding("converted_unread", &["F1"], 75).await;
    room.fake().lag_positions("F1");
    convert(&room, Product::Carryforward, 75);
    room.fake().script(Behaviour::LoseRefresh { times: 99 });

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    let alert = only_alert(&room).await;
    assert_eq!(alert.key, Some(at(Product::Mis)));
    assert!(alert.text.contains("could not be read"), "{}", alert.text);
}
