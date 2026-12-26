//! What the live stream says. Every open stream has a queue, and `socket`
//! writes it out.

use std::collections::HashMap;
use std::time::Instant;

use serde::Serialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::mpsc::UnboundedSender;

use crate::script::{take, Behaviour, Kind};
use crate::world::World;

/// The login is missing, wrong or was ended.
pub const CLOSE_NO_ACCESS: u16 = 4001;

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
    /// True while changes are not told.
    pub is_held: bool,
    /// The last text that was told of each order, by tag, and of the positions
    /// of each account.
    told: HashMap<String, String>,
}

impl Streams {
    pub fn add(&mut self, user: &str, queue: UnboundedSender<Out>) {
        self.open.push(Open {
            user: user.into(),
            queue,
        });
    }

    pub fn tell(&mut self, user: &str, out: impl Fn() -> Out) {
        // One that ended does not take anything.
        self.open
            .retain(|open| open.user != user || open.queue.send(out()).is_ok());
    }

    fn tell_all(&mut self, out: impl Fn() -> Out) {
        self.open.retain(|open| open.queue.send(out()).is_ok());
    }

    pub fn close(&mut self, user: &str, code: u16) {
        self.tell(user, || Out::Close(code));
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

impl World {
    /// `order_update` with this row, whatever the order is like now.
    pub fn tell_order(&mut self, account: &str, row: &str) {
        let user = self.accounts[account].0.clone();
        let message = message("order_update", account, None, row);
        self.streams.tell(&user, || Out::Message(message.clone()));
    }

    /// Tells what changed since the last time.
    pub fn publish(&mut self) {
        if self.streams.is_held {
            return;
        }
        for order in self.orders.clone() {
            let row = text(&self.order_row(&order));
            if self.is_news(&order.order_tag, &row) {
                self.tell_order(&order.account, &row);
            }
        }
        for (account, (user, _)) in self.accounts.clone() {
            let rows = text(&self.position_rows(&account));
            if rows != "[]" && self.is_news(&format!("positions of {account}"), &rows) {
                let message = message("portfolio", &account, Some("positions"), &rows);
                self.streams.tell(&user, || Out::Message(message.clone()));
            }
        }
    }

    fn is_news(&mut self, name: &str, now: &str) -> bool {
        self.streams.told.insert(name.into(), now.into()).as_deref() != Some(now)
    }

    /// Everything that a new stream, or a `resync`, gets.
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
        for account in self.accounts_of(user) {
            let id = &account.id;
            if !account.can_trade() {
                let missing = json!({
                    "type": "missing", "account": id, "code": "no_session", "reason": "x",
                });
                all.push(Out::Message(missing.to_string()));
                continue;
            }
            let orders = if is_odd {
                "[7]".into()
            } else {
                text(&self.order_rows(id))
            };
            let orders = message("snapshot", id, Some("orders"), &orders);
            all.push(Out::Message(orders));
            let positions = text(&self.position_rows(id));
            if positions != "[]" {
                let positions = message("snapshot", id, Some("positions"), &positions);
                all.push(Out::Message(positions));
            }
        }
        if !matches!(behaviour, Some(Behaviour::NoSnapshotDone)) {
            all.push(Out::Message(json!({"type": "snapshot_done"}).to_string()));
        }
        all
    }

    fn hello(&self, user: &str) -> String {
        let accounts = self.accounts_of(user);
        let accounts = accounts
            .map(|account| json!({"account": account.id, "broker": account.broker, "tag": null}));
        let accounts: Vec<_> = accounts.collect();
        json!({"type": "hello", "user": user, "accounts": accounts}).to_string()
    }
}
