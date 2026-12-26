//! The order books, and orders that the broker makes several of.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_cirrus::OrderData;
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
