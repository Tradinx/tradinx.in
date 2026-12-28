//! What a stop has left open, and what the lead did meanwhile.

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;
use crate::world::USER;

/// First what is open already, then what is new, and each once.
#[tokio::test]
async fn fills_of_the_time_without_the_service() {
    let (house, service) = House::holding("without", &["F1", "F2"], 150).await;
    service.kill();
    house.lead(Side::Sell, 75);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.world.time.pass(65);

    let _next = house.start().await;

    for follower in ["F1", "F2"] {
        house.until_held(follower, 75).await;
        let exits = house.exits(follower).await;
        assert_eq!(exits.len(), 1, "{exits:#?}");
        let entry = house.entries(follower).await.remove(1);
        let why = (entry.state, entry.reason);
        assert_eq!(why, (CopyState::Skipped, Some(SkipReason::TooLate)));
        assert_eq!(house.orders_of(follower).len(), 2);
    }
}

/// The same set of snapshots again and again makes nothing new.
#[tokio::test]
async fn starting_again_changes_nothing() {
    let (house, mut service) = House::holding("nothing_new", &["F1", "F2"], 150).await;
    house.lead(Side::Sell, 75);
    for follower in ["F1", "F2"] {
        house.until_held(follower, 75).await;
    }
    let before = (house.book().await, house.sends(), house.copies("F1").await);
    for _ in 0..3 {
        service.stop().await;
        let sets = house.fake().snapshot_sets();
        service = house.start().await;
        in_charge(&service).await;
        house
            .until("there is no stream", || async {
                house.fake().snapshot_sets() > sets
            })
            .await;
        house.new_stream().await;
        house.pass(5).await;
    }
    let after = (house.book().await, house.sends(), house.copies("F1").await);
    assert_eq!(after, before);
    house.caught_up().await;
}

/// The setup is off, so nothing asks for the user but the open exit.
#[tokio::test]
async fn an_exit_of_a_user_without_a_setup_that_is_on() {
    let (house, service) = House::holding("is_off", &["F1"], 75).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Sell, 75);
    gate.reached().await;
    service.kill();
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let _next = house.start().await;
    house.world.time.pass(LEASE);
    gate.open();
    house
        .pass_until("the exit is not over", || async {
            house.open_copies().await.is_empty() && house.held("F1").await == 0
        })
        .await;
    assert_eq!(house.position("F1"), 0);
}

/// Not even the setup is there any more.
#[tokio::test]
async fn an_exit_of_a_user_without_a_setup() {
    let (house, service) = House::holding("deleted", &["F1"], 75).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Sell, 75);
    gate.reached().await;
    service.kill();
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let setup = house.setup().await;
    let delete = house.store().delete_setup(USER, &setup, true);
    delete.await.unwrap();
    assert!(house.store().users().await.unwrap().is_empty());
    let _next = house.start().await;
    house.world.time.pass(LEASE);
    gate.open();
    house
        .pass_until("the exit is not over", || async {
            house.open_copies().await.is_empty() && house.held("F1").await == 0
        })
        .await;
    assert_eq!(house.position("F1"), 0);
}

/// An exit that was never begun has nobody who works on it when the login is
/// gone at the start.
#[tokio::test]
async fn an_exit_that_was_open_when_the_access_was_taken_back() {
    let (house, service) = House::holding("no_access", &["F1"], 150).await;
    let _gate = house.exit_behind_an_exit().await;
    service.kill();
    house.fake().script(Behaviour::RevokeAccess);

    let _next = house.start().await;
    house.world.time.pass(LEASE);
    let alert = house.until_alert(AlertKind::AccessRemoved).await.alert;

    assert!(alert.text.contains("150 units"), "{}", alert.text);
    assert_eq!(house.setup().await.state, SetupState::Off);
    house
        .pass_until("the second exit is still open", || async {
            let open = house.open_copies().await;
            open.iter().all(|copy| copy.state != CopyState::Pending)
        })
        .await;
    assert_eq!((house.held("F1").await, house.position("F1")), (150, 150));
}

