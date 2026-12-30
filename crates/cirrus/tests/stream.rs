//! The live feed against the fake's stream. Real sockets need real time, so
//! the waits are short here. The starting values are checked on their own.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use rust_decimal_macros::dec;
use tokio::sync::mpsc::Receiver;
use tokio::time::{advance, pause, resume, sleep, timeout};
use tokio_util::sync::CancellationToken;
use tradinx_cirrus::{
    open_feed_heard, open_feed_with, FeedEvent, FeedTimings, Heard, Listener, NoToken, TokenSource,
};
use tradinx_core::{AccountId, OrderState, Product, Secret, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeCirrus};

/// Far longer than anything here takes.
const LONGEST: Duration = Duration::from_secs(10);
const NEW_TOKEN: &str = "token-a2";
const THIRD_TOKEN: &str = "token-a3";
const SECOND: Duration = Duration::from_millis(20);

/// One second is 20 ms here, and the silence is short in its own way.
fn timings() -> FeedTimings {
    FeedTimings {
        connect: Duration::from_secs(5),
        silence: Duration::from_secs(5),
        snapshots: Duration::from_secs(5),
        first_wait: SECOND,
        longest_wait: 30 * SECOND,
        login_wait: 3 * SECOND,
        renew_every: SECOND,
        token_every: LONGEST,
    }
}

/// The tokens of a user. `renew` gives the next one, or what it is told to.
#[derive(Clone, Default)]
struct Tokens {
    renewed: Arc<Mutex<Vec<String>>>,
    asked: Arc<Mutex<u32>>,
    answers: Arc<Mutex<Vec<Result<&'static str, NoToken>>>>,
    current: Arc<Mutex<Option<&'static str>>>,
}

impl Tokens {
    fn that_renew_with(answers: &[Result<&'static str, NoToken>]) -> Tokens {
        let tokens = Tokens::default();
        *tokens.answers.lock().unwrap() = answers.to_vec();
        tokens
    }

    fn renewed(&self) -> Vec<String> {
        self.renewed.lock().unwrap().clone()
    }

    fn asked(&self) -> u32 {
        *self.asked.lock().unwrap()
    }
}

impl TokenSource for Tokens {
    async fn token(&self) -> Result<Secret, NoToken> {
        *self.asked.lock().unwrap() += 1;
        Ok(Secret::new(self.current.lock().unwrap().unwrap_or(TOKEN)))
    }

    async fn renew(&self, refused: &Secret) -> Result<Secret, NoToken> {
        self.renewed.lock().unwrap().push(refused.expose().into());
        let answer = self.answers.lock().unwrap().remove(0);
        if let Ok(token) = answer {
            *self.current.lock().unwrap() = Some(token);
        }
        answer.map(Secret::new)
    }
}

struct Feed {
    events: Receiver<FeedEvent>,
    stop: CancellationToken,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn open(fake: &FakeCirrus, tokens: &Tokens, timings: FeedTimings) -> Feed {
    let stop = CancellationToken::new();
    Feed {
        events: open_feed_with(fake.url(), tokens.clone(), stop.clone(), timings),
        stop,
    }
}

impl Feed {
    async fn next(&mut self) -> FeedEvent {
        let event = timeout(LONGEST, self.events.recv()).await;
        event.expect("an event in time").expect("the feed goes on")
    }

    /// Everything up to and with the first event that fits.
    async fn until(&mut self, is_it: impl Fn(&FeedEvent) -> bool) -> Vec<FeedEvent> {
        let (mut seen, end) = (Vec::new(), Instant::now() + LONGEST);
        while Instant::now() < end {
            seen.push(self.next().await);
            if is_it(&seen[seen.len() - 1]) {
                return seen;
            }
        }
        panic!("it did not come: {seen:?}");
    }

