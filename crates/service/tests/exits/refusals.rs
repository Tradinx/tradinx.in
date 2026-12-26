//! Clear refusals, and orders that rest.

use std::time::Duration;

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::desk::*;
use crate::room::*;

const ALL_SIX: [&str; 6] = ["x0", "x1", "x2", "x3", "x4", "x5"];

#[tokio::test]
async fn clear_refusals_are_tried_5_times() {
    let mut room = Room::holding("five_times", &["F1"], 150).await;
    let code = "exit_already_working";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 9 });
    let began = room.desk.ctx.clock.steady();

    let exit = room.sell("2", 150).await.remove(0);

    let requests = room.exits();
    assert_eq!(attempts(&requests), ALL_SIX);
    let took = room.desk.ctx.clock.steady() - began;
    assert_eq!(took, Duration::from_secs(2 + 5 + 10 + 15 + 20));
    assert_eq!(end(&exit), (CopyState::Rejected, 150, 0));
    assert_eq!(exit.attempt, 5);
    // Still held and owed, and no new round begins.
    assert_eq!(room.desk.held("F1").await, 150);
    assert!(room.open_exits().await.is_empty());
    let told = [(exit.id.clone(), AlertKind::ExitNeeded)];
    assert_eq!(room.desk.told(), told);
    let alert = room.alerts().await.remove(0).alert;
    assert_eq!(alert.copy_id.as_deref(), Some(exit.id.as_str()));
    assert!(alert.text.contains("150 units of I1 in account F1"));
}

/// The usual first wait is 2 seconds.
#[tokio::test]
async fn a_longer_wait_that_cirrus_asks_for_is_respected() {
    let room = Room::holding("long_wait", &["F1"], 75).await;
    let wait = Duration::from_secs(20);
    room.fake().script(Behaviour::AskToWait { wait, times: 1 });
    let began = room.desk.ctx.clock.steady();
    let exit = room.sell("2", 75).await.remove(0);
    // The order is seen a moment after it.
    let took = room.desk.ctx.clock.steady() - began;
    assert_eq!(took.as_secs(), wait.as_secs(), "{took:?}");
    assert_eq!(attempts(&room.exits()), ["x0", "x1"]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}

#[tokio::test]
async fn an_exit_goes_through_after_a_refusal() {
    let codes = [
        "rate_limited",
        "stale_quote",
        "service_unavailable",
        "exit_already_working",
        "trigger_busy",
    ];
    let room = Room::holding("again", &["F1"], 75 * 5).await;
    for (place, code) in codes.into_iter().enumerate() {
        room.fake()
            .script(Behaviour::RefuseTimes { code, times: 1 });
        let number = (place + 2).to_string();
        let exit = room.sell(&number, 75).await.remove(0);
        assert_eq!(exit.state, CopyState::Copied, "{code}");
        let requests = room.exits();
        assert_eq!(attempts(&requests[place * 2..]), ["x0", "x1"], "{code}");
    }
    assert_eq!(room.position("F1"), 0);
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn what_the_user_must_solve_is_not_tried_again() {
    let codes = [
        ("invalid_request", None),
        ("partial_lot_position", None),
        ("broker_login_required", Some(AlertKind::LoginNeeded)),
    ];
    for (code, login) in codes {
        let room = Room::holding(code, &["F1"], 75).await;
        room.fake()
            .script(Behaviour::RefuseTimes { code, times: 1 });
        let exit = room.sell("2", 75).await.remove(0);
        assert_eq!(exit.state, CopyState::Rejected, "{code}");
        assert_eq!(room.exits().len(), 1, "{code}");
        let kinds: Vec<_> = login.into_iter().chain([AlertKind::ExitNeeded]).collect();
        assert_eq!(room.alert_kinds().await, kinds);
        assert_eq!(room.desk.held("F1").await, 75);
    }
}

/// The next close of the lead takes what is owed, and the alert ends.
#[tokio::test]
async fn units_of_a_failed_exit_go_with_the_next_one() {
    let room = Room::holding("owed", &["F1"], 225).await;
    let code = "broker_login_required";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.sell("2", 75).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.sell("3", 75).await;
    let kinds = room.alert_kinds().await;
    assert_eq!(kinds, [AlertKind::LoginNeeded, AlertKind::ExitNeeded]);

    let exit = room.sell("4", 75).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Copied, 225, 225));
    assert!(room.alerts().await.is_empty());
    assert_eq!(room.desk.held("F1").await, 0);
}

fn in_slices(room: &Room) {
    room.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
}

