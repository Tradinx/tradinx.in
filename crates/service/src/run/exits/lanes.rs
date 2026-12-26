//! Which exit comes after which. There is one line per follower and position,
//! and the lines never wait for each other.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;
use tradinx_core::{AccountId, Copy, PositionKey};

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
    running: BTreeMap<String, Turn>,
}

#[derive(Default)]
pub struct Lanes(Mutex<Lines>);

/// The place of one exit. Dropping it lets the next one go.
pub struct Place {
    lanes: Arc<Lanes>,
    copy_id: String,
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
        if let Some(turn) = lines.running.get(&exit.id) {
            return Entered::Running(turn.clone());
        }
        let (end, turn) = watch::channel(());
        let turn = Turn(turn);
        lines.running.insert(exit.id.clone(), turn.clone());
        let before = lines.last.insert(lane(exit), turn);
        Entered::New(Place {
            lanes: self.clone(),
            copy_id: exit.id.clone(),
            before: before.filter(|turn| !turn.is_over()),
            _end: end,
        })
    }

    /// The last exit in the line of this copy.
    pub fn last(&self, copy: &Copy) -> Option<Turn> {
        let last = self.lines().last.get(&lane(copy)).cloned();
        last.filter(|turn| !turn.is_over())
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
}

impl Drop for Place {
    fn drop(&mut self) {
        self.lanes.lines().running.remove(&self.copy_id);
    }
}
