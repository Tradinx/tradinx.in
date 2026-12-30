//! The order books, orders that the broker makes several of, and the positions
//! with the time they were read.

mod common;

use chrono::{DateTime, TimeDelta, Utc};
use common::*;
use rust_decimal_macros::dec;
use tradinx_cirrus::wire::AccountPositions;
use tradinx_cirrus::{CirrusError, ExitOrder, OrderData, OrderSide, SliceStatus};
use tradinx_core::{AccountId, OrderState, Product, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeCirrus};

const TAG: &str = "tdx-01J...";

async fn orders(fake: &FakeCirrus, account: &str) -> Option<Vec<OrderData>> {
    let account = AccountId(account.into());
    let books = client(fake.url()).orders(&token(), &account).await;
    books.unwrap()
}

#[tokio::test]
async fn the_orders_of_one_account_are_listed() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    let bought = fake.lead_fill("L1", INSTRUMENT, Product::Mis, Side::Buy, 75, dec!(100));
    let entry = [entry("F1", 75, dec!(103.35))];
    cirrus.place(&token(), "key", &entry).await.unwrap();

    let own = orders(&fake, "F1").await.unwrap();
    let lead = orders(&fake, "L1").await.unwrap();

    assert_eq!((own.len(), lead.len()), (1, 1));
    assert_eq!(own[0].client_tag.as_deref(), Some(TAG));
    assert_eq!((own[0].state, own[0].filled_qty), (OrderState::Filled, 75));
    assert_eq!(lead[0].order_id, Some(bought));
    let request = fake.requests().pop().unwrap();
    assert_eq!(request.path, "/v1/portfolio/orders");
    assert_eq!(request.query.as_deref(), Some("account=L1"));
}

#[tokio::test]
async fn an_account_without_a_login_is_not_known_and_never_empty() {
    let fake = fake().await;
    assert_eq!(orders(&fake, "F1").await, Some(vec![]));
    let logged_out = FakeAccount {
        status: "login_required",
        ..FakeAccount::ready("F1")
    };
    fake.add_account(USER, logged_out);
    assert_eq!(orders(&fake, "F1").await, None);
}

#[tokio::test]
async fn a_split_order_becomes_parts_and_the_first_keeps_the_tag() {
    let fake = fake().await;
    fake.script(Behaviour::RestUnfilled);
    let entry = [entry("F1", 150, dec!(103.35))];
    let placed = client(fake.url()).place(&token(), "key", &entry).await;
    let placed = placed.unwrap().remove(0);
    let tag = placed.order_tag.unwrap();
    let whole = orders(&fake, "F1").await.unwrap();

    let second = fake.split(&tag, 100);

    assert_eq!(whole.len(), 1);
    assert_eq!(whole[0].order_id, placed.order_id);
    let parts = orders(&fake, "F1").await.unwrap();
    let seen: Vec<_> = parts
        .iter()
        .map(|part| (part.order_tag.as_str(), part.quantity))
        .collect();
    assert_eq!(seen, [(second.as_str(), 50), (tag.as_str(), 100)]);
    for part in parts {
        assert_eq!(part.client_tag.as_deref(), Some(TAG));
        let from = part.split_from.unwrap();
        assert_eq!((&from.order_tag, from.quantity), (&tag, 150));
        assert_eq!(from.order_id, placed.order_id);
        assert_ne!(part.order_id, placed.order_id);
    }
}

/// The user's own factor for this account must not change what is copied.
#[tokio::test]
async fn units_are_never_scaled_by_the_multiplier_of_the_account() {
    let fake = fake().await;
    let doubled = FakeAccount {
        multiplier: dec!(2),
        ..FakeAccount::ready("F1")
    };
    fake.add_account(USER, doubled);
    let place = |body: String| {
        let request = by_hand().post(fake.url().join("v1/orders").unwrap());
        let request = request.bearer_auth(TOKEN).body(body);
        request
            .header("content-type", "application/json")
            .header("idempotency-key", "by-hand")
            .send()
    };
    let entry = [entry("F1", 75, dec!(103.35))];
    client(fake.url())
        .place(&token(), "key", &entry)
        .await
        .unwrap();
    assert_eq!(fake.position("F1", INSTRUMENT, Product::Mis), 75);

    // The fake does scale when it is asked to.
    let body = tradinx_cirrus::wire::place_body(&entry).unwrap();
    let scaled = body.replacen('{', r#"{"use_multiplier":true,"#, 1);
    assert_eq!(place(scaled).await.unwrap().status(), 200);
    assert_eq!(fake.position("F1", INSTRUMENT, Product::Mis), 225);
}

async fn positions(fake: &FakeCirrus, account: &str) -> Option<AccountPositions> {
    let account = AccountId(account.into());
    let read = client(fake.url()).positions(&token(), &account).await;
    read.unwrap()
}

fn units(read: &AccountPositions) -> Vec<i64> {
    read.data.iter().map(|row| row.net_qty).collect()
}

/// They can be older than the last fill, and only the time shows it.
#[tokio::test]
async fn positions_come_with_the_time_of_their_read() {
    let noon: DateTime<Utc> = "2027-01-15T06:30:00Z".parse().unwrap();
    let fake = fake().await;
    fake.use_clock(move || noon);
    fake.lag_positions("L1");
    fake.use_clock(move || noon + TimeDelta::seconds(5));
    fake.lead_fill("L1", INSTRUMENT, Product::Mis, Side::Buy, 75, dec!(100));

    let old = positions(&fake, "L1").await.unwrap();
    client(fake.url())
        .refresh(&token(), &AccountId("L1".into()))
        .await
        .unwrap();
    let new = positions(&fake, "L1").await.unwrap();

    assert_eq!((units(&old), old.updated_at), (vec![], Some(noon)));
    let later = Some(noon + TimeDelta::seconds(5));
    assert_eq!((units(&new), new.updated_at), (vec![75], later));
    let reads = fake.requests();
    let read = reads.last().unwrap();
    assert_eq!(read.path, "/v1/portfolio/positions");
    assert_eq!(read.query.as_deref(), Some("account=L1"));
}

#[tokio::test]
async fn positions_without_a_login_are_not_known() {
    let fake = fake().await;
    let logged_out = FakeAccount {
        status: "login_required",
        ..FakeAccount::ready("F1")
    };
    fake.add_account(USER, logged_out);
    assert_eq!(positions(&fake, "F1").await, None);
}

/// Cirrus dies over a request that the broker got.
#[tokio::test]
async fn an_exit_that_cirrus_lost_is_in_no_list_at_first() {
    let fake = fake().await;
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 75, dec!(100));
    let cirrus = client(fake.url());
    let sell = exit("F1", 75);
    fake.script(Behaviour::PlaceUnseen);

    let lost = cirrus.exit(&token(), "key", &sell).await;
    let again = cirrus.exit(&token(), "key", &sell).await;

    assert!(matches!(lost, Err(CirrusError::NoAnswer(_))), "{lost:?}");
    let again = refused(again.unwrap_err());
    assert_eq!(again, (409, "request_in_progress".into()));
    assert_eq!(fake.position("F1", INSTRUMENT, Product::Mis), 0);
    assert_eq!(orders(&fake, "F1").await.unwrap().len(), 1);

    fake.forget_keys();
    fake.show_orders();
    let new = cirrus.exit(&token(), "key", &sell).await.unwrap_err();
    assert_eq!(refused(new).1, "already_flat");
    assert_eq!(orders(&fake, "F1").await.unwrap().len(), 2);
}

