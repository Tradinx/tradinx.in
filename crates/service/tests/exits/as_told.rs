//! The user does what an alert says, while the service goes on. Units of their
//! own must still be there afterwards.

use tradinx::alerts::AlertKind;
use tradinx_core::Side;

use crate::open_after_all::{goes_on, settled, shows_up, REFUSED};
use crate::room::*;
use crate::still_open::{old_order, refuse_cancels};

const HELD_BACK: &str = "75 units of I1 in account F1 are still to be exited, and an order of an \
                         earlier exit that is still open at the broker can close them. Cancel it \
                         in your broker's app. The units are then exited by themselves, so do not \
                         exit them as well.";

/// F1 holds 75 of the user's own. The exit of 75 copied ones has waited for the
/// open order of an earlier exit until it gave up.
async fn held_back(name: &str) -> Room {
    let (room, _) = settled(name, 150, Some(REFUSED)).await;
    refuse_cancels(&room);
    shows_up(&room).await;
    room.sell("3", 75).await;
    assert_eq!(room.text_of(AlertKind::ExitNeeded).await, HELD_BACK);
    room
}

/// The service exits the units as soon as the order is over. If the user did it
/// too, their own would be gone.
#[tokio::test]
async fn units_are_exited_once_when_the_user_cancels_the_order_that_holds_them_back() {
    let room = held_back("as_told_cancels").await;

    room.fake().reject(&old_order(&room).order_tag);
    goes_on(&room, 10).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (150, 75));
    assert!(room.alerts().await.is_empty());
}

/// Once the account copies no more, nothing exits them.
#[tokio::test]
async fn units_that_were_held_back_are_not_said_to_be_exited_after_a_stop() {
    let room = held_back("as_told_stops").await;

    room.desk.change_setup(crate::owed::stop).await;
    room.desk.lead("4", Side::Buy, 75).await;

    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("nothing exits them now"), "{text}");
    assert!(!text.contains("exited by themselves"), "{text}");
}
