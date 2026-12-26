//! Entries together with the real feed, over a real socket.

use std::time::Duration;

use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tradinx::run::entries::{take_orders, take_positions};
use tradinx::run::UserTokens;
use tradinx_cirrus::{open_feed, FeedEvent};
use tradinx_core::{Copy, CopyState};
use tradinx_fake_cirrus::{Behaviour, FakeAccount};

use crate::desk::*;
use crate::world::{OTHER_USER, USER};

/// Far longer than a message takes.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

/// Hands the feed on, as the service does, until the entry is over.
async fn follow_feed(desk: &Desk, feed: &mut Receiver<FeedEvent>, id: &str) -> Copy {
    loop {
        let event = timeout(LONGEST_WAIT, feed.recv()).await;
        match event.expect("the feed goes on").expect("an event") {
            FeedEvent::Orders { account, orders } => {
                take_orders(&desk.ctx, &account, &orders, true).await;
            }
            FeedEvent::Order { account, order } => {
                take_orders(&desk.ctx, &account, &[*order], false).await;
            }
            FeedEvent::Positions { account, rows } => {
                take_positions(&desk.ctx, &account, &rows);
            }
            _ => {}
        }
        let copy = desk.copy(id).await;
        if copy.state != CopyState::Sent {
            return copy;
        }
    }
}

#[tokio::test]
async fn an_entry_is_copied_from_the_live_feed() {
    let desk = Desk::new("live", &["F1"]).await;
    // Nothing of another user arrives here.
    desk.fake()
        .add_account(OTHER_USER, FakeAccount::ready("X1"));
    let tokens = UserTokens {
        tokens: desk.world.tokens.clone(),
        user: USER.into(),
    };
    let stop = CancellationToken::new();
    let mut feed = open_feed(desk.fake().url(), tokens, stop.clone());
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(150).await.remove(0);
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    desk.fake().fill(&tag, 75);
    desk.fake().fill(&tag, 75);

    let copy = follow_feed(&desk, &mut feed, &sent.id).await;

    assert_eq!((copy.state, copy.filled_units), (CopyState::Copied, 150));
    assert_eq!((desk.held("F1").await, desk.waiting().await), (150, 0));
    assert_eq!(desk.reads(), 0, "the feed alone told it");
    stop.cancel();
}
