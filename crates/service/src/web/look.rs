//! What is needed to turn anything of one user into what the site may see.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use tradinx_cirrus::AccountView;
use tradinx_core::{AccountId, InstrumentId};

use super::errors::ApiError;
use super::labels::Known;
use super::numbers::Numbers;
use super::views::{open_units, OpenUnits};
use super::Shared;
use crate::control::wire::{Reason, Refusal};
use crate::run::{left_places, LeftPlaces, Now, Place};
use crate::store::{SavedSetup, StoreError};

/// Whether what the lead does reaches the service. Without it nothing is copied.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Feed {
    Connected,
    /// It was there until a moment ago. Such a gap is normal, for example when the feed
    /// changes to a new token, and what the lead does meanwhile is copied after it.
    Connecting,
    Away,
}

/// A longer one is shown as what it is.
const SHORT_GAP: TimeDelta = TimeDelta::seconds(10);

pub struct Look {
    pub user: String,
    pub numbers: Numbers,
    /// The names that users gave their setups, by ID.
    pub names: BTreeMap<String, String>,
    /// In which setup an account is.
    pub in_setups: BTreeMap<AccountId, String>,
    pub now: Now,
    /// The time of `now`.
    pub at: DateTime<Utc>,
}

impl Look {
    pub async fn at(shared: &Shared, user: &str) -> Result<Look, StoreError> {
        let store = &shared.desk.store;
        let in_setups = store.accounts_in_setups(user).await?;
        let before = store.accounts_of_before(user).await?;
        let names = store.setup_names(user).await?;
        let now = shared.desk.runner.shown(user);
        let listed = now.accounts.iter().flatten();
        let listed = listed.map(|view| view.account.clone());
        let all = in_setups.keys().cloned().chain(before).chain(listed);
        Ok(Look {
            user: user.to_string(),
            numbers: Numbers::new(&shared.key, user).with(all),
            names,
            in_setups,
            now,
            at: shared.desk.clock.now(),
        })
    }

    /// Also with these, which Cirrus has just listed.
    pub fn with_accounts(self, views: &[AccountView]) -> Look {
        let accounts = views.iter().map(|view| view.account.clone());
        Look {
            numbers: self.numbers.with(accounts),
            ..self
        }
    }

    /// One without a name has its ID.
    pub fn name_of<'a>(&'a self, setup_id: &'a str) -> &'a str {
        self.names.get(setup_id).map_or(setup_id, String::as_str)
    }

    pub fn feed(&self, lead: &AccountId) -> Feed {
        let followed = self.now.followed.as_ref();
        if followed.is_some_and(|now| now.heard.contains(lead)) {
            return Feed::Connected;
        }
        let heard_at = self.now.heard_at.get(lead);
        match heard_at.is_some_and(|at| self.at - *at < SHORT_GAP) {
            true => Feed::Connecting,
            false => Feed::Away,
        }
    }

    /// Another one after every change that a user can make. A pause of the service is
    /// none: it must not get in the way of somebody who is writing.
    pub fn version_of(&self, saved: &SavedSetup) -> String {
        // With the key: account numbers are in it.
        let written = format!("{:?}", saved.as_written());
        self.numbers.opaque("version", &written)
    }
}

/// The names of all that these places hold.
pub async fn labels_of<'a>(
    shared: &Shared,
    user: &str,
    places: impl IntoIterator<Item = &'a Place>,
) -> Known {
    let places = places.into_iter().map(|place| &place.key.instrument);
    let instruments: BTreeSet<InstrumentId> = places.cloned().collect();
    shared.labels.of(user, instruments).await
}

pub struct KnownUnits {
    pub units: Vec<OpenUnits>,
    /// False when there can be others.
    pub are_all: bool,
}

/// Everything of these setups that is not known to be closed, also what an exit may
/// just be closing and what an open order may still add.
pub async fn units_of(shared: &Shared, look: &Look, places: &[LeftPlaces]) -> KnownUnits {
    let all = places.iter().flat_map(all_of);
    let labels = labels_of(shared, &look.user, all.clone()).await;
    KnownUnits {
        units: open_units(all, &look.numbers, &labels),
        are_all: !places.iter().any(|places| places.is_unknown),
    }
}

fn all_of(places: &LeftPlaces) -> impl Iterator<Item = &Place> + Clone {
    let open = places.open.iter().chain(&places.leaving);
    open.chain(&places.waiting)
}

/// The refusal of something that was asked for one setup, as the site may see it.
pub async fn refused(shared: &Shared, user: &str, setup_id: &str, refusal: Refusal) -> ApiError {
    let reason = refusal.reason;
    let look = match Look::at(shared, user).await {
        Ok(look) => look,
        // Without the numbers nobody can say what is in the text.
        Err(error) => return error.into(),
    };
    let error = ApiError::from(refusal).map_text(|text| look.text(&text));
    if reason != Reason::HoldsCopied {
        return error;
    }
    let left = left_places(&shared.desk.store, user, setup_id).await;
    let left = left.unwrap_or_else(|_| LeftPlaces::unknown());
    error.with_units(units_of(shared, &look, &[left]).await)
}
