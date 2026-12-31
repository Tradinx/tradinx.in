//! What the site gets, as it is written down in its own types.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{Follower, FollowerState, Setup, SetupState, Size};

use super::labels::Known;
use super::look::{Feed, Look};
use super::numbers::Numbers;
use super::setup_input::{self, FollowerInput, ProductName};
use super::starts::Start;
use crate::run::{LeftPlaces, Place};
use crate::store::{SavedSetup, Unreadable};

/// Money in paise, and a price a little finer.
const MONEY: u32 = 2;
const PRICE: u32 = 4;

pub fn money(amount: Decimal) -> Decimal {
    amount.round_dp(MONEY).normalize()
}

pub fn price(price: Decimal) -> Decimal {
    price.round_dp(PRICE).normalize()
}

/// Units as lots. None when nobody knows how many make one.
pub fn lots(units: i64, lot_size: Option<i64>) -> Option<Decimal> {
    let lot_size = lot_size.filter(|size| *size > 0)?;
    Some(price(Decimal::from(units) / Decimal::from(lot_size)))
}

/// The name of a value of the service as the site writes names.
pub fn camel(value: &impl std::fmt::Debug) -> String {
    let name = format!("{value:?}");
    let mut letters = name.chars();
    let first = letters.next().map(|letter| letter.to_ascii_lowercase());
    first.into_iter().chain(letters).collect()
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenUnits {
    account: String,
    product: ProductName,
    instrument: String,
    name: String,
    /// Without a sign.
    units: i64,
    lots: Option<Decimal>,
    is_sold: bool,
}

/// One row for each position. Bought and sold ones are never set off against each
/// other: then it would look as if nothing were open. What the lead holds of a product
/// that is never copied is left out.
pub fn open_units<'a>(
    places: impl IntoIterator<Item = &'a Place>,
    numbers: &Numbers,
    labels: &Known,
) -> Vec<OpenUnits> {
    let mut rows: BTreeMap<_, (i64, Option<i64>)> = BTreeMap::new();
    for place in places {
        let row = rows.entry((&place.account, &place.key, place.units < 0));
        let (units, lot_size) = row.or_default();
        *units += place.units.abs();
        *lot_size = lot_size.or(place.lot_size);
    }
    let rows = rows.into_iter().filter(|(_, (units, _))| *units != 0);
    let rows = rows.filter_map(|((account, key, is_sold), (units, lot_size))| {
        Some(OpenUnits {
            account: numbers.id(account),
            product: ProductName::of(&key.product)?,
            instrument: key.instrument.0.clone(),
            name: labels.name(&key.instrument).to_string(),
            units,
            lots: lots(units, lot_size.or(labels.lot_size(&key.instrument))),
            is_sold,
        })
    });
    rows.collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Off,
    On,
    Paused,
    BeingTurnedOff,
    /// Nobody knows what goes on in it. When only the open units are not known, it has
    /// its own state, so that the user can still turn it off.
    Unreadable,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupView {
    pub id: String,
    pub name: String,
    pub state: State,
    pub lead: Option<String>,
    pub followers: Vec<FollowerView>,
    /// None when each order of the lead is copied on its own.
    pub combine_ms: Option<u32>,
    /// None when none is under way and the last one worked.
    pub start: Option<Start>,
    pub not_logged_in: Vec<String>,
    /// Another one after every change of the settings or the name.
    pub version: String,
    /// The oldest of the prices behind the results. None when none is needed.
    pub prices_at: Option<DateTime<Utc>>,
    pub feed: Feed,
    /// Accounts whose loss of today does not count, since the setup was turned on.
    pub loss_not_kept: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowerView {
    #[serde(flatten)]
    settings: FollowerInput,
    state: &'static str,
    left_out: Option<String>,
    pnl_today: Option<Decimal>,
    /// None when nobody knows it.
    open: Option<Vec<OpenUnits>>,
}

/// A setup with all that belongs to it.
pub struct Whole<'a> {
    pub setup: &'a Setup,
    pub left: &'a LeftPlaces,
    /// It counts as off, whatever is saved.
    pub is_not_off: bool,
    pub start: Option<Start>,
    pub loss_not_kept: Vec<String>,
    pub prices_at: Option<DateTime<Utc>>,
}

impl Whole<'_> {
    pub fn view(
        self,
        look: &Look,
        labels: &Known,
        left_out: impl Fn(&Follower) -> Option<String>,
    ) -> SetupView {
        let setup = self.setup;
        let saved = SavedSetup {
            setup: setup.clone(),
            name: look.names.get(&setup.id).cloned(),
        };
        let state = match setup.state {
            SetupState::Off => State::Off,
            _ if self.is_not_off => State::BeingTurnedOff,
            SetupState::On => State::On,
            SetupState::Paused => State::Paused,
        };
        let followers = setup.followers.iter();
        let is_out = |row: &&Follower| {
            let followed = look.now.followed.as_ref();
            followed.is_some_and(|now| now.not_logged_in.contains(&row.account))
        };
        let away = followers
            .clone()
            .filter(|_| setup.state != SetupState::Off)
            .filter(is_out);
        SetupView {
            id: setup.id.clone(),
            name: look.name_of(&setup.id).to_string(),
            state,
            lead: Some(look.numbers.id(&setup.lead)),
            combine_ms: setup.combine_ms,
            not_logged_in: away.map(|row| look.numbers.id(&row.account)).collect(),
            followers: followers
                .map(|row| self.follower(row, look, labels, left_out(row)))
                .collect(),
            start: self.start,
            version: look.version_of(&saved),
            prices_at: self.prices_at,
            feed: look.feed(&setup.lead),
            loss_not_kept: self.loss_not_kept,
        }
    }

    fn follower(
        &self,
        row: &Follower,
        look: &Look,
        labels: &Known,
        left_out: Option<String>,
    ) -> FollowerView {
        let is_own = |place: &&Place| place.account == row.account;
        let open = self.left.open.iter().chain(&self.left.leaving);
        let followed = look.now.followed.as_ref();
        let result = followed.and_then(|now| {
            let own = (self.setup.id.clone(), row.account.clone());
            now.results.get(&own).copied()
        });
        FollowerView {
            settings: settings(row, look),
            state: match row.state {
                FollowerState::On => "on",
                FollowerState::Paused { until: None } => "paused",
                FollowerState::Paused { until: Some(_) } => "lossStop",
                FollowerState::Stopped => "stopped",
                FollowerState::Leaving { .. } => "leaving",
            },
            left_out,
            pnl_today: result.filter(|_| !self.left.is_unknown).map(money),
            open: (!self.left.is_unknown)
                .then(|| open_units(open.filter(is_own), &look.numbers, labels)),
        }
    }
}

