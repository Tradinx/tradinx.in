//! What the unit tests of exits share.

use tradinx_core::{
    AccountId, Copy, CopyKind, CopyState, ExitTry, InstrumentId, PositionKey, Product, Share, Side,
};

/// An exit that sells 150 units, sent once.
pub fn exit() -> Copy {
    Copy {
        id: "C1".into(),
        setup_id: "S1".into(),
        fill_id: "f2".into(),
        lead_order_id: "o2".into(),
        follower: AccountId("F".into()),
        key: PositionKey {
            instrument: InstrumentId("I1".into()),
            product: Product::Mis,
        },
        kind: CopyKind::Exit {
            share: Share {
                parts: vec![],
                is_flat: true,
            },
        },
        side: Side::Sell,
        units: 150,
        lot_size: 75,
        state: CopyState::Sent,
        reason: None,
        message: None,
        client_tag: None,
        order_ids: vec![],
        refused: vec![],
        tries: vec![ExitTry::default()],
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: Default::default(),
        sent_at: None,
        is_written_off: false,
        still_open: Vec::new(),
        found_gone: 0,
        closed_late: 0,
        never_placed: 0,
        closed_too_many: 0,
        maybe_too_many: 0,
        known_too_many: 0,
        is_left_behind: false,
        asked_while: None,
    }
}
