//! What the feed says, in every order in which it can say it.

use tradinx::run::entries::{send_entries, take_orders, take_positions};
use tradinx_cirrus::{PositionRow, ProductCode};
use tradinx_core::{CopyState, InstrumentId, OrderState};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeInstrument, Gate};

use mongodb::bson::doc;
use rust_decimal_macros::dec;

use crate::desk::*;
use crate::world::USER;

#[tokio::test]
async fn a_fill_on_the_feed_before_the_answer_counts_once() {
    let desk = Desk::new("feed_first", &["F1"]).await;
    let copies = desk.buy(75).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldAnswer(gate.clone()));

    let (sent, ()) = tokio::join!(send_entries(&desk.ctx, &copies), async {
        gate.reached().await;
        desk.snapshot("F1").await;
        assert_eq!(desk.copy(&copies[0].id).await.state, CopyState::Copied);
        gate.open();
    });

    assert_eq!(states(&sent), [CopyState::Copied]);
    assert_eq!(sent[0], desk.copy(&copies[0].id).await);
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

/// One of two slices is on the feed before the answer, the other one after it.
#[tokio::test]
async fn an_answer_does_not_take_back_what_has_filled() {
    let desk = Desk::new("answer_later", &["F1"]).await;
    desk.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    let copies = desk.buy(150).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldAnswer(gate.clone()));

    let (sent, ()) = tokio::join!(send_entries(&desk.ctx, &copies), async {
        gate.reached().await;
        let row = desk.rows("F1").await.remove(0);
        desk.update("F1", row).await;
        assert_eq!(desk.held("F1").await, 75);
        gate.open();
    });

    assert_eq!((sent[0].state, sent[0].filled_units), (CopyState::Sent, 75));
    assert_eq!(sent[0].order_ids.len(), 2);
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 1));
    desk.snapshot("F1").await;
    assert_eq!(desk.copy(&copies[0].id).await.state, CopyState::Copied);
    assert_eq!((desk.held("F1").await, desk.waiting().await), (150, 0));
}

