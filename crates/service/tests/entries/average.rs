//! Average prices that the broker says or corrects after the fill.

use chrono::TimeDelta;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_cirrus::OrderData;
use tradinx_core::{Book, Copy, CopyState, LeadOrder, OrderState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::desk::*;
use crate::world::USER;

/// The same state of an order with this average, so many seconds later.
fn with_average(row: &OrderData, average: Option<Decimal>, seconds: i64) -> OrderData {
    let updated_at = row.broker_updated_at.unwrap() + TimeDelta::seconds(seconds);
    OrderData {
        average_price: average,
        broker_updated_at: Some(updated_at),
        ..row.clone()
    }
}

/// An entry of 75 that is counted without a price, so for its limit of 101.
async fn counted_without_a_price(name: &str) -> (Desk, Copy, OrderData) {
    let desk = Desk::new(name, &["F1"]).await;
    let sent = desk.sent(75).await.remove(0);
    let row = desk.rows("F1").await.remove(0);
    desk.update("F1", with_average(&row, None, 0)).await;
    let copy = desk.copy(&sent.id).await;
    assert_eq!(copy.state, CopyState::Copied);
    assert_eq!(copy.average_price, Some(LIMIT));
    assert_eq!(desk.book().await.held[0].average_price, LIMIT);
    (desk, copy, row)
}

#[tokio::test]
async fn an_average_that_arrives_later_corrects_what_was_counted() {
    let (mut desk, copy, row) = counted_without_a_price("average_later").await;
    // It can also change once more, and after a restart.
    for (seconds, average) in [(1, dec!(99)), (2, dec!(98.5))] {
        let row = with_average(&row, Some(average), seconds);
        desk.update("F1", row).await;

        let corrected = Copy {
            average_price: Some(average),
            ..copy.clone()
        };
        assert_eq!(desk.copy(&copy.id).await, corrected);
        let held = desk.book().await.held.remove(0);
        assert_eq!((held.units, held.average_price), (75, average));
        assert_eq!(held.day_base_price, average);
        desk.restart();
    }
}

#[tokio::test]
async fn the_average_of_an_open_entry_is_corrected_too() {
    let desk = Desk::new("average_open", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(150).await.remove(0);
    desk.fake().fill(&desk.orders_of("F1")[0].order_tag, 75);
    let row = desk.rows("F1").await.remove(0);
    desk.update("F1", with_average(&row, None, 0)).await;
    desk.update("F1", with_average(&row, Some(dec!(99)), 1))
        .await;
    let copy = desk.copy(&sent.id).await;
    assert_eq!((copy.state, copy.filled_units), (CopyState::Sent, 75));
    assert_eq!(copy.average_price, Some(dec!(99)));
    assert_eq!(desk.book().await.held[0].average_price, dec!(99));
}

/// After a restart the first state can be one without the price.
#[tokio::test]
async fn a_known_average_is_kept_and_nothing_is_written_without_a_change() {
    let (mut desk, copy, row) = counted_without_a_price("average_kept").await;
    let priced = with_average(&row, Some(dec!(99)), 1);
    desk.update("F1", priced.clone()).await;
    let (known, book) = (desk.copy(&copy.id).await, desk.book().await);
    assert_eq!(known.average_price, Some(dec!(99)));
    desk.restart();

    for row in [with_average(&row, None, 0), priced] {
        desk.update("F1", row).await;
        assert_eq!(desk.copy(&copy.id).await, known);
        assert_eq!(desk.book().await, book);
    }
}

/// The setup was turned off and on again. The units of the new book are others.
#[tokio::test]
async fn a_newer_book_does_not_take_the_average_of_an_older_entry() {
    let (desk, copy, row) = counted_without_a_price("average_older_book").await;
    let version = desk.book().await.version;
    let orders = [lead_order("1", Side::Buy, 75)];
    let fresh = Book::begin("S1", &orders, &[(key(INSTRUMENT), 75)]);
    let (store, setup) = (&desk.ctx.store, desk.setup().await);
    let begun = store.create_book(&desk.lease, USER, &setup, Some(version), &fresh);
    begun.await.unwrap();
    desk.send(&desk.lead("2", Side::Buy, 75).await).await;
    desk.snapshot("F1").await;
    let held = desk.book().await.held;
    assert_eq!((held[0].units, held[0].average_price), (75, LIMIT));

    desk.update("F1", with_average(&row, Some(dec!(99)), 1))
        .await;

    assert_eq!(desk.copy(&copy.id).await.average_price, Some(dec!(99)));
    assert_eq!(desk.book().await.held, held);
}

/// The same while the lead's order goes on filling in the new book.
#[tokio::test]
async fn an_order_that_goes_on_in_a_newer_book_does_not_take_an_older_average() {
    let desk = Desk::new("average_goes_on", &["F1"]).await;
    let half = LeadOrder {
        state: OrderState::PartiallyFilled,
        ..lead_order("1", Side::Buy, 75)
    };
    let copies = desk.step(&half).await.copies;
    let old = desk.send(&copies).await.remove(0);
    let row = desk.rows("F1").await.remove(0);
    desk.update("F1", with_average(&row, None, 0)).await;
    let version = desk.book().await.version;
    let fresh = Book::begin("S1", &[half], &[(key(INSTRUMENT), 75)]);
    let (store, setup) = (&desk.ctx.store, desk.setup().await);
    let begun = store.create_book(&desk.lease, USER, &setup, Some(version), &fresh);
    begun.await.unwrap();
    desk.send(&desk.lead("1", Side::Buy, 150).await).await;
    desk.snapshot("F1").await;
    let held = desk.book().await.held;
    assert_eq!((held[0].units, held[0].average_price), (75, LIMIT));

    desk.update("F1", with_average(&row, Some(dec!(99)), 1))
        .await;

    assert_eq!(desk.copy(&old.id).await.average_price, Some(dec!(99)));
    assert_eq!(desk.book().await.held, held);
}
