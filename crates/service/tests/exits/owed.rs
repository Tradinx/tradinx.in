//! Copied units that the lead does not hold any more: an exit is on its way, or
//! an open alert names all of them.

use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_core::{
    CopyState, FollowerState, LeadOrder, OrderState, Setup, SetupState, Side, SkipReason,
};
use tradinx_fake_cirrus::{Behaviour, Gate, Settlement};

use crate::desk::*;
use crate::endings::a_third;
use crate::room::*;

pub fn stop(setup: &mut Setup) {
    setup.followers[0].state = FollowerState::Stopped;
}

/// The lead sells all 150. The lost entry fills when so many seconds of the
/// exit for the first 75 have passed.
fn fills_after(room: &Room, tag: &str, seconds: i64) {
    let tag = tag.to_string();
    room.after(seconds, move |fake| fake.settle(&tag, Settlement::Filled));
}

/// Nobody knows how the exit of 75 ended, and 75 more are held by then.
#[tokio::test]
async fn an_unknown_exit_names_all_units_that_are_owed() {
    let (room, tag) = with_a_lost_entry("owed_unknown").await;
    room.fake().script(Behaviour::PlaceUnseen);
    fills_after(&room, &tag, 5);

    let exit = room.sell("3", 150).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Unknown, 75, 0));
    assert_eq!(room.desk.held("F1").await, 150);
    assert!(room.open_exits().await.is_empty(), "no new exit at once");
    // Those of the exit may be sold, and the others are not.
    for kind in [AlertKind::UnknownResult, AlertKind::ExitNeeded] {
        let text = room.text_of(kind).await;
        assert!(text.contains("75 units of I1 in account F1"), "{text}");
    }

    room.fake().show_orders();
    room.tell().await;
    room.follow_until_known(&exit.id).await;
    // It was saved with what was found, so it runs without another call.
    let next = format!("{}:next", exit.id);
    let ends = async {
        while room.desk.copy(&next).await.state != CopyState::Copied {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    in_time(ends).await;
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    assert_eq!(room.sold("F1"), 150);
    assert!(room.alerts().await.is_empty());
}

/// The next exit takes them too. Nobody knows its end, so there is one alert
/// that they may be sold, and none that they are not.
#[tokio::test]
async fn units_of_a_failed_exit_are_needed_until_they_are_sold() {
    let room = Room::holding("needed_until", &["F1"], 150).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.sell("2", 75).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitNeeded]);

    room.fake().script(Behaviour::PlaceUnseen);
    let exit = room.sell("3", 75).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Unknown, 150, 0));
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains(" 150 units of I1 in account F1"), "{text}");

    room.fake().show_orders();
    room.tell().await;
    room.follow_until_known(&exit.id).await;
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn a_failed_exit_names_all_units_that_are_owed() {
    let (room, tag) = with_a_lost_entry("owed_failed").await;
    let code = "exit_already_working";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 9 });
    fills_after(&room, &tag, 5);

    let exit = room.sell("3", 150).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    assert!(room.open_exits().await.is_empty(), "no new exit");
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("150 units of I1 in account F1"), "{text}");
}

/// The late units fill while the exit rests, and then the user stops the
/// follower: no other exit follows.
#[tokio::test]
async fn late_units_of_a_follower_that_stopped_are_told() {
    let cases = [("late_stopped", false), ("late_off", true)];
    for (name, is_off) in cases {
        let (room, tag) = with_a_lost_entry(name).await;
        let gate = Gate::new();
        room.fake().script(Behaviour::HoldAnswer(gate.clone()));
        let copies = room.desk.lead("3", Side::Sell, 150).await;
        room.desk.renew_lease().await;
        let running = run_copies(&room.desk.ctx, &copies);
        gate.reached().await;
        room.fake().settle(&tag, Settlement::Filled);
        room.tell().await;
        room.desk
            .change_setup(|setup| match is_off {
                true => setup.state = SetupState::Off,
                false => stop(setup),
            })
            .await;
        gate.open();

        let exit = in_time(running).await.remove(0);

        assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
        assert_eq!(room.desk.held("F1").await, 75);
        let text = room.text_of(AlertKind::LateFillNotExited).await;
        assert!(text.contains("75 units of I1 in account F1"), "{text}");
    }
}

