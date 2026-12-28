//! What the fake says on its stream, read as it arrives and not by the client.

mod common;

use std::time::Duration;

use common::*;
use futures_util::{SinkExt, StreamExt};
use reqwest::Upgraded;
use rust_decimal_macros::dec;
use serde_json::Value;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tradinx_cirrus::{CirrusError, OrderData};
use tradinx_core::{AccountId, InstrumentId, OrderState, Product, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeCirrus};

const LONGEST: Duration = Duration::from_secs(10);

struct Line(WebSocketStream<Upgraded>);

impl Line {
    async fn open(fake: &FakeCirrus) -> Line {
        let request = by_hand().get(fake.url().join("v1/stream").unwrap());
        let request = request
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
        let line = request.send().await.unwrap().upgrade().await.unwrap();
        Line(WebSocketStream::from_raw_socket(line, Role::Client, None).await)
    }

    async fn logged_in(fake: &FakeCirrus, token: &str) -> Line {
        let mut line = Line::open(fake).await;
        line.say(&format!(r#"{{"type":"auth","token":"{token}"}}"#))
            .await;
        line
    }

    async fn say(&mut self, text: &str) {
        self.0.send(Message::text(text)).await.unwrap();
    }

    /// The next text, or the code it was closed with.
    async fn next(&mut self) -> Result<String, u16> {
        let next = timeout(LONGEST, self.0.next()).await;
        match next.expect("a frame in time").unwrap().unwrap() {
            Message::Text(text) => Ok(text.to_string()),
            Message::Close(frame) => Err(frame.unwrap().code.into()),
            other => panic!("{other:?}"),
        }
    }

    async fn message(&mut self) -> Value {
        serde_json::from_str(&self.next().await.unwrap()).unwrap()
    }

    /// The messages of one set of snapshots, without the first and the last.
    async fn snapshots(&mut self) -> Vec<Value> {
        assert_eq!(self.message().await["type"], "hello");
        let mut all = Vec::new();
        loop {
            let message = self.message().await;
            if message["type"] == "snapshot_done" {
                return all;
            }
            all.push(message);
        }
    }
}

fn lead_trades(fake: &FakeCirrus, side: Side, units: i64, price: rust_decimal::Decimal) {
    fake.lead_fill("L1", INSTRUMENT, Product::Mis, side, units, price);
}

/// The row of the one order F1 has.
async fn row(fake: &FakeCirrus, tag: &str) -> OrderData {
    let account = AccountId("F1".into());
    let found = client(fake.url()).order(&token(), &account, tag).await;
    found.unwrap().expect("the order")
}

/// An open order of F1. Its tag.
async fn open_order(fake: &FakeCirrus, units: i64) -> String {
    fake.script(Behaviour::RestUnfilled);
    let entry = [entry("F1", units, dec!(103.35))];
    let placed = client(fake.url()).place(&token(), "key", &entry).await;
    placed.unwrap().remove(0).order_tag.unwrap()
}

/// 8 bought at 99.95 and at 100.15, and the price is 100.05: no profit at all,
/// but not in doubles.
#[tokio::test]
async fn money_comes_as_doubles_with_their_remainders() {
    let fake = fake().await;
    fake.move_price(INSTRUMENT, dec!(100.05));
    for price in [dec!(99.95), dec!(100.15)] {
        lead_trades(&fake, Side::Buy, 8, price);
    }

    let mut line = Line::logged_in(&fake, TOKEN).await;

    // As text, since reading it as a double would hide what is sent.
    let positions = loop {
        let text = line.next().await.unwrap();
        if text.contains(r#""kind":"positions""#) {
            break text;
        }
    };
    for sent in [
        r#""day_pnl":-1.1368683772161603e-13"#,
        r#""ltp":100.05000305175781"#,
        r#""prev_close":103.3499984741211"#,
        r#""net_qty":16"#,
    ] {
        assert!(positions.contains(sent), "{sent} is not in {positions}");
    }
}

#[tokio::test]
async fn a_moved_price_is_only_told_to_who_asked() {
    let fake = fake().await;
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    let mut asked = Line::logged_in(&fake, TOKEN).await;
    let mut other = Line::logged_in(&fake, TOKEN).await;
    asked.snapshots().await;
    other.snapshots().await;
    asked
        .say(r#"{"type":"subscribe","topics":["live_pnl"]}"#)
        .await;
    assert_eq!(asked.message().await["type"], "subscribed");

    fake.move_price(INSTRUMENT, dec!(102));
    lead_trades(&fake, Side::Sell, 75, dec!(102));

    let moved = asked.message().await;
    assert_eq!(moved["type"], "portfolio");
    assert_eq!(moved["kind"], "positions");
    assert_eq!(moved["data"][0]["day_pnl"], 150.0);
    assert_eq!(other.message().await["type"], "order_update");
}

#[tokio::test]
async fn the_time_of_the_broker_moves_with_every_change() {
    let fake = fake().await;
    let now = chrono::Utc::now();
    fake.use_clock(move || now);
    let tag = open_order(&fake, 150).await;
    let mut times = vec![row(&fake, &tag).await.broker_updated_at];
    fake.fill(&tag, 75);
    times.push(row(&fake, &tag).await.broker_updated_at);
    fake.reject(&tag);
    times.push(row(&fake, &tag).await.broker_updated_at);

    assert_eq!(row(&fake, &tag).await.broker_updated_at, times[2]);
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]), "{times:?}");
}

