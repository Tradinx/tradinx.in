//! What a message of the stream means. No network and no time here.

use serde::de::DeserializeOwned;
use tradinx_core::AccountId;

use super::FeedEvent;
use crate::wire::{Head, Hello, Missing, OrderUpdate, Rows, HOLDINGS, ORDERS, POSITIONS};

/// What to do after a message.
#[derive(Debug, PartialEq)]
pub enum Next {
    Go,
    /// Something was lost. Ask for every snapshot again.
    Resync,
    /// This connection is of no more use.
    End,
}

/// How far one connection has been read.
pub struct Reader {
    /// None after a frame whose number could not be read.
    seq: Option<u64>,
    accounts: Vec<AccountId>,
    /// True once Cirrus has taken the login.
    pub is_logged_in: bool,
    /// True once a whole set of snapshots has arrived and nothing was lost
    /// since.
    pub is_ready: bool,
    /// True once it was ready at any time.
    pub was_ready: bool,
}

/// A frame that cannot be read. `name` is one of ours, never a text from the
/// frame.
struct Odd {
    name: &'static str,
}

fn parse<T: DeserializeOwned>(name: &'static str, text: &str) -> Result<T, Odd> {
    // The error could repeat a part of the frame, so it is dropped.
    serde_json::from_str(text).map_err(|_| Odd { name })
}

fn rows(name: &'static str, text: &str) -> Result<Option<FeedEvent>, Odd> {
    let Rows {
        account,
        kind,
        data,
    } = parse(name, text)?;
    Ok(match kind.as_str() {
        ORDERS => Some(FeedEvent::Orders {
            account,
            orders: parse(name, data.get())?,
        }),
        POSITIONS => Some(FeedEvent::Positions {
            account,
            rows: parse(name, data.get())?,
        }),
        // Nothing is decided by them, so odd ones do not end the feed.
        HOLDINGS => match parse(name, data.get()) {
            Ok(rows) => Some(FeedEvent::Holdings { account, rows }),
            Err(Odd { name }) => {
                tracing::warn!(name, "the holdings of an account cannot be read");
                None
            }
        },
        _ => None,
    })
}

impl Reader {
    pub fn new() -> Reader {
        Reader {
            seq: Some(0),
            accounts: Vec::new(),
            is_logged_in: false,
            is_ready: false,
            was_ready: false,
        }
    }

    /// Reads one message. The events are in the order to give them on.
    pub fn read(&mut self, text: &str) -> (Vec<FeedEvent>, Next) {
        let (was_seq, was_ready) = (self.seq, self.is_ready);
        let head: Result<Head, Odd> = parse("unknown", text);
        self.seq = head.as_ref().ok().map(|head| head.seq);
        let has_gap = match (was_seq, self.seq) {
            (Some(before), Some(now)) => now != before + 1,
            _ => false,
        };
        let event = match head {
            Ok(head) if head.name == "error" => return (vec![], Next::End),
            Ok(head) => self.event(&head.name, text),
            Err(odd) => Err(odd),
        };
        let (event, is_lost) = match event {
            Ok(event) => (event, has_gap),
            Err(Odd { name }) => {
                let bytes = text.len();
                tracing::warn!(name, bytes, "a message of the stream cannot be read");
                (None, true)
            }
        };
        if !is_lost {
            return (event.into_iter().collect(), Next::Go);
        }
        self.is_ready = false;
        self.lost(event.filter(|event| *event != FeedEvent::Ready), was_ready)
    }

    /// While a set of snapshots is still arriving, its end can't be told from
    /// the end of the set that a `resync` brings. So then only a new connection
    /// helps.
    fn lost(&self, event: Option<FeedEvent>, was_ready: bool) -> (Vec<FeedEvent>, Next) {
        if !was_ready {
            return (vec![], Next::End);
        }
        (
            [self.begins()].into_iter().chain(event).collect(),
            Next::Resync,
        )
    }

    fn begins(&self) -> FeedEvent {
        FeedEvent::Connected {
            accounts: self.accounts.clone(),
        }
    }

    /// None for what the feed does not use.
    fn event(&mut self, name: &str, text: &str) -> Result<Option<FeedEvent>, Odd> {
        Ok(match name {
            "hello" => {
                let hello: Hello = parse("hello", text)?;
                self.accounts = hello.accounts.into_iter().map(|row| row.account).collect();
                self.is_logged_in = true;
                Some(self.begins())
            }
            "snapshot" => rows("snapshot", text)?,
            "portfolio" => rows("portfolio", text)?,
            "missing" => {
                let Missing {
                    account,
                    kind,
                    code,
                } = parse("missing", text)?;
                Some(FeedEvent::Missing {
                    account,
                    kind,
                    code,
                })
            }
            "order_update" => {
                let OrderUpdate { account, data } = parse("order_update", text)?;
                Some(FeedEvent::Order {
                    account,
                    order: Box::new(data),
                })
            }
            "snapshot_done" => {
                (self.is_ready, self.was_ready) = (true, true);
                Some(FeedEvent::Ready)
            }
            _ => None,
        })
    }
}
