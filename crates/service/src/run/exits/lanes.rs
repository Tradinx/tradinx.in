//! Which exit comes after which. There is one line per follower and position,
//! and the lines do not wait for each other, except that an exit that sells lets
//! those of its follower that buy back go first for a moment.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;
use tradinx_core::{AccountId, Copy, PositionKey, Side};

type Lane = (AccountId, PositionKey);

/// Ends when the exit that it belongs to has left its line.
#[derive(Clone)]
pub struct Turn(watch::Receiver<()>);

impl Turn {
    pub async fn wait(mut self) {
        // Nothing is ever sent: the sender is dropped at the end.
        while self.0.changed().await.is_ok() {}
    }

    fn is_over(&self) -> bool {
        self.0.has_changed().is_err()
    }
}

#[derive(Default)]
struct Lines {
    last: BTreeMap<Lane, Turn>,
    /// Exits that are in a line now.
    running: BTreeMap<String, Running>,
}

struct Running {
    turn: Turn,
    lane: Lane,
    side: Side,
}

#[derive(Default)]
pub struct Lanes(Mutex<Lines>);

/// The place of one exit. Dropping it lets the next one go.
pub struct Place {
    lanes: Arc<Lanes>,
    copy_id: String,
    lane: Lane,
    side: Side,
    before: Option<Turn>,
    _end: watch::Sender<()>,
}

pub enum Entered {
    New(Place),
    /// It is in the line already.
    Running(Turn),
}

impl Lanes {
    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts an exit at the end of its line at once, before anything is waited
    /// for. So the order of the calls is the order of the exits.
    pub fn enter(self: &Arc<Self>, exit: &Copy) -> Entered {
        let mut lines = self.lines();
        if let Some(running) = lines.running.get(&exit.id) {
            return Entered::Running(running.turn.clone());
        }
        let (end, turn) = watch::channel(());
        let turn = Turn(turn);
        let running = Running {
            turn: turn.clone(),
            lane: lane(exit),
            side: exit.side,
        };
        lines.running.insert(exit.id.clone(), running);
        let before = lines.last.insert(lane(exit), turn);
        Entered::New(Place {
            lanes: self.clone(),
            copy_id: exit.id.clone(),
            lane: lane(exit),
            side: exit.side,
            before: before.filter(|turn| !turn.is_over()),
            _end: end,
        })
    }

    /// The last exit in the line of this copy.
    pub fn last(&self, copy: &Copy) -> Option<Turn> {
        let last = self.lines().last.get(&lane(copy)).cloned();
        last.filter(|turn| !turn.is_over())
    }

    /// One that buys back another position of this account.
    fn buy_back_beside(&self, (account, key): &Lane) -> Option<Turn> {
        let lines = self.lines();
        let mut running = lines.running.values();
        let found = running.find(|row| {
            let (of, other) = &row.lane;
            row.side == Side::Buy && of == account && other != key
        });
        found.map(|row| row.turn.clone())
    }

    /// Another position of this account whose exit is not over.
    pub fn beside(&self, copy: &Copy) -> Option<Turn> {
        let lines = self.lines();
        let mut running = lines.running.values();
        let is_other = |(of, key): &Lane| *of == copy.follower && *key != copy.key;
        let found = running.find(|row| is_other(&row.lane));
        found.map(|row| row.turn.clone())
    }

    pub fn is_running(&self, copy_id: &str) -> bool {
        self.lines().running.contains_key(copy_id)
    }
}

fn lane(copy: &Copy) -> Lane {
    (copy.follower.clone(), copy.key.clone())
}

impl Place {
    /// Waits for the exits before this one.
    pub async fn wait(&mut self) {
        if let Some(turn) = self.before.take() {
            turn.wait().await;
        }
    }

    /// An exit that sells waits until nothing buys back any more. Without a bought
    /// option the sold ones need far more margin, and the broker would refuse to
    /// buy them back.
    pub async fn let_buy_backs_go(&self) {
        if self.side == Side::Buy {
            return;
        }
        while let Some(turn) = self.lanes.buy_back_beside(&self.lane) {
            turn.wait().await;
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.lanes.lines().running.remove(&self.copy_id);
    }
}
