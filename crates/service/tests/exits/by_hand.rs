//! The user exits by hand what an alert names, and does not mark it as done. Then
//! an order from before shows up, and sells units of their own.

use tradinx::alerts::{AlertKind, Solved};
use tradinx_core::{Copy, CopyState, Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::endings::{begun_again, turned_on_again};
use crate::lost::FORGOTTEN;
use crate::room::*;
use crate::still_open::*;
use crate::world::USER;

const MARK: &str = "Choose \"Done\" once you have exited them. Units that you have marked as done \
                    already are not among them.";

/// F1 holds `units` copied ones and 75 of the user's own. The exit of 75 was
/// settled as never placed, its order rests unseen, and the next exit was
/// refused. Then the setup is turned off and on again.
async fn left_behind(name: &str, units: i64) -> (Room, Copy) {
    let room = Room::holding(&format!("by_hand_{name}"), &["F1"], units).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::RestUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    room.desk.pass(FORGOTTEN).await;
    let code = "invalid_request";
    let refused = Behaviour::RefuseTimes { code, times: 1 };
    room.fake().script(refused);
    room.follow_until_known(&lost.id).await;
    room.follow_to_the_end().await;
    begun_again(&room, &[(Side::Buy, units), (Side::Sell, 75)]).await;
    (room, lost)
}

/// Only that an order has sold units that an alert had named.
pub async fn only_the_sale_is_told(room: &Room, units: i64) {
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehindClosed]);
    names(room, AlertKind::LeftBehindClosed, units).await;
}

pub async fn fills(room: &Room, units: i64) {
    room.fake().fill(&old_order(room).order_tag, units);
    room.fake().show_orders();
    heard(room).await;
}

pub async fn names(room: &Room, kind: AlertKind, units: i64) -> String {
    let text = room.text_of(kind).await;
    let units = format!(" {units} units of I1 in account F1");
    assert!(format!(" {text}").contains(&units), "{text}");
    text
}

#[tokio::test]
async fn units_that_the_user_had_exited_by_hand_are_told_when_an_order_sells_others() {
    let (room, _) = left_behind("once", 75).await;
    let text = names(&room, AlertKind::LeftBehind, 75).await;
    assert!(text.ends_with(MARK), "{text}");
    assert!(!text.contains("The lead still held"), "{text}");
    sold_by_hand(&room, 75).await;

    fills(&room, 75).await;

    assert_eq!(room.position("F1"), 0);
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehindClosed]);
    let text = names(&room, AlertKind::LeftBehindClosed, 75).await;
    assert!(text.contains("has sold 75 units"), "{text}");
    assert!(text.contains("units of your own"), "{text}");

    // Neither time nor a new book nor an empty account ends it.
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    sold_by_hand(&room, 75).await;
    room.sell("4", 75).await;
    let once = [(Side::Buy, 75), (Side::Sell, 75)];
    begun_again(&room, &[once, once].concat()).await;
    room.desk.pass(24 * 3600).await;
    room.follow_for(3).await;
    names(&room, AlertKind::LeftBehindClosed, 75).await;
    is_marked_as_done(&room, AlertKind::LeftBehindClosed).await;
    room.follow_for(3).await;
    assert!(room.alerts().await.is_empty());
}

/// The lead still held 75 more of them, and the user has exited all.
#[tokio::test]
async fn what_the_lead_still_held_is_said_and_the_sale_is_told_all_the_same() {
    let (room, _) = left_behind("held", 150).await;
    let text = names(&room, AlertKind::LeftBehind, 150).await;
    assert!(text.contains("The lead still held 75 of them"), "{text}");
    sold_by_hand(&room, 150).await;

    fills(&room, 75).await;

    let text = names(&room, AlertKind::LeftBehind, 75).await;
    assert!(text.contains("The lead still held 75 of them"), "{text}");
    names(&room, AlertKind::LeftBehindClosed, 75).await;
}

/// It fills in two parts, and more than the alert has named.
#[tokio::test]
async fn units_that_an_order_sells_one_after_the_other_are_told_together() {
    let (room, _) = left_behind("parts", 75).await;
    refuse_cancels(&room);
    for (units, left) in [(25, Some(50)), (50, None)] {
        fills(&room, units).await;
        let kinds = room.alert_kinds().await;
        assert_eq!(kinds.contains(&AlertKind::LeftBehind), left.is_some());
        if let Some(left) = left {
            names(&room, AlertKind::LeftBehind, left).await;
        }
    }
    names(&room, AlertKind::LeftBehindClosed, 75).await;
    assert!(!room.alert_kinds().await.contains(&AlertKind::ExitedTooMuch));
}

/// The user has marked it as done, as it asks. So nothing names the units any
/// more, and the order has certainly sold others.
#[tokio::test]
async fn a_sale_is_told_when_the_alert_was_marked_as_done() {
    let (room, _) = left_behind("done", 75).await;
    sold_by_hand(&room, 75).await;
    is_marked_as_done(&room, AlertKind::LeftBehind).await;

    fills(&room, 75).await;

    assert_eq!(room.position("F1"), 0);
    names(&room, AlertKind::ExitedTooMuch, 75).await;
}

pub async fn is_marked_as_done(room: &Room, kind: AlertKind) {
    let done = Solved {
        kinds: vec![kind],
        account: None,
        key: None,
        setup_id: None,
        copy_id: None,
    };
    let store = &room.desk.ctx.store;
    store.solve_alerts(USER, &done).await.unwrap();
    assert!(!room.alert_kinds().await.contains(&kind));
}

/// F1 holds 75 copied units and 75 of the user's own. Nobody knew yet what became
/// of the exit when the setup was turned on again, so the alert is its own.
async fn behind_in_doubt(name: &str) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 75).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::RestUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    turned_on_again(&room, 75).await;
    let text = names(&room, AlertKind::LeftBehind, 75).await;
    assert!(text.ends_with(MARK), "{text}");
    (room, lost)
}

#[tokio::test]
async fn a_sale_of_the_exit_that_the_alert_is_about_is_told_too() {
    let (room, lost) = behind_in_doubt("by_hand_own").await;
    sold_by_hand(&room, 75).await;

    fills(&room, 75).await;
    room.follow_until_known(&lost.id).await;

    assert_eq!(room.position("F1"), 0);
    only_the_sale_is_told(&room, 75).await;
}

/// The same once the user has marked it as done.
#[tokio::test]
async fn a_sale_of_that_exit_is_told_when_its_alert_was_marked_as_done() {
    let (room, lost) = behind_in_doubt("by_hand_own_done").await;
    sold_by_hand(&room, 75).await;
    is_marked_as_done(&room, AlertKind::LeftBehind).await;

    fills(&room, 75).await;
    room.follow_until_known(&lost.id).await;

    assert_eq!(room.position("F1"), 0);
    names(&room, AlertKind::LeftBehindClosed, 75).await;
}

/// There is no next exit once the setup is deleted.
#[tokio::test]
async fn nothing_is_said_of_a_next_exit_when_the_setup_is_gone() {
    let (room, _) = left_behind("deleted", 75).await;
    is_marked_as_done(&room, AlertKind::LeftBehind).await;
    let off = |setup: &mut Setup| setup.state = SetupState::Off;
    room.desk.change_setup(off).await;
    let setup = room.desk.setup().await;
    let delete = room.desk.world.db.delete_setup(USER, &setup, true);
    delete.await.unwrap();

    fills(&room, 75).await;

    let text = names(&room, AlertKind::ExitedTooMuch, 75).await;
    assert!(!text.contains("next exit"), "{text}");
}
