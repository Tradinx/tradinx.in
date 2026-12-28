//! What this process may still do. A process that no longer holds the lease must
//! stop at once, and one that is told to stop first ends what is under way.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio_util::task::task_tracker::TaskTrackerToken;
use tokio_util::task::TaskTracker;

/// One for each term of the lease. It never opens again.
#[derive(Clone, Default)]
pub struct Gate(Arc<Doors>);

#[derive(Default)]
struct Doors {
    sends: Door,
    writes: Door,
    is_lost: AtomicBool,
}

#[derive(Default)]
struct Door {
    is_closed: Mutex<bool>,
    inside: TaskTracker,
}

/// Something is under way until this is dropped.
#[derive(Clone)]
pub struct Permit {
    doors: Arc<Doors>,
    _inside: TaskTrackerToken,
}

impl Permit {
    /// False once the lease is lost. Then nothing leaves any more, also not what
    /// has begun.
    pub fn is_valid(&self) -> bool {
        !self.doors.is_lost.load(Ordering::SeqCst)
    }
}

impl Door {
    /// Whoever comes in before `close` is waited for, and nobody comes in after
    /// it.
    fn enter(&self) -> Option<TaskTrackerToken> {
        let is_closed = self
            .is_closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (!*is_closed).then(|| self.inside.token())
    }

    fn close(&self) {
        *self
            .is_closed
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
        self.inside.close();
    }
}

impl Gate {
    /// Before a request that places, exits or cancels. None when no new one may
    /// begin.
    pub fn send(&self) -> Option<Permit> {
        self.permit(&self.0.sends)
    }

    /// Before a write that needs the lease.
    pub fn write(&self) -> Option<Permit> {
        self.permit(&self.0.writes)
    }

    fn permit(&self, door: &Door) -> Option<Permit> {
        door.enter().map(|inside| Permit {
            doors: self.0.clone(),
            _inside: inside,
        })
    }

    /// The lease is lost: nothing leaves and nothing is written from now on.
    pub fn lose(&self) {
        self.0.is_lost.store(true, Ordering::SeqCst);
        self.0.sends.close();
        self.0.writes.close();
    }

    pub fn close_sends(&self) {
        self.0.sends.close();
    }

    /// Ends when all requests are over. Only after `close_sends`.
    pub async fn sends_over(&self) {
        self.0.sends.inside.wait().await;
    }

    pub fn close_writes(&self) {
        self.0.writes.close();
    }

    /// Ends when all writes are over. Only after `close_writes`.
    pub async fn writes_over(&self) {
        self.0.writes.inside.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    #[test]
    fn who_is_inside_is_waited_for_and_nobody_comes_in_any_more() {
        let gate = Gate::default();
        let first = gate.send().unwrap();
        gate.close_sends();

        assert!(gate.send().is_none());
        assert!(first.is_valid());
        assert!(gate.sends_over().now_or_never().is_none());
        drop(first);
        assert!(gate.sends_over().now_or_never().is_some());
    }

    #[test]
    fn writes_go_on_after_the_sends_are_closed() {
        let gate = Gate::default();
        gate.close_sends();
        let write = gate.write().unwrap();
        gate.close_writes();
        assert!(gate.write().is_none());
        assert!(gate.writes_over().now_or_never().is_none());
        drop(write);
        assert!(gate.writes_over().now_or_never().is_some());
    }

    #[test]
    fn a_lost_lease_ends_what_has_begun_too() {
        let gate = Gate::default();
        let (send, write) = (gate.send().unwrap(), gate.write().unwrap());
        gate.clone().lose();
        assert!(gate.send().is_none() && gate.write().is_none());
        assert!(!send.is_valid() && !write.is_valid());
    }
}
