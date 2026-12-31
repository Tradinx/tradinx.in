//! What the live stream says. Every open stream has a queue, and `socket`
//! writes it out.

use std::collections::HashMap;
use std::time::Instant;

use serde::Serialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::mpsc::UnboundedSender;

use crate::model::FakeAccount;
use crate::script::{take, Behaviour, Kind};
use crate::world::World;

/// The login is missing, wrong or was ended.
pub const CLOSE_NO_ACCESS: u16 = 4001;
/// There was no login in time.
pub const CLOSE_NO_LOGIN: u16 = 4002;

/// One thing that happens to an open stream.
pub enum Out {
    /// A JSON object, which still needs its number.
    Message(String),
    /// Sent as it is.
    Raw(String),
    /// A message that got lost.
    Skip,
    Ping,
    Close(u16),
    /// The line breaks.
    Drop,
}

struct Open {
    user: String,
    token: String,
    /// It asked for positions whenever the price moves.
    has_live_pnl: bool,
    queue: UnboundedSender<Out>,
}

/// A message from a client, with the number of its stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub stream: usize,
    pub text: String,
}

#[derive(Default)]
pub struct Streams {
    open: Vec<Open>,
    /// When each stream was opened.
    pub opened_at: Vec<Instant>,
    pub sent: Vec<Sent>,
    pub pongs: usize,
    /// How many sets of snapshots there were.
    pub sets: usize,
    /// True while changes are not told.
    pub is_held: bool,
    /// The last text that was told of each order, by tag, and of the positions
    /// of each account.
    told: HashMap<String, String>,
}

impl Streams {
    pub fn add(&mut self, user: &str, token: &str, queue: UnboundedSender<Out>) {
        self.open.push(Open {
            user: user.into(),
            token: token.into(),
            has_live_pnl: false,
            queue,
        });
    }

    /// The stream with this queue wants every move of the price.
    pub fn subscribe(&mut self, queue: &UnboundedSender<Out>) {
        let mut open = self.open.iter_mut();
        if let Some(open) = open.find(|open| open.queue.same_channel(queue)) {
            open.has_live_pnl = true;
        }
    }

    fn tell_some(&mut self, is_meant: impl Fn(&Open) -> bool, out: impl Fn() -> Out) {
        // One that ended does not take anything.
        self.open
            .retain(|open| !is_meant(open) || open.queue.send(out()).is_ok());
    }

    pub fn tell(&mut self, user: &str, out: impl Fn() -> Out) {
        self.tell_some(|open| open.user == user, out);
    }

    fn tell_all(&mut self, out: impl Fn() -> Out) {
        self.open.retain(|open| open.queue.send(out()).is_ok());
    }

    pub fn close_all(&mut self, code: u16) {
        self.tell_all(|| Out::Close(code));
    }

    pub fn drop_all(&mut self) {
        self.tell_all(|| Out::Drop);
    }

    pub fn skip_all(&mut self) {
        self.tell_all(|| Out::Skip);
    }

    pub fn ping_all(&mut self) {
        self.tell_all(|| Out::Ping);
    }
}

fn text(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("JSON")
}

/// A message that holds `data` exactly as it is written.
fn message(name: &str, account: &str, kind: Option<&str>, data: &str) -> String {
    #[derive(Serialize)]
    struct Message<'a> {
        #[serde(rename = "type")]
        name: &'a str,
        account: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        kind: Option<&'a str>,
        data: &'a RawValue,
    }
    text(&Message {
        name,
        account,
        kind,
        data: serde_json::from_str(data).expect("JSON"),
    })
}

/// Another order for each number, and always the same for the same one.
fn shuffled(mut rest: Vec<String>, number: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut number = number;
    while !rest.is_empty() {
        all.push(rest.remove(number % rest.len()));
        number = number / 2 + number % 2;
    }
    all
}

impl World {
    /// `order_update` with this row, whatever the order is like now.
    pub fn tell_order(&mut self, account: &str, row: &str) {
        let user = self.accounts[account].0.clone();
        let message = message("order_update", account, None, row);
        self.streams.tell(&user, || Out::Message(message.clone()));
    }

    /// The whole order book, as after a read that nobody here has asked for.
    pub fn tell_book(&mut self, account: &str) {
        let user = self.accounts[account].0.clone();
        let rows = text(&self.order_rows(account));
        let message = message("portfolio", account, Some("orders"), &rows);
        self.streams.tell(&user, || Out::Message(message.clone()));
    }

