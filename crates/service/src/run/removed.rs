//! What is left to do since the access was removed: every setup had to be turned off
//! and the user to be told, and either can fail to be saved. It outlives a task that
//! breaks off. A new service takes it from the alert.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Default)]
pub struct Removed(Arc<Mutex<Left>>);

#[derive(Default)]
struct Left {
    not_off: BTreeSet<String>,
    is_untold: bool,
}

impl Removed {
    fn left(&self) -> MutexGuard<'_, Left> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True for a setup that counts as off, whatever is saved: it copies nothing and
    /// exits nothing.
    pub fn is_not_off(&self, setup_id: &str) -> bool {
        self.left().not_off.contains(setup_id)
    }

    /// The setups that could not be saved as off, by ID.
    pub fn not_off(&self) -> BTreeSet<String> {
        self.left().not_off.clone()
    }

    pub fn add(&self, setup_ids: impl IntoIterator<Item = String>) {
        self.left().not_off.extend(setup_ids);
    }

    /// Only these are left, and the alert that names them is saved.
    pub fn is_saved_with(&self, not_off: BTreeSet<String>) {
        *self.left() = Left {
            not_off,
            is_untold: false,
        };
    }

    /// The alert about the access could not be saved.
    pub fn is_untold(&self) -> bool {
        self.left().is_untold
    }

    pub fn set_untold(&self) {
        self.left().is_untold = true;
    }
}
