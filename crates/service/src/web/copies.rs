//! What was copied, by day.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::extract::{RawQuery, State};
use axum::Extension;
use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{Copy, CopyKind, CopyState, InstrumentId, Side};
use url::form_urlencoded;

use super::errors::ApiError;
use super::guard::User;
use super::labels::Known;
use super::look::Look;
use super::views::{camel, lots, price};
use super::{ok, Answer, Shared};
use crate::india;
use crate::run::saved_price;
use crate::store::{Asked, OfTheLead, Page, Place};

const A_PAGE: usize = 100;
/// Beside a setup.
const NEWEST: usize = 50;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyView {
    id: String,
    at: DateTime<Utc>,
    setup: String,
    account: String,
    is_entry: bool,
    side: &'static str,
    instrument: String,
    name: String,
    units: i64,
    lots: Option<Decimal>,
    filled_units: i64,
    /// Of the lead's own fill. None when nobody knows it.
    lead_units: Option<i64>,
    lead_lots: Option<Decimal>,
    price: Option<Decimal>,
    lead_price: Option<Decimal>,
    delay_ms: Option<i64>,
    state: &'static str,
    reason: Option<String>,
    text: Option<String>,
    lead_fill: String,
}

#[derive(Serialize)]
struct Rows {
    rows: Vec<CopyView>,
    next: Option<String>,
}

const STATES: [(&str, &[CopyState]); 6] = [
    ("waiting", &[CopyState::Pending, CopyState::Sent]),
    ("copied", &[CopyState::Copied]),
    ("partlyCopied", &[CopyState::PartlyCopied]),
    ("skipped", &[CopyState::Skipped]),
    ("rejected", &[CopyState::Rejected]),
    ("notKnown", &[CopyState::Unknown]),
];

fn state_name(state: CopyState) -> &'static str {
    match state {
        CopyState::Pending | CopyState::Sent => "waiting",
        CopyState::Copied => "copied",
        CopyState::PartlyCopied => "partlyCopied",
        CopyState::Skipped => "skipped",
        CopyState::Rejected => "rejected",
        CopyState::Unknown => "notKnown",
    }
}

pub async fn list(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    RawQuery(query): RawQuery,
) -> Answer {
    let query = query.unwrap_or_default();
    // An empty value is one that was not chosen.
    let fields = form_urlencoded::parse(query.as_bytes()).filter(|(_, value)| !value.is_empty());
    let fields: HashMap<_, _> = fields.collect();
    let field = |name: &str| fields.get(name).map(|value| value.as_ref());

    let now = shared.desk.clock.now();
    let day = field("day").map_or(Ok(india::day(now)), day)?;
    let (from, until) = hours_of(day).ok_or_else(bad_day)?;
    let states = field("state").map_or(Ok(Vec::new()), states)?;
    let before = field("before").map(place).transpose()?;
    let look = Look::at(&shared, &user).await?;
    let follower = match field("account") {
        None => None,
        Some(id) => match look.numbers.find(id) {
            Some(account) => Some(account.clone()),
            // Nothing was ever copied to it.
            None => {
                return ok(&Rows {
                    rows: Vec::new(),
                    next: None,
                })
            }
        },
    };
    let asked = Asked {
        from,
        until,
        setup_id: field("setup").map(String::from),
        follower,
        states,
        before,
        most: A_PAGE,
    };
    let page = shared.desk.store.page_of_copies(&user, &asked).await?;
    let next = page.next.as_ref().map(cursor);
    ok(&Rows {
        rows: views(&shared, &look, &page).await?,
        next,
    })
}

pub async fn newest_of_today(
    shared: &Shared,
    look: &Look,
    setup_id: &str,
) -> Result<Vec<CopyView>, ApiError> {
    let today = india::day(shared.desk.clock.now());
    let (from, until) = hours_of(today).ok_or_else(bad_day)?;
    let asked = Asked {
        from,
        until,
        setup_id: Some(setup_id.to_string()),
        follower: None,
        states: Vec::new(),
        before: None,
        most: NEWEST,
    };
    let page = shared.desk.store.page_of_copies(&look.user, &asked).await?;
    views(shared, look, &page).await
}

/// From midnight to midnight in India.
fn hours_of(day: NaiveDate) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    Some((india::start_of(day), india::start_of(day.succ_opt()?)))
}

fn bad_day() -> ApiError {
    ApiError::bad_question("Give the day as YYYY-MM-DD.").at("day")
}

