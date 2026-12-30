//! Fills that become known while the code is busy with something else. The feed
//! puts them in memory first and counts them after that, so in between they are
//! known and not counted.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tradinx::alerts::AlertKind;
use tradinx::clock::Clock;
use tradinx::run::Ctx;
use tradinx_cirrus::OrderData;
use tradinx_core::{Copy, CopyState, OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeCirrus, Gate, Settlement};

use crate::desk::*;
use crate::endings::trades_options;
use crate::lost::FORGOTTEN;
use crate::open_after_all::lose;
use crate::room::*;
use crate::settled::answered_with_a_tag;
use crate::still_open::refuse_cancels;

/// More often than the clock is read before the next request has left.
const LOOKS: u32 = 9;

/// The tag of the first order that an exit has placed.
fn first_exit(fake: &FakeCirrus) -> Option<String> {
    let orders = fake.orders().into_iter();
    let mut exits = orders.filter(|row| row.app.is_some() && row.side == Side::Sell);
    exits.next().map(|row| row.order_tag)
}

fn exits_sent(fake: &FakeCirrus) -> usize {
    let requests = fake.requests().into_iter();
    let exits = requests.filter(|row| row.path == "/v1/positions/exit");
    exits.count()
}

/// The looks at the clock are counted from the first pause of this length after
/// so many requests.
type Begin = (Duration, usize);

/// The rest of the first exit order fills in the middle of the work. The code
/// reads the clock at many places, and a fill can arrive at each of them.
struct Moment {
    ctx: Mutex<Option<Ctx>>,
    fake: Arc<FakeCirrus>,
    begin: Begin,
    look: u32,
    /// 0 while they are not counted.
    looks_left: AtomicU32,
    has_begun: AtomicBool,
    /// How many exits had left by then.
    sent_by_then: AtomicUsize,
    fill: fn(&FakeCirrus, &str),
}

impl Moment {
    fn paused(&self, time: Duration) {
        let is_it = self.begin == (time, exits_sent(&self.fake));
        if !is_it || self.has_begun.swap(true, Ordering::SeqCst) {
            return;
        }
        self.make_known();
        self.looks_left.store(self.look, Ordering::SeqCst);
    }

    fn looked(&self) {
        let left = self.looks_left.load(Ordering::SeqCst);
        self.looks_left
            .store(left.saturating_sub(1), Ordering::SeqCst);
        if left != 1 {
            return;
        }
        let sent = exits_sent(&self.fake);
        self.sent_by_then.store(sent, Ordering::SeqCst);
        (self.fill)(&self.fake, &first_exit(&self.fake).unwrap());
        self.make_known();
    }

    fn make_known(&self) {
        let ctx = self.ctx.lock().unwrap().clone().unwrap();
        make_known(&ctx, &self.fake, "F1");
    }
}

/// `fill` happens when the clock is read for the `look`th time since `begin`.
/// Otherwise the feed brings nothing.
async fn fill_at(
    room: &mut Room,
    (begin, look): (Begin, u32),
    fill: fn(&FakeCirrus, &str),
) -> Arc<Moment> {
    let moment = Arc::new(Moment {
        ctx: Mutex::default(),
        fake: room.desk.world.fake.clone(),
        begin,
        look,
        looks_left: AtomicU32::new(0),
        has_begun: AtomicBool::new(false),
        sent_by_then: AtomicUsize::new(0),
        fill,
    });
    let (looks, pauses) = (moment.clone(), moment.clone());
    room.change_clock(|clock| {
        let (now, steady) = (clock.clone(), clock.clone());
        Clock::new(
            move || {
                looks.looked();
                now.now()
            },
            move || steady.steady(),
            move |time| {
                pauses.paused(time);
                let clock = clock.clone();
                async move { clock.pause(time).await }
            },
        )
    });
    *moment.ctx.lock().unwrap() = Some(room.desk.ctx.clone());
    room.tell().await;
    room.silence_feed();
    moment
}

/// The exit of 150 fills in two parts, and the second one becomes known while
/// the first one is counted.
#[tokio::test]
async fn a_fill_that_arrives_while_another_is_counted_is_not_sold_again() {
    for look in 1..=LOOKS {
        let mut room = Room::holding(&format!("counting_{look}"), &["F1"], 300).await;
        room.fake().script(Behaviour::FillPart(75));
        let between_looks = Duration::from_millis(250);
        fill_at(&mut room, ((between_looks, 1), look), |fake, tag| {
            fake.fill(tag, 75);
        })
        .await;

        let exit = room.sell("2", 150).await.remove(0);

        let sent = asked_units(&room.exits());
        assert_eq!((sent, room.sold("F1")), (vec![150], 150), "look {look}");
        assert_eq!(end(&exit), (CopyState::Copied, 150, 150), "look {look}");
        assert_eq!(room.desk.held("F1").await, 150, "look {look}");
    }
}

