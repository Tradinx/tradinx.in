//! Setups: shown, made, changed and deleted.

use std::collections::{BTreeMap, BTreeSet};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{AccountId, PositionKey, Setup, SetupState};

use super::body::{leave_open, object, whole, Body};
use super::copies::{newest_of_today, CopyView};
use super::errors::{json, ApiError};
use super::guard::User;
use super::look::{labels_of, refused, Feed, Look};
use super::setup_input::SetupInput;
use super::starts::{Kept, Start};
use super::views::{money, open_units, unreadable, OpenUnits, SetupView, Whole};
use super::{apart, ok, Answer, Shared};
use crate::control::rows;
use crate::control::wire::Refusal;
use crate::random::new_secret;
use crate::run::{left_places, ChangeError, LeftPlaces, Place};
use crate::store::{Found, SavedSetup, StoreError};

/// Of an ID that is made here. Enough that nobody guesses it, and short enough for a
/// command.
const ID_LETTERS: usize = 20;

/// A setup and what is open in it.
struct Read {
    setup: Setup,
    left: LeftPlaces,
    /// Of one that is off.
    start: Option<Start>,
    /// Of one that is not off.
    loss_not_kept: Vec<String>,
}

/// `starts` are from before the setup was read.
async fn read(
    shared: &Shared,
    user: &str,
    setup: Setup,
    starts: &Kept,
) -> Result<Read, StoreError> {
    let left = left_places(&shared.desk.store, user, &setup.id).await?;
    let is_off = setup.state == SetupState::Off;
    Ok(Read {
        start: starts.start_of(&setup.id).filter(|_| is_off),
        loss_not_kept: match is_off {
            true => Vec::new(),
            false => starts.loss_not_kept(&setup.id),
        },
        setup,
        left,
    })
}

impl Read {
    fn view(&self, shared: &Shared, look: &Look, labels: &super::labels::Known) -> SetupView {
        let (desk, id) = (&shared.desk, &self.setup.id);
        let of_lead = held_by(look, self).unwrap_or_default();
        let whole = Whole {
            setup: &self.setup,
            left: &self.left,
            is_not_off: desk.runner.is_not_off(&look.user, id),
            start: self.start.clone(),
            loss_not_kept: self.loss_not_kept.clone(),
            prices_at: prices_at(look, self.places().chain(&of_lead)),
        };
        let accounts = look.now.accounts.as_deref();
        whole.view(look, labels, |row| match desk.paper_only {
            true => rows::left_out(accounts, &row.account),
            false => None,
        })
    }

    fn places(&self) -> impl Iterator<Item = &Place> {
        self.left.open.iter().chain(&self.left.leaving)
    }
}

pub async fn list(State(shared): State<Shared>, Extension(User(user)): Extension<User>) -> Answer {
    let look = Look::at(&shared, &user).await?;
    let starts = shared.starts.all_of(&user, shared.today());
    let found = shared.desk.store.found_setups(&user).await?;
    let mut all = Vec::new();
    for setup in found.rows {
        all.push(read(&shared, &user, setup, &starts).await?);
    }
    let labels = labels_of(&shared, &user, all.iter().flat_map(Read::places)).await;
    let readable = all.iter().map(|row| row.view(&shared, &look, &labels));
    let others = found.unreadable.iter().enumerate();
    let others = others.map(|(place, row)| unreadable(row, place, &look));
    ok(&readable.chain(others).collect::<Vec<_>>())
}

/// The setup as it is now, for the answer to a change.
pub async fn shown(shared: &Shared, user: &str, id: &str, status: StatusCode) -> Answer {
    let look = Look::at(shared, user).await?;
    let starts = shared.starts.all_of(user, shared.today());
    let setup = shared.desk.store.setup(user, id).await?;
    let setup = setup.ok_or_else(ApiError::not_found)?;
    let row = read(shared, user, setup, &starts).await?;
    let labels = labels_of(shared, user, row.places()).await;
    Ok(json(status, &row.view(shared, &look, &labels)))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    #[serde(flatten)]
    setup: SetupView,
    #[serde(flatten)]
    lead: OfTheLead,
    copies: Vec<CopyView>,
}