#[tokio::test]
async fn an_exit_names_the_stops_that_are_left() {
    let fake = fake().await;
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 75, dec!(100));
    fake.script(Behaviour::LeaveProtection);
    let sell = exit("F1", 75);
    let sent = client(fake.url()).exit(&token(), "key", &sell).await;
    let sent = sent.unwrap();
    assert_eq!((sent.exit_qty, sent.protection_errors.len()), (75, 1));
}

/// Those of today and those from before, with one order. An exit finds only the first.
#[tokio::test]
async fn shares_are_sold_from_positions_and_holdings() {
    let (fake, f1) = (fake().await, AccountId("F1".into()));
    fake.set_holding("F1", INSTRUMENT, 75);
    fake.lead_fill(
        "F1",
        INSTRUMENT,
        Product::Delivery,
        Side::Buy,
        75,
        dec!(100),
    );
    let cirrus = client(fake.url());
    let units = async || {
        let rows = cirrus.holdings(&token(), &f1).await.unwrap().unwrap();
        rows.iter().map(|row| row.quantity).sum::<i64>()
    };
    assert_eq!(units().await, 75);
    let sell = |quantity| ExitOrder {
        product: Product::Delivery,
        ..exit("F1", quantity)
    };
    let sold = cirrus.sell_owned(&token(), "key", &sell(150)).await;
    let sold = sold.unwrap();
    assert_eq!((sold.exit_qty, sold.side), (150, OrderSide::Sell));
    let [slice] = &sold.results[..] else {
        panic!("{sold:?}");
    };
    assert_eq!(slice.status, SliceStatus::Accepted);
    assert_eq!(units().await, 0);

    let more = cirrus.sell_owned(&token(), "other", &sell(75)).await;
    let refused = &more.unwrap().results[0];
    assert_eq!(refused.status, SliceStatus::Rejected);
    assert_eq!(refused.reason.as_deref(), Some("broker_rejected"));
    let nothing = cirrus.sell_owned(&token(), "third", &sell(0)).await;
    assert!(matches!(nothing, Err(CirrusError::Invalid(_))));
}

/// Only a read of the order book moves the time, and that brings the orders
/// that Cirrus had missed.
#[tokio::test]
async fn an_account_says_when_its_order_book_was_read() {
    let fake = fake().await;
    let noon: DateTime<Utc> = "2027-01-15T06:30:00Z".parse().unwrap();
    fake.use_clock(move || noon);
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 75, dec!(100));
    let (cirrus, f1) = (client(fake.url()), AccountId("F1".into()));
    let read_at = async || {
        let accounts = cirrus.accounts(&token()).await.unwrap();
        let own = accounts.into_iter().find(|row| row.account.0 == "F1");
        own.unwrap().last_update_at
    };
    assert_eq!(read_at().await, None);
    fake.script(Behaviour::PlaceUnseen);
    let lost = cirrus.exit(&token(), "key", &exit("F1", 75)).await;
    assert!(lost.is_err());

    fake.stop_order_reads("F1", true);
    cirrus.refresh(&token(), &f1).await.unwrap();
    assert_eq!(read_at().await, None);
    assert_eq!(orders(&fake, "F1").await.unwrap().len(), 1);

    fake.stop_order_reads("F1", false);
    cirrus.refresh(&token(), &f1).await.unwrap();
    assert_eq!(read_at().await, Some(noon));
    assert_eq!(orders(&fake, "F1").await.unwrap().len(), 2);
}