/// Nobody knows yet what has filled meanwhile, and who can trade.
#[tokio::test]
async fn nothing_is_decided_before_the_first_set_is_complete() {
    let (house, service) = House::on("first_set", &["F1"]).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    house.lead(Side::Buy, 75);
    gate.reached().await;
    house
        .until("the fill was not saved", || async {
            house.open_copies().await.len() == 1
        })
        .await;
    service.kill();
    let sets = house.fake().snapshot_sets();
    house.fake().script(Behaviour::NoSnapshotDone);
    let _next = house.start().await;
    house.world.time.pass(LEASE);
    house
        .until("there is no stream", || async {
            house.fake().snapshot_sets() > sets
        })
        .await;
    house.pass(5).await;
    assert_eq!(house.open_copies().await[0].state, CopyState::Pending);
    assert_eq!(house.sends(), 0);

    let done = serde_json::json!({ "type": "snapshot_done" }).to_string();
    house.fake().send_message(USER, &done);

    house.until_held("F1", 75).await;
    assert_eq!(house.sends(), 1);
}

/// The first of two exits was sent and has filled. The set of snapshots does not
/// have the orders of its account, so neither is run before they were read.
#[tokio::test]
async fn no_exit_runs_before_the_orders_of_its_account_are_known() {
    let (house, service) = House::holding("no_orders", &["F1"], 150).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Sell, 75);
    house
        .until("the answer was not saved", || async {
            let open = house.open_copies().await;
            let last = open.iter().filter_map(|copy| copy.tries.last());
            last.into_iter().any(|last| last.is_answered)
        })
        .await;
    let sold = house.orders_of("F1").pop().unwrap().order_tag;
    house.lead(Side::Sell, 75);
    house
        .until("the second exit is not saved", || async {
            house.open_copies().await.len() == 2
        })
        .await;
    service.kill();
    house.fake().fill(&sold, 75);
    house.change_account("F1", |row| row.stale_kind = Some("orders"));
    let refuse = Behaviour::RefuseOrderBooks {
        code: "service_unavailable",
        times: u32::MAX,
    };
    house.fake().script(refuse);
    let before = house.sends();
    let _next = house.start().await;
    house.world.time.pass(LEASE);
    // Cirrus knows nothing of them, however often it is asked.
    let asked = || house.requests_to("GET", "/v1/portfolio/orders").len();
    let first = asked();
    house
        .pass_until("the orders are not asked for", || async {
            asked() >= first + 4
        })
        .await;
    assert_eq!(house.sends(), before);
    assert_eq!(house.held("F1").await, 150);

    house.fake().clear_script();
    house
        .pass_until("the exits are not over", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!((house.held("F1").await, house.position("F1")), (0, 0));
    assert_eq!(house.sends(), before + 1);
}

/// F1 holds nothing when its next exit comes, and the order of the exit before
/// can still fill. Then the lead and the user buy again, the setup is turned
/// off and copies into another account, and the day ends in India while the service is away.
#[tokio::test]
async fn an_open_order_is_told_after_midnight_without_a_setup_that_is_on() {
    let (house, service) = House::holding("midnight", &["F1"], 150).await;
    for _ in 0..400 {
        let reason = "broker_rejected";
        house.fake().script(Behaviour::RefuseCancel { reason });
    }
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit is not given up", || async {
            let exits = house.exits("F1").await;
            exits.iter().any(|copy| copy.state == CopyState::Unknown)
        })
        .await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);
    house.pass(10).await;
    house.lead(Side::Sell, 75);
    house
        .pass_until("the units are not written off", || async {
            house.held("F1").await == 0
        })
        .await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.until_alert(AlertKind::UnknownResult).await;
    service.kill();
    house
        .change_setup(|setup| {
            setup.state = SetupState::Off;
            setup.followers[0].account = account("F9");
        })
        .await;
    // It is about 10:30 in India.
    house.world.time.pass(14 * 3600);

    let _next = house.start().await;

    house.until_alert(AlertKind::ExitedTooMuch).await;
    let alerts = house.store().open_alerts(USER).await.unwrap();
    let kinds: Vec<AlertKind> = alerts.iter().map(|row| row.alert.kind).collect();
    assert!(!kinds.contains(&AlertKind::UnknownResult), "{kinds:?}");
    assert_eq!(house.held("F1").await, 75);
}
