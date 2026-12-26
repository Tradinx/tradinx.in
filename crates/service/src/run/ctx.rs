//! What every part of copying needs to do its work for one user.

use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex};
use tradinx_cirrus::Cirrus;
use tradinx_core::{AccountId, Copy, PositionKey};

use super::known::Known;
use super::market::Markets;
use crate::clock::Clock;
use crate::store::{Lease, Store};
use crate::tokens::Tokens;

/// The same for all users.
#[derive(Clone)]
pub struct Parts {
    pub store: Store,
    pub lease: Lease,
    pub cirrus: Cirrus,
    pub tokens: Tokens,
    pub clock: Clock,
    /// The client ID of this app at Cirrus. Orders that carry it are our own.
    pub own_app: String,
    pub timings: Timings,
    pub notices: mpsc::UnboundedSender<Notice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    /// An entry that has not filled by then is cancelled.
    pub unfilled: Duration,
    /// After this long without all of its orders, an entry is given up.
    pub lost: Duration,
    /// Between two reads of an order book while the feed is lost.
    pub read_every: Duration,
    /// Between the first cancels of an entry, and between later ones.
    pub cancel_every: Duration,
    pub cancel_later: Duration,
    /// Before a token that was refused is tried once more.
    pub login_wait: Duration,
    /// Before the next try of a call that did nothing. Cirrus can ask for more.
    pub retry_wait: Duration,
    /// How long an entry waits to know its market while every market is open.
    pub market_wait: Duration,
    /// How long nobody asks again for a market after a failure.
    pub market_retry: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            unfilled: Duration::from_secs(10),
            lost: Duration::from_secs(60),
            read_every: Duration::from_secs(3),
            cancel_every: Duration::from_secs(3),
            cancel_later: Duration::from_secs(30),
            login_wait: Duration::from_secs(3),
            retry_wait: Duration::from_secs(1),
            market_wait: Duration::from_secs(1),
            market_retry: Duration::from_secs(5),
        }
    }
}

/// Something that the user should be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub user: String,
    pub setup_id: String,
    pub copy_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    pub kind: NoticeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// Nobody knows whether all of the entry was placed. It is still looked for
    /// until the end of the day.
    UnknownResult,
    /// Three cancels did not end the entry. It can still fill.
    StillOpen,
    /// An entry filled after it was given up, and no exit follows, because the
    /// follower does not copy any more.
    LateFillNotExited,
    /// The user must log in to Cirrus again.
    AccessRemoved,
}

/// One per user. Clone it, and never make a second one for the same user at the
/// same time: what it remembers of the feed is only in this one.
#[derive(Clone)]
pub struct Ctx {
    pub user: String,
    parts: Arc<Parts>,
    pub(super) known: Arc<Known>,
    pub(super) markets: Arc<Markets>,
    /// Held while it is decided which request of a fill is the first.
    pub(super) first_request: Arc<Mutex<()>>,
}

impl Ctx {
    pub fn for_user(parts: &Parts, user: &str) -> Ctx {
        Ctx {
            user: user.to_string(),
            parts: Arc::new(parts.clone()),
            known: Arc::default(),
            markets: Arc::default(),
            first_request: Arc::default(),
        }
    }

    pub(super) fn tell(&self, copy: &Copy, kind: NoticeKind) {
        let notice = Notice {
            user: self.user.clone(),
            setup_id: copy.setup_id.clone(),
            copy_id: copy.id.clone(),
            account: copy.follower.clone(),
            key: copy.key.clone(),
            kind,
        };
        tracing::warn!(
            copy = copy.id,
            account = copy.follower.0,
            ?kind,
            "an entry needs a look"
        );
        if self.notices.send(notice).is_err() {
            tracing::error!(copy = copy.id, "nobody takes notices any more");
        }
    }
}

impl Deref for Ctx {
    type Target = Parts;

    fn deref(&self) -> &Parts {
        &self.parts
    }
}