    /// Tells what changed since the last time.
    pub fn publish(&mut self) {
        if self.streams.is_held {
            return;
        }
        let seen = self.orders.iter().filter(|order| !order.is_unseen);
        for order in seen.cloned().collect::<Vec<_>>() {
            let row = text(&self.order_row(&order));
            if self.is_news(&order.order_tag, &row) {
                self.tell_order(&order.account, &row);
            }
        }
        for (account, (user, _)) in self.accounts.clone() {
            self.publish_holdings(&account, &user);
            let rows = text(&self.position_rows(&account));
            let holds = self.holds(&account);
            let has_changed = self.is_news(&format!("units of {account}"), &holds);
            let has_moved = self.is_news(&format!("positions of {account}"), &rows);
            if rows == "[]" || !(has_changed || has_moved) {
                continue;
            }
            let message = message("portfolio", &account, Some("positions"), &rows);
            let is_meant = |open: &Open| open.user == user && (has_changed || open.has_live_pnl);
            self.streams
                .tell_some(is_meant, || Out::Message(message.clone()));
        }
    }

    fn publish_holdings(&mut self, account: &str, user: &str) {
        let rows = text(&self.holding_rows(account));
        let was_told = self.is_news(&format!("holdings of {account}"), &rows);
        if !was_told || self.holdings.keys().all(|(owner, _)| owner != account) {
            return;
        }
        let message = message("portfolio", account, Some("holdings"), &rows);
        let is_meant = |open: &Open| open.user == user;
        self.streams
            .tell_some(is_meant, || Out::Message(message.clone()));
    }

    /// Tells the positions of an account again, also when they are the same.
    pub fn tell_positions(&mut self, account: &str) {
        for name in ["units", "positions"] {
            self.streams.told.remove(&format!("{name} of {account}"));
        }
        self.publish();
    }

    fn is_news(&mut self, name: &str, now: &str) -> bool {
        self.streams.told.insert(name.into(), now.into()).as_deref() != Some(now)
    }

    /// Ends the streams whose token does not work any more. Cirrus looks at each
    /// from time to time, unless it takes no calls.
    pub fn end_refused_streams(&mut self) {
        if self.is_stopped() {
            return;
        }
        // One that the other side has left is not looked at any more.
        self.streams.open.retain(|open| !open.queue.is_closed());
        let tokens: Vec<_> = self.streams.open.iter().map(|open| &open.token).collect();
        let refused = tokens
            .into_iter()
            .filter(|token| self.user_of(token).is_none());
        let refused: Vec<_> = refused.cloned().collect();
        self.streams.tell_some(
            |open| refused.contains(&open.token),
            || Out::Close(CLOSE_NO_ACCESS),
        );
        self.refused_calls += refused.len();
        let open = &mut self.streams.open;
        open.retain(|open| !refused.contains(&open.token));
    }

    /// Everything that a new stream, or a `resync`, gets. What is between the
    /// first and the last message comes in another order each time.
    pub fn snapshots(&mut self, user: &str, is_new: bool) -> Vec<Out> {
        let behaviour = take(&mut self.script, Kind::Snapshots);
        let mut all = Vec::new();
        if is_new {
            all.push(Out::Message(self.hello(user)));
        }
        if matches!(behaviour, Some(Behaviour::GapInSnapshot)) {
            all.push(Out::Skip);
        }
        let is_odd = matches!(behaviour, Some(Behaviour::OddSnapshot { .. }));
        self.streams.sets += 1;
        let accounts = self.accounts_of(user);
        let kinds = accounts.flat_map(|account| self.account_snapshots(account, is_odd));
        let kinds = shuffled(kinds.collect(), self.streams.sets);
        all.extend(kinds.into_iter().map(Out::Message));
        if !matches!(behaviour, Some(Behaviour::NoSnapshotDone)) {
            all.push(Out::Message(json!({"type": "snapshot_done"}).to_string()));
        }
        all
    }

    /// One message for each kind of data of an account.
    fn account_snapshots(&self, account: &FakeAccount, is_odd: bool) -> Vec<String> {
        let id = &account.id;
        if !account.can_trade() {
            let missing = json!({
                "type": "missing", "account": id, "code": "no_session", "reason": "x",
            });
            return vec![missing.to_string()];
        }
        let orders = match is_odd {
            true => "[7]".into(),
            false => text(&self.order_rows(id)),
        };
        let has_orders = account.stale_kind != Some("orders");
        let orders = has_orders.then(|| message("snapshot", id, Some("orders"), &orders));
        let stale = account.stale_kind.map(|kind| {
            json!({
                "type": "missing", "account": id, "kind": kind, "code": "stale", "reason": "x",
            })
            .to_string()
        });
        let rows = text(&self.position_rows(id));
        let has_positions = rows != "[]" && account.stale_kind != Some("positions");
        let positions = has_positions.then(|| message("snapshot", id, Some("positions"), &rows));
        let rows = text(&self.holding_rows(id));
        let holdings = (rows != "[]").then(|| message("snapshot", id, Some("holdings"), &rows));
        let all = [orders, stale, positions, holdings];
        all.into_iter().flatten().collect()
    }

    fn hello(&self, user: &str) -> String {
        let accounts = self.accounts_of(user);
        let accounts = accounts
            .map(|account| json!({"account": account.id, "broker": account.broker, "tag": null}));
        let accounts: Vec<_> = accounts.collect();
        json!({"type": "hello", "user": user, "accounts": accounts}).to_string()
    }
}