/// One slice is refused and the other two fill.
#[tokio::test]
async fn refused_slices_follow_the_same_rule() {
    let room = Room::holding("slices", &["F1"], 225).await;
    in_slices(&room);
    let reason = "static_ip_unavailable";
    room.fake().script(Behaviour::RefuseSlice { reason });

    let exit = room.sell("2", 225).await.remove(0);

    let requests = room.exits();
    assert_eq!(asked_units(&requests), [225, 75]);
    assert_eq!(attempts(&requests), ["x0", "x1"]);
    assert_eq!(end(&exit), (CopyState::Copied, 225, 225));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

#[tokio::test]
async fn a_refused_slice_can_need_a_login() {
    let room = Room::holding("slice_login", &["F1"], 150).await;
    in_slices(&room);
    let reason = "no_session";
    room.fake().script(Behaviour::RefuseSlice { reason });
    let exit = room.sell("2", 150).await.remove(0);
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 150, 75));
    assert_eq!(room.exits().len(), 1);
    room.text_of(AlertKind::LoginNeeded).await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("75 units of I1"), "{text}");
    assert_eq!(room.desk.held("F1").await, 75);
}

#[tokio::test]
async fn an_exit_resting_10_seconds_is_cancelled_and_sent_again() {
    let room = Room::holding("resting", &["F1"], 150).await;
    room.fake().script(Behaviour::FillPart(75));
    let began = room.desk.ctx.clock.steady();

    let exit = room.sell("2", 150).await.remove(0);

    let took = (room.desk.ctx.clock.steady() - began).as_secs();
    assert!((10..13).contains(&took), "{took}");
    let requests = room.exits();
    assert_eq!(asked_units(&requests), [150, 75]);
    assert_eq!(attempts(&requests), ["x0", "x1"]);
    assert_eq!(room.desk.cancels(), 1);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

/// The user holds more of the same than was copied. That must not be sold with
/// the rest.
#[tokio::test]
async fn the_next_try_asks_only_for_the_rest() {
    let room = Room::holding("only_rest", &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 150);
    room.tell().await;
    room.fake().script(Behaviour::FillPart(75));
    let exit = room.sell("2", 150).await.remove(0);
    assert_eq!(asked_units(&room.exits()), [150, 75]);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150));
    assert_eq!(room.position("F1"), 150);
}

/// The order fills while the cancel is on its way.
#[tokio::test]
async fn an_exit_that_fills_during_the_cancel_is_not_sent_again() {
    let room = Room::holding("crossing", &["F1"], 75).await;
    room.fake().script(Behaviour::RestUnfilled);
    let reason = "broker_rejected";
    room.fake().script(Behaviour::RefuseCancel { reason });
    room.after(11, |fake| {
        let orders = fake.orders();
        let open = orders.iter().find(|row| row.state == OrderState::Open);
        fake.fill(&open.unwrap().order_tag, 75);
    });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.exits().len(), room.position("F1")), (1, 0));
}

#[tokio::test]
async fn an_exit_that_never_fills_is_given_up() {
    let room = Room::holding("never", &["F1"], 75).await;
    for _ in 0..9 {
        room.fake().script(Behaviour::RestUnfilled);
    }
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(attempts(&room.exits()), ALL_SIX);
    assert_eq!(room.desk.cancels(), 6, "none is left at the broker");
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    let alert = room.alerts().await.remove(0).alert;
    assert_eq!(alert.kind, AlertKind::ExitNeeded);
    assert!(alert.text.contains("did not fill"), "{}", alert.text);
}

/// The broker takes the order and refuses it a little later.
#[tokio::test]
async fn an_order_that_the_broker_rejects_is_told_at_once() {
    let room = Room::holding("rejected", &["F1"], 75).await;
    room.fake().script(Behaviour::RestUnfilled);
    room.after(2, |fake| {
        let tag = fake.orders().last().unwrap().order_tag.clone();
        fake.reject(&tag);
    });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    assert_eq!(room.exits().len(), 1);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitNeeded]);
}

/// The token is refused once by mistake. A new one is only fetched when it is
/// refused again.
#[tokio::test]
async fn a_refused_token_is_used_once_more() {
    let room = Room::holding("token", &["F1"], 75).await;
    let code = "unauthorized";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(exit.state, CopyState::Copied);
    let requests = room.exits();
    assert_eq!(attempts(&requests), ["x0", "x0"]);
    assert_eq!(requests[0].authorization, requests[1].authorization);
}

#[tokio::test]
async fn a_user_who_ended_the_access_is_told() {
    let room = Room::holding("no_access", &["F1"], 75).await;
    room.fake().disconnect(crate::world::USER);
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    let kinds = [AlertKind::AccessRemoved, AlertKind::ExitNeeded];
    assert_eq!(room.alert_kinds().await, kinds);
}
