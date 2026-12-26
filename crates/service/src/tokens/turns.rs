//! Logins that are being finished and late tries keep out of each other's way.

use std::sync::{Arc, Weak};

use tokio::sync::{Mutex, OwnedMutexGuard};

/// Held by everybody on one side. The other side starts when the last one is
/// dropped.
pub type Turn = Arc<OwnedMutexGuard<()>>;

/// Any number of one side run at once, but never both sides. Who comes while
/// the other side waits gets in line behind it, so nobody waits forever.
#[derive(Default)]
pub struct Turns {
    room: Arc<Mutex<()>>,
    line: Mutex<Sides>,
}

#[derive(Default)]
struct Sides {
    logins: Weak<OwnedMutexGuard<()>>,
    late_tries: Weak<OwnedMutexGuard<()>>,
}

impl Turns {
    pub async fn login(&self) -> Turn {
        let mut line = self.line.lock().await;
        self.enter(&mut line.logins).await
    }

    pub async fn late_try(&self) -> Turn {
        let mut line = self.line.lock().await;
        self.enter(&mut line.late_tries).await
    }

    async fn enter(&self, side: &mut Weak<OwnedMutexGuard<()>>) -> Turn {
        if let Some(turn) = side.upgrade() {
            return turn;
        }
        let turn = Arc::new(self.room.clone().lock_owned().await);
        *side = Arc::downgrade(&turn);
        turn
    }
}