/// None for what is not known.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfTheLead {
    lead_pnl: Option<Decimal>,
    lead_open: Option<Vec<OpenUnits>>,
}

pub async fn detail(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
) -> Answer {
    let look = Look::at(&shared, &user).await?;
    let starts = shared.starts.all_of(&user, shared.today());
    let found = shared.desk.store.found_setups(&user).await?;
    let Found {
        rows,
        unreadable: broken,
    } = found;
    let copies = newest_of_today(&shared, &look, &id).await?;
    if let Some(setup) = rows.into_iter().find(|setup| setup.id == id) {
        let row = read(&shared, &user, setup, &starts).await?;
        let of_lead = held_by(&look, &row);
        let places = row.places().chain(of_lead.iter().flatten());
        let labels = labels_of(&shared, &user, places).await;
        return ok(&Detail {
            setup: row.view(&shared, &look, &labels),
            lead: OfTheLead {
                lead_pnl: lead_pnl(&look, &row.setup.lead),
                lead_open: of_lead.map(|places| open_units(&places, &look.numbers, &labels)),
            },
            copies,
        });
    }
    let mut broken = broken.iter().enumerate();
    let row = broken.find_map(|(place, row)| {
        let view = unreadable(row, place, &look);
        (view.id == id).then_some(view)
    });
    ok(&Detail {
        setup: row.ok_or_else(ApiError::not_found)?,
        lead: OfTheLead {
            lead_pnl: None,
            lead_open: None,
        },
        copies,
    })
}

fn lead_pnl(look: &Look, lead: &AccountId) -> Option<Decimal> {
    if look.feed(lead) == Feed::Away {
        return None;
    }
    look.now.positions.get(lead)?.day_pnl.map(money)
}

/// What the lead holds, as it was told last, also while the feed is away. None when
/// nobody has told it. Shares from before today are only shown when a follower has some
/// of them open here: the others are not of this setup.
fn held_by(look: &Look, row: &Read) -> Option<Vec<Place>> {
    let lead = &row.setup.lead;
    let positions = look.now.positions.get(lead)?;
    // What is never copied is not of this setup either.
    let nets = positions.nets.iter();
    let nets = nets.filter(|(key, _)| key.product.is_supported());
    let nets = nets.map(|(key, units)| match key.product.is_owned() {
        true => (key, (*units).max(0)),
        false => (key, *units),
    });
    let holdings = look.now.holdings.get(lead);
    let copied: BTreeSet<_> = row.places().map(|place| &place.key).collect();
    let copied = copied.into_iter().filter(|key| key.product.is_owned());
    let from_before =
        copied.filter_map(|key| Some((key, holdings?.get(&key.instrument).copied()?)));
    let mut held: BTreeMap<&PositionKey, i64> = BTreeMap::new();
    for (key, units) in nets.chain(from_before) {
        *held.entry(key).or_default() += units;
    }
    let held = held.into_iter().filter(|(_, units)| *units != 0);
    let places = held.map(|(key, units)| Place {
        account: lead.clone(),
        key: key.clone(),
        units,
        lot_size: None,
    });
    Some(places.collect())
}

/// The oldest one.
fn prices_at<'a>(look: &Look, places: impl Iterator<Item = &'a Place>) -> Option<DateTime<Utc>> {
    let instruments: BTreeSet<_> = places.map(|place| &place.key.instrument).collect();
    let times = instruments
        .into_iter()
        .filter_map(|instrument| look.now.prices_at.get(instrument).copied());
    times.min()
}

pub async fn create(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    body: Body,
) -> Answer {
    let body = whole(body)?;
    apart(async move {
        let id = format!("s{}", &new_secret().expose()[..ID_LETTERS]);
        save(&shared, &user, &id, (&body, true)).await
    })
    .await
}

