//! An exit that the broker has rejected is tried once more by itself.

use std::time::Duration;

use chrono::TimeDelta;
use tradinx::alerts::AlertKind;
use tradinx::clock::Clock;
use tradinx_core::{Copy, CopyState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::buy_backs::with_a_spread;
use crate::room::*;

const REJECT: Behaviour = Behaviour::RefuseSlice {
    reason: "broker_rejected",
};

async fn until_flat(room: &Room, name: &str) {
    let is_flat = async {
        while room.desk.held(name).await != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    in_time(is_flat).await;
}

fn told(room: &mut Room) -> Vec<AlertKind> {
    room.desk.told().into_iter().map(|(_, kind)| kind).collect()
}

#[tokio::test]
async fn it_is_told_at_once_and_sold_five_seconds_later() {
    let mut room = Room::holding("again_later", &["F1"], 75).await;
    room.fake().script(REJECT);
    let began = room.desk.ctx.clock.now();

    let first: Copy = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    until_flat(&room, "F1").await;

    let news = room.desk.notices.try_recv().unwrap().alert;
    assert_eq!(news.kind, AlertKind::ExitNeeded);
    let text = news.text;
    assert!(text.contains("One more try follows by itself"), "{text}");
    assert!(told(&mut room).is_empty());
    assert!(room.alerts().await.is_empty());
    let sells = room.sells("F1");
    assert_eq!((sells.len(), room.sold("F1")), (1, 75));
    let took = sells[0].created_at - began;
    assert!(took >= TimeDelta::seconds(5), "{took}");
    assert_eq!(room.exits().len(), 2);
}

#[tokio::test]
async fn there_is_no_third_try() {
    let room = Room::holding("again_twice", &["F1"], 75).await;
    room.fake().script(REJECT);
    room.fake().script(REJECT);

    room.sell("2", 75).await;
    let is_asked_again = async {
        while room.exits().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    in_time(is_asked_again).await;
    room.follow_to_the_end().await;
    room.follow_for(10).await;

    assert_eq!((room.exits().len(), room.sold("F1")), (2, 0));
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitNeeded]);
    // Nobody is told to wait for another one.
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("The exit did not go through"), "{text}");
    assert_eq!(room.desk.held("F1").await, 75);
    // The next exit of the lead has a second one of its own.
    assert!(room.open_exits().await.is_empty());
}

/// The broker took the order first.
#[tokio::test]
async fn an_order_that_is_rejected_later_is_followed_by_another() {
    let room = Room::holding("again_accepted", &["F1"], 75).await;
    room.fake().script(Behaviour::RestUnfilled);
    room.after(1, |fake| {
        let orders = fake.orders().into_iter();
        let resting = orders.filter(|order| order.side == Side::Sell && order.filled == 0);
        resting.for_each(|order| fake.reject(&order.order_tag));
    });

    let first = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    until_flat(&room, "F1").await;

    assert_eq!(room.sold("F1"), 75);
    assert!(room.alerts().await.is_empty());
}

/// Nothing is left for it, so it does not sell what the user has bought since.
#[tokio::test]
async fn units_that_went_by_then_are_not_sold_again() {
    let room = Room::holding("again_gone", &["F1"], 75).await;
    room.fake().script(REJECT);
    let held = room.hold_after_next_exit();
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.run(&copies).await;
    held.reached().await;
    let mut next = room.desk.lead("3", Side::Buy, 75).await;
    next.extend(room.desk.lead("4", Side::Sell, 75).await);
    room.run(&next).await;
    held.let_go();
    room.follow_for(10).await;

    assert_eq!(room.desk.held("F1").await, 0);
    assert_eq!(room.position("F1"), 0);
}

/// The five seconds never pass here, so it can only be that the other one has ended.
#[tokio::test]
async fn it_goes_as_soon_as_the_other_exits_have_ended() {
    let (mut room, copies) = with_a_spread("again_beside").await;
    room.change_clock(|clock| {
        let (now, steady) = (clock.clone(), clock.clone());
        let pause = move |time| {
            let clock = clock.clone();
            async move {
                match time == Duration::from_secs(5) {
                    true => std::future::pending().await,
                    false => clock.pause(time).await,
                }
            }
        };
        Clock::new(move || now.now(), move || steady.steady(), pause)
    });
    room.tell().await;
    room.fake().script(REJECT);

    room.run(&copies).await;
    let is_asked_again = async {
        while room.exits().len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    in_time(is_asked_again).await;

    assert_eq!(asked_units(&room.exits()), [50, 75, 50]);
}