#[tokio::test]
async fn an_old_state_after_a_newer_one_changes_nothing() {
    let desk = Desk::new("old_state", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(75).await;
    let old = desk.rows("F1").await.remove(0);
    desk.fake().fill(&old.order_tag, 75);
    let new = desk.rows("F1").await.remove(0);

    desk.update("F1", new.clone()).await;
    let copied = desk.copy(&sent[0].id).await;
    let book = desk.book().await;
    // Again, the old one, and the old one as a whole order book.
    desk.update("F1", new).await;
    desk.update("F1", old.clone()).await;
    take_orders(&desk.ctx, &account("F1"), &[old], true).await;

    assert_eq!(copied.state, CopyState::Copied);
    assert_eq!(desk.copy(&sent[0].id).await, copied);
    assert_eq!(desk.book().await, book);
}

/// After a restart the old state can be the first that arrives.
#[tokio::test]
async fn an_old_state_after_a_restart_never_takes_back_a_fill() {
    let mut desk = Desk::new("old_after_restart", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(150).await;
    let old = desk.rows("F1").await.remove(0);
    desk.fake().fill(&old.order_tag, 75);
    desk.snapshot("F1").await;
    desk.restart();

    desk.update("F1", old).await;

    assert_eq!(desk.copy(&sent[0].id).await.filled_units, 75);
    assert_eq!(desk.held("F1").await, 75);
    desk.snapshot("F1").await;
    assert_eq!(desk.held("F1").await, 75);
}

#[tokio::test]
async fn while_the_feed_is_lost_the_order_book_is_read_every_3_seconds() {
    let desk = Desk::new("feed_lost", &["F1", "F2"]).await;
    desk.fake().script(Behaviour::DropAnswerAfterPlacing);
    let sent = desk.sent(75).await;

    desk.follow_without_feed().await;

    for copy in &sent {
        assert_eq!(desk.copy(&copy.id).await.state, CopyState::Copied);
    }
    assert_eq!((desk.held("F1").await, desk.held("F2").await), (75, 75));
    assert_eq!(desk.reads(), 2, "once per account");
    assert_eq!(desk.requests().len(), 1);
}

#[tokio::test]
async fn an_unfilled_entry_is_followed_without_the_feed() {
    let desk = Desk::new("lost_unfilled", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(75).await;
    for _ in 0..9 {
        desk.follow_without_feed().await;
        desk.pass(1).await;
    }
    assert_eq!((desk.reads(), desk.cancels()), (3, 0));
    for _ in 0..4 {
        desk.pass(1).await;
        desk.follow_without_feed().await;
    }
    assert_eq!(desk.cancels(), 1);
    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Skipped);
}

/// Without a login the order book is not known, which is not empty.
#[tokio::test]
async fn an_account_without_a_login_never_looks_empty() {
    let desk = Desk::new("logged_out", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(75).await;
    desk.snapshot("F1").await;
    let logged_out = FakeAccount {
        status: "login_required",
        ..FakeAccount::ready("F1")
    };
    desk.fake().add_account(USER, logged_out);
    for _ in 0..70 {
        desk.follow_without_feed().await;
        desk.pass(1).await;
    }
    let copy = desk.copy(&sent[0].id).await;
    assert_eq!(copy.state, CopyState::Sent, "its order is still open");
    assert_eq!(desk.waiting().await, 1);
}

/// One of them loses the race for the book and does it again.
#[tokio::test]
async fn two_copies_that_end_at_the_same_moment_are_both_counted_once() {
    let names = ["F1", "F2", "F3", "F4"];
    let desk = Desk::new("same_moment", &names).await;
    let sent = desk.sent(75).await;

    tokio::join!(
        desk.snapshot("F1"),
        desk.snapshot("F2"),
        desk.snapshot("F3"),
        desk.snapshot("F4")
    );

    for (copy, name) in sent.iter().zip(names) {
        assert_eq!(desk.copy(&copy.id).await.state, CopyState::Copied);
        assert_eq!(desk.held(name).await, 75);
    }
    assert_eq!(desk.waiting().await, 0);
}

#[tokio::test]
async fn orders_of_others_are_left_alone() {
    let desk = Desk::new("others", &["F1"]).await;
    let sent = desk.sent(75).await;
    let own = desk.rows("F1").await.remove(0);
    let untagged = tradinx_cirrus::OrderData {
        client_tag: None,
        ..own.clone()
    };
    let foreign = tradinx_cirrus::OrderData {
        client_tag: Some("tdx-0000".into()),
        ..own.clone()
    };
    // The same tag in another account is not this copy.
    let elsewhere = tradinx_cirrus::OrderData {
        account: account("F9"),
        ..own
    };
    for row in [untagged, foreign] {
        desk.update("F1", row).await;
    }
    desk.update("F9", elsewhere).await;
    assert_eq!(desk.copy(&sent[0].id).await, sent[0]);
    assert_eq!(desk.held("F1").await, 0);
}

/// The database is away while a fill arrives, and the feed does not say it
/// again.
#[tokio::test]
async fn a_fill_that_could_not_be_saved_is_counted_later() {
    let desk = Desk::new("save_later", &["F1"]).await;
    let sent = desk.sent(75).await;
    let rows = desk.rows("F1").await;
    let db = &desk.world.db;
    let turn = db
        .fail("alwaysOn", "update", doc! { "errorCode": 96 })
        .await;
    take_orders(&desk.ctx, &account("F1"), &rows, true).await;
    db.stop_failing(turn).await;
    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Sent);
    let reads = desk.reads();

    desk.follow().await;

    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Copied);
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
    assert_eq!(desk.reads(), reads, "it was not read again");
}

/// An order in the book of F2 has the tag of the entry of F1.
#[tokio::test]
async fn a_tag_that_belongs_to_another_account_is_not_counted() {
    let desk = Desk::new("tag_elsewhere", &["F1", "F2"]).await;
    let sent = desk.sent(75).await;
    let book = desk.book().await;
    let row = tradinx_cirrus::OrderData {
        account: account("F2"),
        ..desk.rows("F1").await.remove(0)
    };
    desk.update("F2", row).await;
    for copy in &sent {
        assert_eq!(desk.copy(&copy.id).await, *copy);
    }
    assert_eq!(desk.book().await, book);
}

#[tokio::test]
async fn the_factor_of_a_contract_comes_from_the_positions() {
    let desk = Desk::new("factor", &["F1"]).await;
    let row = |multiplier| PositionRow {
        account: account("F1"),
        instrument_token: InstrumentId(INSTRUMENT.into()),
        tradingsymbol: "TEST".into(),
        product: ProductCode::Mis,
        net_qty: 0,
        average_price: None,
        multiplier,
        day_pnl: None,
        ltp: None,
        prev_close: None,
        ltp_at: None,
        expiry: None,
    };
    take_positions(&desk.ctx, &account("F1"), &[row(Some(dec!(1000)))]);
    take_positions(&desk.ctx, &account("F1"), &[row(None)]);
    desk.sent(75).await;
    desk.snapshot("F1").await;
    let book = desk.book().await;
    assert_eq!(book.held[0].multiplier, dec!(1000));
    assert_eq!(desk.orders_of("F1")[0].state, OrderState::Filled);
}