pub async fn change(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
    body: Body,
) -> Answer {
    let body = whole(body)?;
    apart(async move {
        // Before anything of the body: to another user there is nothing here.
        if !shared.desk.store.is_there(&user, &id).await? {
            return Err(ApiError::not_found());
        }
        save(&shared, &user, &id, (&body, false)).await
    })
    .await
}

async fn save(shared: &Shared, user: &str, id: &str, (body, is_new): (&Bytes, bool)) -> Answer {
    let input: SetupInput =
        object(body).map_err(|(field, text)| ApiError::of_setup(field, text))?;
    let look = known_to(shared, user, &input).await?;
    let seen = match is_new {
        true => None,
        false => Some(seen(shared, &look, id, &input).await?),
    };
    let others = shared.desk.store.found_setups(user).await?.rows;
    let saved = seen.as_ref().map(|saved| &saved.setup);
    let (setup, name) = input.checked((user, id), &look.numbers, (&others, saved))?;
    let runner = &shared.desk.runner;
    let saved = match seen {
        None => runner.create(user, &setup, &name).await,
        Some(seen) => runner.change(user, (seen, &setup), &name).await,
    };
    if let Err(error) = saved {
        return Err(refused(shared, user, id, error.into()).await);
    }
    tracing::info!(setup_id = id, is_new, "a setup was saved for the site");
    shared.starts.forget_failed(user, id);
    let status = match is_new {
        true => StatusCode::CREATED,
        false => StatusCode::OK,
    };
    shown(shared, user, id, status).await
}

/// The setup that the user has changed on the page. It is compared once more when the
/// change is saved.
async fn seen(
    shared: &Shared,
    look: &Look,
    id: &str,
    input: &SetupInput,
) -> Result<SavedSetup, ApiError> {
    let missing = || ApiError::bad_setup("version", "Say which version of the setup you changed.");
    let version = input.version.as_ref().ok_or_else(missing)?;
    let saved = shared.desk.store.saved_setup(&look.user, id).await?;
    let saved = saved.ok_or_else(ApiError::not_found)?;
    if look.version_of(&saved) != *version {
        return Err(Refusal::from(ChangeError::Changed).into());
    }
    // That the lead is another one says more than what is wrong with that one.
    if look.numbers.find(&input.lead) != Some(&saved.setup.lead) {
        return Err(Refusal::from(ChangeError::OtherLead(saved.setup.lead)).into());
    }
    Ok(saved)
}

/// An account that was linked just now is known to Cirrus only.
async fn known_to(shared: &Shared, user: &str, input: &SetupInput) -> Result<Look, ApiError> {
    let look = Look::at(shared, user).await?;
    if input.is_known_to(&look.numbers) {
        return Ok(look);
    }
    let views = shared.desk.read_accounts(user).await?;
    Ok(look.with_accounts(&views))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Deleted {
    /// Accounts whose loss of today does not count any more, because nobody knows a
    /// price of what they hold.
    loss_not_kept: Vec<String>,
}

pub async fn remove(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    apart(async move { deleted(&shared, &user, &id, leave_open).await }).await
}

async fn deleted(
    shared: &Shared,
    user: &str,
    id: &str,
    leave_open: bool,
) -> Result<Response, ApiError> {
    if !shared.desk.store.is_there(user, id).await? {
        return Err(ApiError::not_found());
    }
    let done = shared.desk.runner.delete_setup(user, id, leave_open).await;
    let done = match done {
        Ok(done) => done,
        Err(error) => return Err(refused(shared, user, id, error.into()).await),
    };
    tracing::info!(setup_id = id, "a setup was deleted");
    shared.starts.forget(user, id);
    let look = Look::at(shared, user).await?;
    let accounts = done.without_price.iter().chain(&done.day_unreadable);
    ok(&Deleted {
        loss_not_kept: accounts.map(|id| look.numbers.id(id)).collect(),
    })
}