fn day(text: &str) -> Result<NaiveDate, ApiError> {
    // Not further than any date that the database can hold.
    let is_short = text.len() == "2027-01-15".len();
    let day = text.parse().ok().filter(|_| is_short);
    day.ok_or_else(bad_day)
}

fn states(name: &str) -> Result<Vec<CopyState>, ApiError> {
    let known = STATES.iter().find(|(own, _)| *own == name);
    let known = known.map(|(_, states)| states.to_vec());
    known.ok_or_else(|| ApiError::bad_question("There is no such state.").at("state"))
}

/// Only the service reads it again.
fn cursor(place: &Place) -> String {
    let place = serde_json::to_vec(place).unwrap_or_default();
    BASE64_URL_SAFE_NO_PAD.encode(place)
}

fn place(cursor: &str) -> Result<Place, ApiError> {
    let place = BASE64_URL_SAFE_NO_PAD.decode(cursor).ok();
    let place = place.and_then(|place| serde_json::from_slice(&place).ok());
    place.ok_or_else(|| ApiError::bad_question("There is no such page.").at("before"))
}

async fn views(shared: &Shared, look: &Look, page: &Page) -> Result<Vec<CopyView>, ApiError> {
    let copies = &page.copies;
    let fills: BTreeSet<_> = copies.iter().map(|copy| copy.fill_id.as_str()).collect();
    let fills = shared.desk.store.of_the_lead(&look.user, &fills).await?;
    let fills = with_late_prices(shared, &look.user, fills).await;
    let instruments: BTreeSet<InstrumentId> = copies
        .iter()
        .map(|copy| copy.key.instrument.clone())
        .collect();
    let labels = shared.labels.of(&look.user, instruments).await;
    let view = |copy| view(copy, look, &labels, &fills);
    Ok(copies.iter().map(view).collect())
}

/// The first fill of a contract is saved before its price is known. The book has it
/// then, as the average of the whole order, for as long as it remembers the order.
async fn with_late_prices(
    shared: &Shared,
    user: &str,
    fills: BTreeMap<String, OfTheLead>,
) -> BTreeMap<String, OfTheLead> {
    let without = fills.values().filter(|fill| fill.price.is_none());
    let setups: BTreeSet<_> = without.map(|fill| fill.setup_id.clone()).collect();
    let mut books = BTreeMap::new();
    for id in setups {
        // Only a price is missing without it.
        if let Ok(Some(book)) = shared.desk.store.book(user, &id).await {
            books.insert(id, book);
        }
    }
    let priced = fills.into_iter().map(|(id, fill)| {
        let book = books.get(&fill.setup_id);
        let late = || book.and_then(|book| saved_price(book, &fill.order_id));
        let price = fill.price.or_else(late);
        (id, OfTheLead { price, ..fill })
    });
    priced.collect()
}

fn view(copy: &Copy, look: &Look, labels: &Known, fills: &BTreeMap<String, OfTheLead>) -> CopyView {
    let fill = fills.get(&copy.fill_id);
    let delay = fill.and_then(|fill| fill.at).zip(copy.sent_at);
    // The clock of a broker can be ahead of ours.
    let delay = delay.map(|(filled, sent)| (sent - filled).num_milliseconds());
    let text = copy.message.as_deref();
    CopyView {
        id: look.numbers.opaque("copy", &copy.id),
        at: copy.created_at,
        setup: copy.setup_id.clone(),
        account: look.numbers.id(&copy.follower),
        is_entry: matches!(copy.kind, CopyKind::Entry { .. }),
        side: match copy.side {
            Side::Buy => "buy",
            Side::Sell => "sell",
        },
        instrument: copy.key.instrument.0.clone(),
        name: labels.name(&copy.key.instrument).to_string(),
        units: copy.units,
        lots: lots(copy.units, Some(copy.lot_size)),
        filled_units: copy.filled_units,
        lead_units: fill.map(|fill| fill.units),
        lead_lots: fill.and_then(|fill| lots(fill.units, Some(copy.lot_size))),
        price: copy.average_price.map(price),
        lead_price: fill.and_then(|fill| fill.price).map(price),
        delay_ms: delay.filter(|delay| *delay >= 0),
        state: state_name(copy.state),
        reason: copy.reason.as_ref().map(camel),
        text: text.map(|text| look.text(text)),
        lead_fill: look.numbers.opaque("fill", &copy.fill_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_that_is_asked_for_is_the_one_that_is_shown() {
        for (name, states) in STATES {
            assert!(states.iter().all(|state| state_name(*state) == name));
        }
    }
}