/// The follower is stopped before the exit was sent, so the units stay.
#[tokio::test]
async fn units_of_a_dropped_exit_are_told() {
    let room = Room::holding("dropped", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.desk.change_setup(stop).await;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::FollowerStopped));
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
}

/// The lead sells 75, and the follower is stopped before that is worked out.
async fn sold_and_stopped(room: &Room, number: &str) {
    let copies = room.desk.lead(number, Side::Sell, 75).await;
    room.desk.change_setup(stop).await;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Skipped, 0, 0));
    assert_eq!(exit.reason, Some(SkipReason::FollowerStopped));
}

/// The follower keeps what the lead still holds.
#[tokio::test]
async fn a_dropped_exit_names_what_the_lead_has_closed() {
    let room = Room::holding("dropped_part", &["F1"], 150).await;
    sold_and_stopped(&room, "2").await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
    assert_eq!(room.alerts().await.len(), 1);
    assert!(room.exits().is_empty());
}

/// The second one would take the units of the first as well, so nothing is told
/// before that one is dropped too.
#[tokio::test]
async fn exits_that_are_dropped_one_after_the_other_name_all_units() {
    let room = Room::holding("dropped_twice", &["F1"], 225).await;
    let first = room.desk.lead("2", Side::Sell, 75).await;
    let second = room.desk.lead("3", Side::Sell, 75).await;
    room.desk.change_setup(stop).await;
    room.run(&first).await;
    assert!(room.alerts().await.is_empty());
    room.run(&second).await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 150 units of I1 in account F1"), "{text}");
}

/// A third of the 75 is less than a lot, and one lot is due all the same.
#[tokio::test]
async fn a_dropped_exit_names_the_one_lot_that_is_due() {
    let room = Room::with("dropped_lot", a_third()).await;
    room.open(450).await;
    sold_and_stopped(&room, "2").await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
}

/// The same for an exit that Cirrus refuses.
#[tokio::test]
async fn a_failed_exit_names_the_one_lot_that_is_due() {
    let room = Room::with("failed_lot", a_third()).await;
    room.open(450).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
}

#[tokio::test]
async fn a_dropped_exit_names_what_was_owed_before_as_well() {
    let room = Room::holding("dropped_more", &["F1"], 225).await;
    let code = "exit_already_working";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 9 });
    let failed = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&failed), (CopyState::Rejected, 75, 0));
    sold_and_stopped(&room, "3").await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 150 units of I1 in account F1"), "{text}");
    assert_eq!(room.sold("F1"), 0);
}

/// Flat says nothing about the login.
#[tokio::test]
async fn a_flat_position_does_not_end_the_need_for_a_login() {
    let room = Room::holding("login_flat", &["F1"], 75).await;
    let small = |number, side| LeadOrder {
        key: key(SMALL),
        lot_size: 50,
        ..lead_order(number, side, 50)
    };
    let copies = room.desk.step(&small("2", Side::Buy)).await.copies;
    room.desk.send(&copies).await;
    room.tell().await;
    room.desk.pass(10).await;
    let code = "broker_login_required";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.sell("3", 75).await;
    let code = "already_flat";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });

    let copies = room.desk.step(&small("4", Side::Sell)).await.copies;
    let exit = room.run(&copies).await.remove(0);

    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    let text = room.text_of(AlertKind::LoginNeeded).await;
    assert!(text.contains("new login"), "{text}");

    // Taken by the broker, so the login works again.
    let more = room.desk.lead("5", Side::Buy, 75).await;
    room.run(&more).await;
    room.tell().await;
    room.sell("6", 75).await;
    assert!(room.alerts().await.is_empty());
}