    async fn ready(&mut self) -> Vec<FeedEvent> {
        self.until(|event| *event == FeedEvent::Ready).await
    }
}

async fn ready_feed() -> (FakeCirrus, Feed) {
    let fake = fake().await;
    let mut feed = open(&fake, &Tokens::default(), timings());
    feed.ready().await;
    (fake, feed)
}

/// The types of the messages a client sent on a stream.
fn types(fake: &FakeCirrus, stream: usize) -> Vec<String> {
    let sent = fake.stream_messages().into_iter();
    let sent = sent.filter(|sent| sent.stream == stream);
    sent.map(|sent| {
        let message: serde_json::Value = serde_json::from_str(&sent.text).unwrap();
        message["type"].as_str().unwrap().to_string()
    })
    .collect()
}

/// Waits until the fake has this many messages of this stream.
async fn until_sent(fake: &FakeCirrus, stream: usize, wanted: &[&str]) {
    let all = async {
        while types(fake, stream) != wanted {
            sleep(Duration::from_millis(2)).await;
        }
    };
    let done = timeout(LONGEST, all).await;
    done.unwrap_or_else(|_| panic!("{:?} is not {wanted:?}", types(fake, stream)));
}

fn buy(fake: &FakeCirrus, account: &str) -> String {
    fake.lead_fill(account, INSTRUMENT, Product::Mis, Side::Buy, 75, dec!(100))
}

fn lost(access_removed: bool) -> FeedEvent {
    FeedEvent::Lost { access_removed }
}

fn accounts(names: &[&str]) -> FeedEvent {
    let accounts = names.iter().map(|name| AccountId(name.to_string()));
    FeedEvent::Connected {
        accounts: accounts.collect(),
    }
}

/// The IDs in an event with orders.
fn order_ids(event: &FeedEvent) -> Option<(&str, Vec<&str>)> {
    match event {
        FeedEvent::Orders { account, orders } => {
            let ids = orders.iter().filter_map(|order| order.order_id.as_deref());
            Some((account.0.as_str(), ids.collect()))
        }
        _ => None,
    }
}

#[test]
fn the_starting_values_are_those_of_the_api() {
    let timings = FeedTimings::default();
    assert_eq!(timings.silence, Duration::from_secs(45));
    assert_eq!(timings.first_wait, Duration::from_secs(1));
    assert_eq!(timings.longest_wait, Duration::from_secs(30));
    assert_eq!(timings.login_wait, Duration::from_secs(3));
    assert_eq!(timings.renew_every, Duration::from_secs(60));
}

#[tokio::test]
async fn first_message_is_auth_then_live_pnl_is_requested() {
    let fake = fake().await;
    let bought = buy(&fake, "L1");
    let mut feed = open(&fake, &Tokens::default(), timings());

    let events = feed.ready().await;

    until_sent(&fake, 0, &["auth", "subscribe"]).await;
    let sent = fake.stream_messages();
    let texts: Vec<_> = sent.iter().map(|sent| sent.text.as_str()).collect();
    assert!(texts[0].contains(TOKEN));
    assert!(texts[1].contains(r#""topics":["live_pnl"]"#), "{texts:?}");
    // Nothing of the login is in the request itself.
    let request = &fake.requests()[0];
    assert_eq!(request.path, "/v1/stream");
    assert_eq!((&request.authorization, &request.query), (&None, &None));

    assert_eq!(events[0], accounts(&["F1", "L1"]));
    let mut orders: Vec<_> = events.iter().filter_map(order_ids).collect();
    orders.sort();
    assert_eq!(orders, [("F1", vec![]), ("L1", vec![bought.as_str()])]);
    let positions = events.iter().find_map(|event| match event {
        FeedEvent::Positions { account, rows } => Some((account.0.as_str(), rows)),
        _ => None,
    });
    let (account, rows) = positions.unwrap();
    assert_eq!((account, rows[0].net_qty), ("L1", 75));
}

#[tokio::test]
async fn a_change_arrives_as_an_order_and_as_positions() {
    let (fake, mut feed) = ready_feed().await;
    buy(&fake, "L1");

    let events = feed
        .until(|event| matches!(event, FeedEvent::Positions { .. }))
        .await;

    let FeedEvent::Order { account, order } = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!((account.0.as_str(), order.filled_qty), ("L1", 75));
    assert_eq!(order.state, OrderState::Filled);
    assert_eq!(order.average_price, Some(dec!(100)));
}

/// 8 bought at 99.95 and at 100.15 make -1.1368683772161603e-13 at 100.05.
#[tokio::test]
async fn a_profit_of_almost_nothing_does_not_stop_the_feed() {
    let fake = fake().await;
    fake.move_price(INSTRUMENT, dec!(100.05));
    for price in [dec!(99.95), dec!(100.15)] {
        fake.lead_fill("L1", INSTRUMENT, Product::Mis, Side::Buy, 8, price);
    }
    let mut feed = open(&fake, &Tokens::default(), timings());

    let events = feed.ready().await;

    assert!(!events.contains(&lost(false)), "{events:?}");
    let day_pnl = events.iter().find_map(|event| match event {
        FeedEvent::Positions { rows, .. } => rows[0].day_pnl,
        _ => None,
    });
    assert_eq!(day_pnl.map(|pnl| pnl.round_dp(12)), Some(dec!(0)));
}

#[tokio::test]
async fn an_average_that_cannot_be_read_is_not_known() {
    let (fake, mut feed) = ready_feed().await;
    fake.hold_updates(true);
    buy(&fake, "L1");
    let row = fake.order_row(&fake.orders()[0].order_tag);
    for (average, wanted) in [("\"?\"", None), ("99.95e-40", Some(dec!(0)))] {
        let row = row.replace(
            r#""average_price":100"#,
            &format!(r#""average_price":{average}"#),
        );
        fake.push_order("L1", &row);
        let event = feed.next().await;
        let FeedEvent::Order { order, .. } = event else {
            panic!("{event:?}");
        };
        assert_eq!((order.average_price, order.filled_qty), (wanted, 75));
    }
    // Units are never guessed.
    fake.push_order(
        "L1",
        &row.replace(r#""filled_qty":75"#, r#""filled_qty":"?""#),
    );
    assert!(matches!(feed.next().await, FeedEvent::Connected { .. }));
}

/// Money that is only shown never hides the units.
#[test]
fn a_position_is_read_without_money_that_makes_no_sense() {
    let row = r#"{"account":"L1","instrument_token":"I1","tradingsymbol":"T","product":"MIS",
        "net_qty":75,"average_price":"?","multiplier":null,"day_pnl":"-","ltp":"?",
        "prev_close":"","expiry":null}"#;
    let row: tradinx_cirrus::PositionRow = serde_json::from_str(row).unwrap();
    let money = [row.average_price, row.day_pnl, row.ltp, row.prev_close];
    assert_eq!((row.net_qty, money), (75, [None; 4]));
}

/// They come in the first set, and again when they change.
#[tokio::test]
async fn holdings_are_told() {
    let fake = fake().await;
    fake.set_holding("L1", INSTRUMENT, 150);
    let mut feed = open(&fake, &Tokens::default(), timings());
    let units = |event: &FeedEvent| match event {
        FeedEvent::Holdings { account, rows } => {
            let rows = rows.iter().map(|row| (row.quantity, row.ltp.is_some()));
            Some((account.0.clone(), rows.collect::<Vec<_>>()))
        }
        _ => None,
    };
    let first = loop {
        if let Some(found) = units(&feed.next().await) {
            break found;
        }
    };
    assert_eq!(first, ("L1".into(), vec![(150, true)]));
    feed.ready().await;

    fake.set_holding("L1", INSTRUMENT, 0);

    let event = feed.next().await;
    assert_eq!(units(&event), Some(("L1".into(), vec![])));
}

#[tokio::test]
async fn positions_come_again_when_the_price_moves() {
    let fake = fake().await;
    buy(&fake, "L1");
    let mut feed = open(&fake, &Tokens::default(), timings());
    feed.ready().await;
    until_sent(&fake, 0, &["auth", "subscribe"]).await;

    fake.move_price(INSTRUMENT, dec!(98));

    let event = feed.next().await;
    let FeedEvent::Positions { rows, .. } = event else {
        panic!("{event:?}");
    };
    assert_eq!(
        (rows[0].day_pnl, rows[0].ltp),
        (Some(dec!(-150)), Some(dec!(98)))
    );
}

#[tokio::test]
async fn an_account_without_data_is_missing_and_never_without_orders() {
    let fake = fake().await;
    fake.add_account(
        USER,
        FakeAccount {
            status: "login_required",
            ..FakeAccount::ready("L1")
        },
    );
    let mut feed = open(&fake, &Tokens::default(), timings());

    let events = feed.ready().await;

    let missing = FeedEvent::Missing {
        account: AccountId("L1".into()),
        kind: None,
        code: "no_session".into(),
    };
    assert!(events.contains(&missing));
    let orders: Vec<_> = events.iter().filter_map(order_ids).collect();
    assert_eq!(orders, [("F1", vec![])]);
}

#[tokio::test]
async fn a_gap_in_seq_asks_for_resync() {
    let (fake, mut feed) = ready_feed().await;
    fake.script(Behaviour::SkipSeq);
    let bought = buy(&fake, "L1");

    let events = feed.ready().await;

    // Not ready any more, before anything else is said.
    assert_eq!(events[0], accounts(&["F1", "L1"]));
    assert!(matches!(events[1], FeedEvent::Order { .. }));
    let orders = events.iter().filter_map(order_ids);
    assert!(orders.into_iter().any(|row| row == ("L1", vec![&bought])));
    until_sent(&fake, 0, &["auth", "subscribe", "resync"]).await;
    assert_eq!(fake.streams_opened_at().len(), 1);
}

/// The end of the set that lost a message can't be told from the end of the
/// one asked for with `resync`.
#[tokio::test]
async fn a_gap_in_the_first_snapshots_starts_over() {
    let fake = fake().await;
    fake.script(Behaviour::GapInSnapshot);
    let mut feed = open(&fake, &Tokens::default(), timings());

    let events = feed.ready().await;

    assert_eq!(events[0], accounts(&["F1", "L1"]));
    assert_eq!(events[1], lost(false));
    assert_eq!(events[2], accounts(&["F1", "L1"]));
    assert_eq!(fake.streams_opened_at().len(), 2);
}

#[tokio::test]
async fn a_frame_that_cannot_be_read_asks_for_resync_once() {
    let odd: [fn(&FakeCirrus); 2] = [
        |fake| fake.send_raw(USER, "not json"),
        |fake| fake.send_message(USER, r#"{"type":"order_update","data":7}"#),
    ];
    for send in odd {
        let (fake, mut feed) = ready_feed().await;
        send(&fake);

        let events = feed.ready().await;

        assert_eq!(events[0], accounts(&["F1", "L1"]));
        assert!(!events.contains(&lost(false)));
        until_sent(&fake, 0, &["auth", "subscribe", "resync"]).await;
    }
}

#[tokio::test]
async fn a_snapshot_that_cannot_be_read_either_ends_the_connection() {
    let (fake, mut feed) = ready_feed().await;
    fake.script(Behaviour::OddSnapshot { times: 1 });
    fake.send_raw(USER, "not json");

    let events = feed.ready().await;

    assert_eq!(events[0], accounts(&["F1", "L1"]));
    assert_eq!(events[1], lost(false));
    assert_eq!(events[2], accounts(&["F1", "L1"]));
    assert_eq!(fake.streams_opened_at().len(), 2);
}

/// Lets everything that is on its way arrive, without the clock moving.
async fn until_done(is_done: impl Fn() -> bool) {
    let end = Instant::now() + LONGEST;
    while !is_done() {
        assert!(Instant::now() < end, "it did not happen");
        tokio::task::yield_now().await;
    }
}

const MINUTE: Duration = Duration::from_secs(60);

/// The clock stands still but for `advance`, so a slow computer changes
/// nothing.
#[tokio::test]
async fn silence_of_45_seconds_reconnects() {
    let fake = fake().await;
    let silence = FeedTimings::default().silence;
    let timings = FeedTimings {
        silence,
        ..timings()
    };
    let mut feed = open(&fake, &Tokens::default(), timings);
    feed.ready().await;
    until_sent(&fake, 0, &["auth", "subscribe"]).await;
    pause();

    // Pings are enough, and the client answers them.
    for pings in 1..=4 {
        advance(silence - Duration::from_secs(1)).await;
        fake.ping_streams();
        until_done(|| fake.pongs() == pings).await;
    }
    assert_eq!(fake.streams_opened_at().len(), 1);
    assert!(feed.events.try_recv().is_err());

    advance(silence + Duration::from_secs(1)).await;
    resume();
    assert_eq!(feed.next().await, lost(false));
    feed.ready().await;
    assert_eq!(fake.streams_opened_at().len(), 2);
}

/// A server that answers pings but never sends the end of the snapshots.
#[tokio::test]
async fn a_connection_that_never_gets_ready_is_left() {
    let fake = fake().await;
    fake.script(Behaviour::NoSnapshotDone);
    let timings = FeedTimings {
        snapshots: MINUTE,
        silence: 2 * MINUTE,
        ..timings()
    };
    let mut feed = open(&fake, &Tokens::default(), timings);
    until_sent(&fake, 0, &["auth", "subscribe"]).await;
    pause();
    until_done(|| feed.events.len() == 3).await;
    advance(MINUTE + Duration::from_secs(1)).await;
    resume();

    let events = feed.ready().await;

    assert_eq!(events[3], lost(false));
    assert_eq!(fake.streams_opened_at().len(), 2);
}

#[tokio::test]
async fn reconnect_waits_1_2_4_up_to_30_seconds() {
    let fake = fake().await;
    fake.script(Behaviour::CloseStream {
        code: 1013,
        times: 7,
    });
    let mut feed = open(&fake, &Tokens::default(), timings());
    feed.ready().await;
    fake.close_streams(1001);
    feed.ready().await;

    let opened = fake.streams_opened_at();
    let waits: Vec<_> = opened.windows(2).map(|pair| pair[1] - pair[0]).collect();
    // The last one is short again, because the connection before it was ready.
    for (wait, seconds) in waits.iter().zip([1, 2, 4, 8, 16, 30, 30, 1]) {
        assert!(*wait >= seconds * SECOND, "{waits:?}");
    }
    assert_eq!(waits.len(), 8);
    assert!(waits[7] < waits[6], "{waits:?}");
}

#[tokio::test]
async fn it_reconnects_after_every_other_end() {
    let (fake, mut feed) = ready_feed().await;
    let ends: [&dyn Fn(); 6] = [
        &|| fake.close_streams(1000),
        &|| fake.close_streams(1001),
        &|| fake.close_streams(1013),
        &|| fake.close_streams(4002),
        &|| fake.script(Behaviour::DropStream),
        &|| {
            let error = r#"{"type":"error","code":"unavailable","message":"x"}"#;
            fake.send_message(USER, error);
        },
    ];
    for end in ends {
        end();
        let events = feed.ready().await;
        assert_eq!(events[0], lost(false));
        assert_eq!(events[1], accounts(&["F1", "L1"]));
    }
}

#[tokio::test]
async fn an_address_that_does_not_answer_is_lost_once_and_tried_again() {
    let (fake, mut feed) = ready_feed().await;
    fake.close().await;
    assert_eq!(feed.next().await, lost(false));
    sleep(10 * SECOND).await;
    fake.open_again().await;
    assert_eq!(feed.next().await, accounts(&["F1", "L1"]));
}

fn refuse_logins(fake: &FakeCirrus, times: u32) {
    fake.add_token(USER, NEW_TOKEN);
    fake.script(Behaviour::CloseStream { code: 4001, times });
}

/// Which streams were opened with the new token.
fn with_new_token(fake: &FakeCirrus) -> Vec<bool> {
    let sent = fake.stream_messages();
    let logins = sent.iter().filter(|sent| sent.text.contains("auth"));
    logins.map(|sent| sent.text.contains(NEW_TOKEN)).collect()
}

/// Cirrus can be wrong about a new token too.
#[tokio::test]
async fn a_new_token_that_is_refused_does_not_end_the_feed() {
    let fake = fake().await;
    refuse_logins(&fake, 3);
    let tokens = Tokens::that_renew_with(&[Ok(NEW_TOKEN)]);
    let mut feed = open(&fake, &tokens, timings());

    let events = feed.ready().await;

    assert_eq!(events[..2], [lost(false), accounts(&["F1", "L1"])]);
    // The first token twice, then the new one twice.
    assert_eq!(with_new_token(&fake), [false, false, true, true]);
    assert_eq!(tokens.renewed(), [TOKEN]);
    let opened = fake.streams_opened_at();
    assert!(opened[1] - opened[0] >= 3 * SECOND);
    assert!(opened[3] - opened[2] >= 3 * SECOND);
}

/// A token that was refused two times is not sent any more, so until then there is
/// nothing to log in with.
#[tokio::test]
async fn another_token_is_asked_for_once_a_minute_at_most() {
    let fake = fake().await;
    refuse_logins(&fake, 4);
    fake.add_token(USER, THIRD_TOKEN);
    let tokens = Tokens::that_renew_with(&[Ok(NEW_TOKEN), Ok(THIRD_TOKEN)]);
    let seldom = FeedTimings {
        renew_every: 30 * SECOND,
        ..timings()
    };

    let mut feed = open(&fake, &tokens, seldom);
    feed.ready().await;

    assert_eq!(tokens.renewed(), [TOKEN, NEW_TOKEN]);
    assert_eq!(with_new_token(&fake), [false, false, true, true, false]);
    let opened = fake.streams_opened_at();
    assert!(opened[4] - opened[2] >= 30 * SECOND);
}

/// The service could not reach Cirrus, so nothing was renewed.
#[tokio::test]
async fn a_renewal_that_failed_is_tried_again_after_the_usual_wait() {
    let fake = fake().await;
    refuse_logins(&fake, 2);
    let failed = Err(NoToken::Unavailable);
    let tokens = Tokens::that_renew_with(&[failed, Ok(NEW_TOKEN)]);
    let seldom = FeedTimings {
        renew_every: LONGEST,
        ..timings()
    };
    let mut feed = open(&fake, &tokens, seldom);
    feed.ready().await;
    assert_eq!(tokens.renewed(), [TOKEN, TOKEN]);
    assert_eq!(with_new_token(&fake), [false, false, true]);
}

#[tokio::test]
async fn one_wrong_4001_renews_nothing() {
    let (fake, mut feed) = {
        let fake = fake().await;
        let feed = open(&fake, &Tokens::that_renew_with(&[]), timings());
        (fake, feed)
    };
    feed.ready().await;
    for _ in 0..3 {
        fake.close_streams(4001);
        assert_eq!(feed.next().await, lost(false));
        feed.ready().await;
    }
}

#[tokio::test]
async fn a_new_token_goes_on() {
    let fake = fake().await;
    fake.revoke_token(TOKEN);
    fake.add_token(USER, NEW_TOKEN);
    // There is none at first. That is no reason to give up.
    let tokens = Tokens::that_renew_with(&[Err(NoToken::Unavailable), Ok(NEW_TOKEN)]);
    let mut feed = open(&fake, &tokens, timings());

    let events = feed.ready().await;

    assert_eq!(events[..2], [lost(false), accounts(&["F1", "L1"])]);
    assert_eq!(tokens.renewed(), [TOKEN, TOKEN]);
    // Asked again at each connect, unless `renew` just gave one.
    assert_eq!(tokens.asked(), 3);
}

/// As large as an answer to another call may be. The rest would only fill the
/// memory.
#[tokio::test]
async fn a_message_that_is_too_large_ends_the_connection() {
    const MIB: usize = 1024 * 1024;
    let fake = fake().await;
    let timings = FeedTimings {
        silence: 2 * LONGEST,
        ..timings()
    };
    let mut feed = open(&fake, &Tokens::default(), timings);
    feed.ready().await;
    let note = |bytes: usize| format!(r#"{{"type":"note","text":"{}"}}"#, "x".repeat(bytes));

    fake.send_message(USER, &note(3 * MIB));
    sleep(20 * SECOND).await;
    assert_eq!(fake.streams_opened_at().len(), 1);
    fake.send_message(USER, &note(4 * MIB));

    assert_eq!(feed.next().await, lost(false));
    feed.ready().await;
}

/// Cirrus closes a stream when its token ends, and counts that as a refused call.
/// Each token ends after a day, so the feed changes to the next one before.
#[tokio::test]
async fn the_feed_does_not_wait_for_the_end_of_its_token() {
    let fake = fake().await;
    let tokens = Tokens::default();
    let often = FeedTimings {
        token_every: 5 * SECOND,
        // Nothing went wrong, so there is nothing to wait for.
        first_wait: 2 * LONGEST,
        longest_wait: 2 * LONGEST,
        silence: 2 * LONGEST,
        ..timings()
    };
    let mut feed = open(&fake, &tokens, often);
    feed.ready().await;
    sleep(20 * SECOND).await;
    assert_eq!(fake.streams_opened_at().len(), 1, "the token is the same");

    fake.add_token(USER, NEW_TOKEN);
    *tokens.current.lock().unwrap() = Some(NEW_TOKEN);
    assert_eq!(feed.next().await, lost(false));
    feed.ready().await;
    fake.revoke_token(TOKEN);
    sleep(20 * SECOND).await;

    assert_eq!(with_new_token(&fake), [false, true]);
    assert_eq!(fake.refused_calls(), 0);
}

#[tokio::test]
async fn a_removed_access_ends_the_feed() {
    let fake = fake().await;
    fake.revoke_token(TOKEN);
    let tokens = Tokens::that_renew_with(&[Err(NoToken::AccessRemoved)]);
    let mut feed = open(&fake, &tokens, timings());
    assert_eq!(feed.next().await, lost(false));
    assert_eq!(feed.next().await, lost(true));
    assert_eq!(feed.events.recv().await, None);
}

#[tokio::test]
async fn unknown_message_types_are_ignored() {
    let (fake, mut feed) = ready_feed().await;
    fake.send_message(USER, r#"{"type":"news","data":{"odd":[1]}}"#);
    fake.send_message(USER, r#"{"type":"activity","data":7}"#);
    let holdings = r#"{"type":"portfolio","account":"L1","kind":"holdings","data":[7]}"#;
    fake.send_message(USER, holdings);
    let bought = buy(&fake, "L1");

    let event = feed.next().await;

    let FeedEvent::Order { order, .. } = event else {
        panic!("{event:?}");
    };
    assert_eq!(order.order_id, Some(bought));
}

/// More messages than fit in the channel, and nobody takes them for a while.
#[tokio::test]
async fn a_slow_consumer_loses_nothing() {
    let (fake, mut feed) = ready_feed().await;
    let bought: Vec<_> = (0..700).map(|_| buy(&fake, "L1")).collect();
    sleep(Duration::from_millis(100)).await;

    let mut seen = Vec::new();
    while seen.len() < bought.len() {
        match feed.next().await {
            FeedEvent::Order { order, .. } => seen.extend(order.order_id),
            FeedEvent::Positions { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(seen, bought);
}

#[tokio::test]
async fn stop_ends_it_at_once_also_while_it_waits() {
    let (fake, mut feed) = ready_feed().await;
    feed.stop.cancel();
    assert_eq!(timeout(LONGEST, feed.events.recv()).await, Ok(None));

    fake.close().await;
    let timings = FeedTimings {
        first_wait: 100 * LONGEST,
        ..timings()
    };
    let mut feed = open(&fake, &Tokens::default(), timings);
    assert_eq!(feed.next().await, lost(false));
    feed.stop.cancel();
    assert_eq!(timeout(LONGEST, feed.events.recv()).await, Ok(None));
}

/// Plain HTTP to another computer would show the token.
#[tokio::test]
async fn the_token_never_goes_to_an_unsafe_address() {
    let base = "http://cirrus.example/".parse().unwrap();
    let tokens = Tokens::default();
    let stop = CancellationToken::new();
    let mut events = open_feed_with(base, tokens.clone(), stop, timings());
    assert_eq!(events.recv().await, Some(lost(false)));
    assert_eq!(events.recv().await, None);
    assert_eq!(tokens.asked(), 0);
}

/// Also those that cannot be read, and never with the token.
#[tokio::test]
async fn whoever_listens_hears_every_message_as_it_came() {
    let fake = fake().await;
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = heard.clone();
    let listener: Listener = Arc::new(move |message: Heard| {
        kept.lock().unwrap().push(message.without_token());
    });
    let stop = CancellationToken::new();
    let tokens = Tokens::default();
    let events = open_feed_heard(fake.url(), tokens, stop.clone(), timings(), Some(listener));
    let mut feed = Feed { events, stop };
    feed.ready().await;
    let odd = format!(r#"{{ "type":"x",  "price":1.10, "note":"say {TOKEN}" }}"#);
    fake.send_raw(USER, &odd);
    fake.send_raw(USER, &format!("no JSON with {TOKEN}"));
    until_done(|| {
        heard
            .lock()
            .unwrap()
            .iter()
            .any(|text| text.starts_with("no JSON"))
    })
    .await;

    let heard = heard.lock().unwrap();
    assert!(heard[0].contains(r#""type":"hello""#), "{}", heard[0]);
    let kinds = |kind: &str| heard.iter().filter(|text| text.contains(kind)).count();
    assert!(kinds("snapshot_done") >= 1 && kinds(r#""type":"snapshot""#) >= 1);
    let odd = odd.replace(TOKEN, "***");
    assert!(heard.contains(&odd), "{heard:?}");
    assert!(heard.contains(&"no JSON with ***".to_string()));
}
