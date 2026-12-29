//! Which contracts of a lead are in question: it does not hold what its orders say,
//! and an open alert asks the user to look at it. Meanwhile what looks like an entry
//! can be the way back to flat, so none is copied. The rules look at this when an
//! entry is given, and so does whoever sends one.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tradinx_core::{InstrumentId, PositionKey};

use crate::alerts::{Alert, AlertKind};

/// A position of the lead of a setup.
type Place = (String, PositionKey);

/// It outlives a task that breaks off. A new service takes it from the alerts.
#[derive(Clone, Default)]
pub struct Unclear(Arc<Mutex<BTreeSet<Place>>>);

impl Unclear {
    fn places(&self) -> MutexGuard<'_, BTreeSet<Place>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Only these are.
    pub fn set(&self, places: BTreeSet<Place>) {
        *self.places() = places;
    }

    pub fn add(&self, place: Place) {
        self.places().insert(place);
    }

    pub fn remove(&self, place: &Place) {
        self.places().remove(place);
    }

    /// The setup has a new book, which begins with what the lead holds.
    pub fn remove_setup(&self, setup_id: &str) {
        self.places().retain(|(id, _)| id != setup_id);
    }

    pub fn of(&self, setup_id: &str) -> BTreeSet<InstrumentId> {
        let places = self.places();
        let own = places.iter().filter(|(id, _)| id == setup_id);
        own.map(|(_, key)| key.instrument.clone()).collect()
    }

    pub fn has(&self, setup_id: &str, instrument: &InstrumentId) -> bool {
        self.of(setup_id).contains(instrument)
    }
}

/// Those that open alerts are about.
pub fn told<'a>(alerts: impl IntoIterator<Item = &'a Alert>) -> BTreeSet<Place> {
    let changed = alerts
        .into_iter()
        .filter(|alert| alert.kind == AlertKind::PositionChanged);
    changed.filter_map(place_of).collect()
}

pub fn place_of(alert: &Alert) -> Option<Place> {
    alert.setup_id.clone().zip(alert.key.clone())
}