/// An entry and an exit of the same position are both not known.
#[tokio::test]
async fn an_alert_stays_until_its_last_copy_is_known() {
    let (room, tag) = with_a_lost_entry("two_unknown").await;
    room.fake().script(Behaviour::PlaceUnseen);
    let exit = room.sell("3", 150).await.remove(0);
    assert_eq!(exit.state, CopyState::Unknown);
    let both = room.text_of(AlertKind::UnknownResult).await;

    room.fake().settle(&tag, Settlement::Rejected);
    room.tell().await;

    let left = room.text_of(AlertKind::UnknownResult).await;
    assert!(both.len() > left.len(), "{both} / {left}");
    assert!(left.contains("the exit of 75 units"), "{left}");

    room.fake().show_orders();
    room.tell().await;
    room.follow_until_known(&exit.id).await;
    assert!(room.alerts().await.is_empty());
}

/// What was told about units of the follower ends with those units.
#[tokio::test]
async fn alerts_about_units_close_when_none_is_held() {
    let (room, tag) = with_a_lost_entry("none_held").await;
    room.desk.change_setup(stop).await;
    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;
    room.text_of(AlertKind::LateFillNotExited).await;
    let go_on = |setup: &mut Setup| setup.followers[0].state = FollowerState::On;
    room.desk.change_setup(go_on).await;

    room.sell("3", 150).await;

    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

/// Cirrus closed the position and could not remove a stop on it.
#[tokio::test]
async fn a_stop_that_is_left_is_told_once_and_holds_nothing_up() {
    let mut room = Room::holding("stop_left", &["F1"], 75).await;
    room.fake().script(Behaviour::LeaveProtection);

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(
        (end(&exit), room.exits().len()),
        ((CopyState::Copied, 75, 75), 1)
    );
    assert_eq!(room.desk.told(), [(exit.id, AlertKind::ProtectionLeft)]);
    let text = room.text_of(AlertKind::ProtectionLeft).await;
    for part in ["I1", "F1", "could open a new position", "Cirrus or"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

/// The first try was cancelled and the second refused. The broker says only
/// then that the first had filled. More is held, which must stay.
#[tokio::test]
async fn nothing_is_tried_when_the_rest_fills_during_the_wait() {
    let room = Room::holding("filled_in_wait", &["F1"], 150).await;
    room.fake().script(Behaviour::RestUnfilled);
    // Only an exit takes this, and not the cancel before it.
    let reason = "static_ip_unavailable";
    room.after(9, move |fake| {
        fake.script(Behaviour::RefuseSlice { reason })
    });
    room.after(12, |fake| {
        let mut sells = fake.orders().into_iter();
        let first = sells.find(|row| row.side == Side::Sell).unwrap();
        fake.fill_after_cancel(&first.order_tag);
    });

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!((exit.attempt, exit.tries.len()), (1, 2));
    assert_eq!(attempts(&room.exits()), ["x0", "x1"]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
}

/// The lead was short once, and nobody knew what became of that entry. It sells
/// while the exit of a later purchase waits for its second try, so less is left
/// to exit. The rest in the account is the user's own.
#[tokio::test]
async fn a_try_never_asks_for_more_than_is_still_held() {
    for (name, held, asked) in [("cap_less", 150, vec![150, 75]), ("cap_none", 75, vec![75])] {
        let room = Room::new(name, &["F1"]).await;
        let state = OrderState::Submitted;
        room.fake().script(Behaviour::UnknownSlice { state });
        let short = room.desk.lead("1", Side::Sell, 75).await;
        room.desk.send(&short).await;
        room.desk.follow_for(61).await;
        let tag = room.desk.orders_of("F1")[0].order_tag.clone();
        let copies = room.desk.lead("2", Side::Buy, 75).await;
        room.run(&copies).await;
        let copies = room.desk.lead("3", Side::Buy, held).await;
        room.run(&copies).await;
        room.by_hand("F1", Side::Buy, 75);
        room.tell().await;
        assert_eq!(room.desk.held("F1").await, held);
        let code = "stale_quote";
        room.fake()
            .script(Behaviour::RefuseTimes { code, times: 1 });
        room.after(1, move |fake| fake.settle(&tag, Settlement::Filled));

        let exit = room.sell("4", held).await.remove(0);

        assert_eq!(asked_units(&room.exits()), asked);
        assert_eq!(exit.tries.len(), asked.len(), "none without units");
        assert_eq!(exit.reason, Some(SkipReason::ClosedBefore));
        assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 75));
    }
}