#[tokio::test]
async fn data_of_an_earlier_day_is_missing_with_its_kind() {
    let fake = fake().await;
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    let stale = FakeAccount {
        stale_kind: Some("positions"),
        ..FakeAccount::ready("L1")
    };
    fake.add_account(USER, stale);

    let all = Line::logged_in(&fake, TOKEN).await.snapshots().await;

    let own = all.iter().filter(|one| one["account"] == "L1");
    let mut own: Vec<_> = own
        .map(|one| (&one["type"], &one["kind"], &one["code"]))
        .map(|(name, kind, code)| format!("{name} {kind} {code}").replace('"', ""))
        .collect();
    own.sort();
    assert_eq!(own, ["missing positions stale", "snapshot orders null"]);
}

#[tokio::test]
async fn the_kinds_come_in_any_order() {
    let fake = fake().await;
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..6 {
        let all = Line::logged_in(&fake, TOKEN).await.snapshots().await;
        assert_eq!(all.len(), 3);
        let place = |kind: &str| {
            all.iter()
                .position(|one| one["account"] == "L1" && one["kind"] == kind)
        };
        seen.insert(place("orders") < place("positions"));
    }
    assert_eq!(seen.len(), 2);
}

#[tokio::test]
async fn an_order_can_split_after_a_part_has_filled() {
    let fake = fake().await;
    let tag = open_order(&fake, 300).await;
    fake.fill(&tag, 225);

    let second = fake.split(&tag, 150);

    let (first, second) = (row(&fake, &tag).await, row(&fake, &second).await);
    assert_eq!((first.quantity, first.filled_qty), (150, 150));
    assert_eq!((second.quantity, second.filled_qty), (150, 75));
    assert_eq!(first.state, OrderState::Filled);
    assert_eq!(second.state, OrderState::PartiallyFilled);
    assert_eq!(fake.position("F1", INSTRUMENT, Product::Mis), 225);
}

#[tokio::test]
async fn the_id_of_a_split_order_cancels_its_open_parts() {
    let fake = fake().await;
    let tag = open_order(&fake, 300).await;
    let placed = row(&fake, &tag).await.order_id.unwrap();
    let second = fake.split(&tag, 150);
    fake.fill(&tag, 150);
    let (account, instrument) = (AccountId("F1".into()), InstrumentId(INSTRUMENT.into()));

    let cirrus = client(fake.url());
    let token = token();
    let cancelled = cirrus.cancel(&token, &account, &instrument, &placed, 300);
    cancelled.await.unwrap();

    assert_eq!(row(&fake, &tag).await.state, OrderState::Filled);
    assert_eq!(row(&fake, &second).await.state, OrderState::Cancelled);
}

#[tokio::test]
async fn a_revoked_token_ends_its_streams_only() {
    let fake = fake().await;
    fake.add_token(USER, "token-a2");
    let mut first = Line::logged_in(&fake, TOKEN).await;
    let mut second = Line::logged_in(&fake, "token-a2").await;
    first.snapshots().await;
    second.snapshots().await;

    fake.revoke_token(TOKEN);
    lead_trades(&fake, Side::Buy, 75, dec!(100));

    assert_eq!(first.next().await, Err(4001));
    assert_eq!(second.message().await["type"], "order_update");
}

#[tokio::test]
async fn a_stream_without_a_login_is_closed_after_5_seconds() {
    let fake = fake().await;
    let mut line = Line::open(&fake).await;
    // Everything waits, so the clock moves to the next end.
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    assert_eq!(line.next().await, Err(4002));
    assert!(start.elapsed() > Duration::from_millis(4_900));
}