/// The first order of the exit was cancelled with one of its two lots filled.
/// Then the broker says that all of it has filled, while the next try is made
/// ready.
#[tokio::test]
async fn a_fill_that_arrives_before_the_next_try_is_not_sold_again() {
    let mut in_time = Vec::new();
    for look in 1..=LOOKS {
        let mut room = Room::holding(&format!("next_try_{look}"), &["F1"], 300).await;
        room.fake().script(Behaviour::FillPart(75));
        let fill: fn(&FakeCirrus, &str) = FakeCirrus::fill_after_cancel;
        let moment = fill_at(&mut room, ((Duration::ZERO, 1), look), fill).await;

        let exit = room.sell("2", 150).await.remove(0);

        // The one after it had left already, or nothing was looked at any more.
        if moment.sent_by_then.load(Ordering::SeqCst) != 1 {
            continue;
        }
        in_time.push(exit.tries.len());
        let sent = asked_units(&room.exits());
        assert_eq!((sent, room.sold("F1")), (vec![150], 150), "look {look}");
        assert_eq!(end(&exit), (CopyState::Copied, 150, 150), "look {look}");
        assert_eq!(room.desk.held("F1").await, 150, "look {look}");
    }
    // Until the next try is saved there is only one. Later ones find it saved.
    assert_eq!(in_time.first(), Some(&1), "{in_time:?}");
    assert_eq!(in_time.last(), Some(&2), "{in_time:?}");
}

/// The lead sells twice. The first order of the first exit fills after all once
/// the second one has closed the rest. So nothing is left for the second exit.
#[tokio::test]
async fn a_fill_that_arrives_at_the_end_is_not_sold_by_the_next_exit() {
    let mut in_time = 0;
    for look in 1..=2 * LOOKS {
        let mut room = Room::holding(&format!("at_the_end_{look}"), &["F1"], 300).await;
        room.fake().script(Behaviour::FillPart(75));
        let fill: fn(&FakeCirrus, &str) = FakeCirrus::fill_after_cancel;
        let moment = fill_at(&mut room, ((Duration::ZERO, 1), look), fill).await;
        let first = room.desk.lead("2", Side::Sell, 150).await;
        let second = room.desk.lead("3", Side::Sell, 75).await;

        room.run(&[first, second].concat()).await;

        if moment.sent_by_then.load(Ordering::SeqCst) != 2 {
            continue;
        }
        in_time += 1;
        let sent = asked_units(&room.exits());
        assert_eq!((sent, room.sold("F1")), (vec![150, 75], 225), "look {look}");
        assert_eq!(room.desk.held("F1").await, 75, "look {look}");
    }
    assert!(in_time > 0, "none of them came in time");
}

/// The market is closed, so there is no next try. While that is looked up the cancelled
/// order fills after all. So nothing is left to be exited by hand.
#[tokio::test]
async fn a_fill_that_arrives_when_an_exit_fails_is_not_told_as_open() {
    let mut room = Room::holding("failing", &["F1"], 300).await;
    trades_options(&room);
    // 16:30 in India.
    room.desk.jump(6 * 60 * 60).await;
    let (gate, fake) = (Gate::new(), room.desk.world.fake.clone());
    let (held, is_held) = (gate.clone(), AtomicBool::new(false));
    room.desk.on_pause(move || {
        let is_cancelled = cancelled_tag(&fake).is_some();
        if is_cancelled && !is_held.swap(true, Ordering::SeqCst) {
            fake.script(Behaviour::HoldRead(held.clone()));
        }
        async {}
    });
    room.tell().await;
    room.fake().script(Behaviour::FillPart(75));

    let (exits, ()) = tokio::join!(room.sell("2", 150), async {
        gate.reached().await;
        let tag = cancelled_tag(room.fake()).unwrap();
        room.fake().fill_after_cancel(&tag);
        make_known(&room.desk.ctx, room.fake(), "F1");
        gate.open();
    });

    assert_eq!(end(&exits[0]), (CopyState::Copied, 150, 150));
    assert_eq!(room.exits().len(), 1);
    assert!(room.alerts().await.is_empty());
}

fn cancelled_tag(fake: &FakeCirrus) -> Option<String> {
    let mut orders = fake.orders().into_iter();
    let cancelled = orders.find(|order| order.state == OrderState::Cancelled);
    cancelled.map(|order| order.order_tag)
}

