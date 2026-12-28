//! Exits while the service stops.

use tradinx::run::Gate;
use tradinx_core::{CopyState, Side};

use crate::room::Room;

/// The next start sends it.
#[tokio::test]
async fn no_exit_leaves_once_the_sends_are_closed() {
    let mut room = Room::holding("gate_closed", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.desk.parts.gate.close_sends();

    let left = room.run(&copies).await;

    let is_open = matches!(left[0].state, CopyState::Pending | CopyState::Sent);
    assert!(is_open, "{:?}", left[0].state);
    assert_eq!((room.exits().len(), room.position("F1")), (0, 75));
    assert!(room.alerts().await.is_empty());

    room.desk.parts.gate = Gate::default();
    room.restart();
    room.tell().await;
    room.follow_to_the_end().await;
    let exit = room.desk.copy(&copies[0].id).await;
    assert_eq!(exit.state, CopyState::Copied);
    assert_eq!((room.exits().len(), room.position("F1")), (1, 0));
}
