//! Exits without an answer whose order nobody has seen when the account is found
//! empty. The order may rest at the broker and sell what the user buys next.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, Setup, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::found_gone::told_as_unclear;
use crate::lost::FORGOTTEN;
use crate::room::*;
use crate::still_open::{found_empty, heard, old_order, refuse_cancels, resting, sold_by_hand};
use crate::world::USER;

/// F1 holds 150. Nobody answers the exit of 75, and its order rests. The user
/// sells the 150, and the next exit finds the account empty.
async fn unseen(name: &str) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 150).await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::RestUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    sold_by_hand(&room, 150).await;
    let exit = room.sell("3", 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.desk.held("F1").await, 0);
    (room, lost)
}

pub async fn is_told(room: &Room) {
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("may still sell units"), "{text}");
    assert!(text.contains("in account F1"), "{text}");
    assert!(text.contains("broker's app"), "{text}");
}

/// The user has sold with another app. A sale without one could be the lost exit.
#[tokio::test]
async fn an_unseen_order_is_told_until_its_exit_is_settled() {
    let (room, lost) = unseen("unseen_settled").await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    is_told(&room).await;
    room.follow_for(3).await;
    is_told(&room).await;

    room.fake().name_other_app("other");
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&lost.id).await;

    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
    assert!(room.alerts().await.is_empty());
}

/// Nothing that is bought, copied and exited meanwhile ends the alert.
#[tokio::test]
async fn an_unseen_order_is_told_while_the_position_goes_on() {
    let (room, _) = unseen("unseen_goes_on").await;
    room.desk.pass(10).await;
    let bought = room.desk.lead("4", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
    is_told(&room).await;
    room.desk.pass(10).await;
    // Cirrus knows that the old order covers this one.
    let exit = room.sell("5", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    is_told(&room).await;
}

/// The user buys again, and the old order sells that. Once it shows up, it is
/// told what it did.
#[tokio::test]
async fn an_unseen_order_that_fills_is_told_as_too_much() {
    let (room, lost) = unseen("unseen_filled").await;
    room.by_hand("F1", Side::Buy, 75);
    refuse_cancels(&room);
    room.fake().show_orders();
    heard(&room).await;
    // From now on it is known what can still fill.
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");

    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;

    assert_eq!(room.desk.copy(&lost.id).await.filled_units, 75);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
}

/// An exit with an answer has no order that nobody knows.
#[tokio::test]
async fn an_answered_exit_leaves_no_alert_behind() {
    let room = Room::holding("unseen_answered", &["F1"], 75).await;
    sold_by_hand(&room, 75).await;

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert!(room.alerts().await.is_empty());
}

/// Nobody hears of it any more. It may have sold what was bought since, so the
/// user is told to compare.
#[tokio::test]
async fn an_unseen_order_of_yesterday_may_have_closed_what_is_held() {
    let (mut room, lost) = unseen("unseen_yesterday").await;
    room.desk.pass(10).await;
    let bought = room.desk.lead("4", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    // It is 23:30 in India.
    room.desk.pass(13 * 3600 - 60).await;
    room.follow().await;
    is_told(&room).await;

    room.desk.told();

    room.desk.pass(3600).await;
    room.follow().await;

    let told = [(lost.id, AlertKind::ExitedTooMuch)];
    assert_eq!(room.desk.told(), told);
    told_as_unclear(&room, 75).await;
    assert_eq!(room.desk.held("F1").await, 75, "the book stays");
    let alerts = room.alerts().await;
    room.desk.pass(60).await;
    room.follow_for(3).await;
    assert_eq!((room.alerts().await, room.desk.told()), (alerts, vec![]));
}

#[tokio::test]
async fn an_unseen_order_of_yesterday_is_over_when_nothing_is_held() {
    let (room, _) = unseen("unseen_flat").await;
    room.desk.pass(14 * 3600).await;
    room.follow().await;
    assert_eq!(room.alert_kinds().await, []);
}

/// An entry is on its way when the setup is turned off and deleted. Then its units
/// are held, and no exit will ever come for them.
async fn held_without_a_setup(room: &Room) {
    let gate = Gate::new();
    let bought = room.desk.lead("9", Side::Buy, 75).await;
    room.fake().script(Behaviour::HoldRequest(gate.clone()));
    tokio::join!(room.run(&bought), async {
        gate.reached().await;
        let off = |setup: &mut Setup| setup.state = SetupState::Off;
        room.desk.change_setup(off).await;
        let setup = room.desk.setup().await;
        let delete = room.desk.world.db.delete_setup(USER, &setup, true);
        delete.await.unwrap();
        gate.open();
    });
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
}

#[tokio::test]
async fn no_next_exit_is_named_for_units_that_nobody_will_exit() {
    let (unseen, _) = unseen("unseen_deleted").await;
    let (heard, _) = resting("unheard_deleted").await;
    sold_by_hand(&heard, 150).await;
    found_empty(&heard).await;
    for room in [unseen, heard] {
        room.desk.pass(10).await;
        held_without_a_setup(&room).await;
        room.desk.pass(14 * 3600).await;

        room.follow().await;

        let text = room.text_of(AlertKind::ExitedTooMuch).await;
        assert!(
            text.contains(" 75 units of I1 in account F1 may have"),
            "{text}"
        );
        assert!(!text.contains("next exit"), "{text}");
    }
}