/// Cirrus can tell an old position after a fill. It reads the broker again when
/// it is asked to, and tells the result even when nothing is new.
#[tokio::test]
async fn a_refresh_reads_the_positions_again() {
    let fake = fake().await;
    let mut line = Line::logged_in(&fake, TOKEN).await;
    line.snapshots().await;
    fake.lag_positions("L1");
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    assert_eq!(line.message().await["type"], "order_update");
    assert_eq!(fake.position_rows("L1"), "[]");

    let cirrus = client(fake.url());
    for _ in 0..2 {
        let asked = cirrus.refresh(&token(), &AccountId("L1".into())).await;
        asked.unwrap();
        let told = line.message().await;
        assert_eq!(
            (&told["type"], &told["account"]),
            (&"portfolio".into(), &"L1".into())
        );
        assert_eq!(told["data"][0]["net_qty"], 75);
    }

    fake.script(Behaviour::LoseRefresh { times: 1 });
    lead_trades(&fake, Side::Sell, 75, dec!(100));
    let asked = cirrus.refresh(&token(), &AccountId("L1".into())).await;
    asked.unwrap();
    assert!(fake.position_rows("L1").contains("\"net_qty\":75"));
}

#[tokio::test]
async fn a_refresh_is_only_for_own_accounts_that_can_trade() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    let refresh = |name: &str| {
        let account = AccountId(name.into());
        let cirrus = cirrus.clone();
        async move { cirrus.refresh(&token(), &account).await }
    };
    let unknown = refused(refresh("NOBODY").await.unwrap_err());
    assert_eq!(unknown, (404, "account_not_found".into()));
    fake.add_account(
        USER,
        FakeAccount {
            status: "login_required",
            ..FakeAccount::ready("L1")
        },
    );
    let nothing = refresh("L1").await;
    assert!(matches!(nothing, Err(CirrusError::NoAnswer(_))));
    let sent = fake.requests().pop().unwrap();
    assert_eq!(
        (sent.path.as_str(), sent.idempotency_key),
        ("/v1/portfolio/refresh", None)
    );
    assert_eq!(sent.query.as_deref(), Some("account=L1"));
}

/// A price that moves tells the units again as Cirrus knows them, which can be
/// from before the last fill.
#[tokio::test]
async fn a_move_of_the_price_tells_old_units_again() {
    let fake = fake().await;
    let mut line = Line::logged_in(&fake, TOKEN).await;
    line.snapshots().await;
    line.say(r#"{"type":"subscribe","topics":["live_pnl"]}"#)
        .await;
    assert_eq!(line.message().await["type"], "subscribed");
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    assert_eq!(line.message().await["type"], "order_update");
    assert_eq!(line.message().await["type"], "portfolio");
    fake.lag_positions("L1");
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    assert_eq!(line.message().await["type"], "order_update");

    fake.move_price(INSTRUMENT, dec!(120));

    let told = line.message().await;
    assert_eq!(told["type"], "portfolio");
    assert_eq!(
        (&told["account"], &told["data"][0]["net_qty"]),
        (&"L1".into(), &75.into())
    );
    assert_eq!(fake.position("L1", INSTRUMENT, Product::Mis), 150);
}

/// As after a transfer, or when the broker settles a position itself.
#[tokio::test]
async fn a_position_can_change_without_an_order() {
    let fake = fake().await;
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    let mut line = Line::logged_in(&fake, TOKEN).await;
    line.snapshots().await;

    fake.change_position("L1", INSTRUMENT, Product::Mis, -50);

    let told = line.message().await;
    assert_eq!(told["type"], "portfolio");
    assert_eq!(told["data"][0]["net_qty"], 25);
    assert_eq!(fake.position("L1", INSTRUMENT, Product::Mis), 25);
    assert_eq!(fake.orders().len(), 1);
}

#[tokio::test]
async fn a_position_row_has_the_close_and_the_last_day_of_its_contract() {
    let fake = fake().await;
    fake.change_instrument(INSTRUMENT, |found| found.expiry = Some("2027-01-28".into()));
    lead_trades(&fake, Side::Buy, 75, dec!(100));
    fake.change_instrument(INSTRUMENT, |found| found.prev_close = dec!(90));

    let rows: Value = serde_json::from_str(&fake.position_rows("L1")).unwrap();

    assert_eq!(rows[0]["expiry"], "2027-01-28");
    assert_eq!(rows[0]["prev_close"], 90.0);
}