/// The same while the second exit waits for an answer. Its request never arrived,
/// so sending it again would sell what the first one has closed by now.
#[tokio::test]
async fn a_request_is_not_repeated_for_units_that_are_closed_by_now() {
    let mut room = Room::holding("repeated", &["F1"], 300).await;
    room.fake().script(Behaviour::FillPart(75));
    let before_the_repeat = Duration::from_secs(1);
    let fill: fn(&FakeCirrus, &str) = FakeCirrus::fill_after_cancel;
    fill_at(&mut room, ((before_the_repeat, 3), 1), fill).await;
    room.sell("2", 150).await;
    let code = "broker_outcome_unknown";
    let is_lost = Behaviour::RefuseTimes { code, times: 1 };
    room.fake().script(is_lost);

    let second = room.sell("3", 75).await.remove(0);

    assert_eq!(asked_units(&room.exits()), [150, 75, 75]);
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (225, 75));
    assert_eq!(end(&second), (CopyState::Unknown, 75, 0));
}

/// The same, once the next try has filled too. Nothing can undo that, so the
/// user is told how many units were too many, once and all of them together.
#[tokio::test]
async fn units_beyond_those_of_the_exit_are_told_and_leave_the_book() {
    let room = Room::holding("beyond", &["F1"], 300).await;
    room.fake().script(Behaviour::FillPart(75));
    let exit = room.sell("2", 150).await.remove(0);
    assert_eq!(asked_units(&room.exits()), [150, 75]);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150));
    let tag = first_exit(room.fake()).unwrap();
    let rows = room.desk.rows("F1").await.into_iter();
    let row = rows.into_iter().find(|row| row.order_tag == tag).unwrap();

    for (filled, too_many) in [(100, 25), (150, 75), (150, 75)] {
        let row = OrderData {
            filled_qty: filled,
            ..row.clone()
        };
        room.desk.update("F1", row).await;

        let exit = room.desk.copy(&exit.id).await;
        assert_eq!(
            end(&exit),
            (CopyState::Copied, 150, 150 + too_many),
            "what has filled is never hidden"
        );
        assert_eq!(room.desk.held("F1").await, 150 - too_many);
        let text = room.text_of(AlertKind::ExitedTooMuch).await;
        let units = format!("{too_many} units of I1 in account F1");
        assert!(text.contains(&units), "{text}");
    }
}

/// An exit was settled as never placed, although Cirrus had said the tag of its
/// order. The next one was refused once, and before it is sent again the order
/// is seen open.
#[tokio::test]
async fn an_order_that_is_seen_open_before_the_next_try_holds_it_back() {
    let mut in_time = 0;
    for look in 1..=LOOKS {
        let (room, lost, tag) = answered_with_a_tag(&format!("seen_open_{look}")).await;
        room.fake().settle(&tag, Settlement::Resting);
        room.fake().leave_out_order(&tag);
        in_time += u32::from(is_held_back_at(look, room, &lost).await);
    }
    assert!(in_time > 2, "{in_time} came in time");
}

/// The same when nobody knows yet which exit has placed it.
#[tokio::test]
async fn an_order_that_belongs_to_no_exit_yet_holds_back_the_next_try() {
    let mut in_time = 0;
    for look in 1..=2 * LOOKS {
        let room = Room::holding(&format!("unknown_open_{look}"), &["F1"], 150).await;
        room.by_hand("F1", Side::Buy, 75);
        room.tell().await;
        room.desk.pass(10).await;
        let lost = lose(&room, "2", 75).await;
        in_time += u32::from(is_held_back_at(look, room, &lost).await);
    }
    assert!(in_time > 2, "{in_time} came in time");
}

/// The order of `lost` is seen at this look before the second try of the exit
/// after it. False when that try had left by then.
async fn is_held_back_at(look: u32, mut room: Room, lost: &Copy) -> bool {
    let (code, times) = ("rate_limited", 1);
    room.fake().script(Behaviour::RefuseTimes { code, times });
    room.desk.pass(FORGOTTEN).await;
    // The one after the refusal.
    let refused = room.exits().len() + 1;
    let begin = (Duration::from_secs(2), refused);
    let show: fn(&FakeCirrus, &str) = |fake, _| fake.show_orders();
    let moment = fill_at(&mut room, (begin, look), show).await;
    refuse_cancels(&room);

    room.follow_until_known(&lost.id).await;
    room.ends_by_itself(&format!("{}:next", lost.id)).await;

    if moment.sent_by_then.load(Ordering::SeqCst) != refused {
        return false;
    }
    let sent = (room.exits().len(), room.sold("F1"));
    assert_eq!(sent, (refused, 0), "look {look}");
    true
}