fn settings(row: &Follower, look: &Look) -> FollowerInput {
    FollowerInput {
        account: look.numbers.id(&row.account),
        size: match row.size {
            Size::Multiplier(multiplier) => setup_input::Size::Multiplier(multiplier.normalize()),
            Size::FixedLots(lots) => setup_input::Size::FixedLots(lots),
        },
        max_lots: row.max_lots,
        daily_loss: row.daily_loss.map(|loss| loss.normalize()),
        max_delay_secs: row.max_delay_secs,
        max_gap_pct: row.max_gap_pct.map(|gap| gap.normalize()),
        segments: row.segments.iter().copied().map(Into::into).collect(),
        products: row.products.iter().filter_map(ProductName::of).collect(),
    }
}

/// A setup of which only this is known. `place` tells apart those that have not even
/// an ID.
pub fn unreadable(row: &Unreadable, place: usize, look: &Look) -> SetupView {
    let id = row.setup_id.as_ref().or(row.id.as_ref()).cloned();
    let id = id.unwrap_or_else(|| format!("unreadable-{place}"));
    SetupView {
        name: look.name_of(&id).to_string(),
        // It cannot be changed.
        version: look.numbers.opaque("version", &id),
        prices_at: None,
        feed: Feed::Away,
        loss_not_kept: Vec::new(),
        id,
        state: State::Unreadable,
        lead: row.account.as_ref().map(|lead| look.numbers.id(lead)),
        combine_ms: None,
        followers: Vec::new(),
        start: None,
        not_logged_in: Vec::new(),
    }
}
