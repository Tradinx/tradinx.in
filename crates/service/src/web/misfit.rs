//! The numbers of an account that do not fit with what the setups count, and the yes of
//! the user to exactly these.

use tradinx_core::{InstrumentId, PositionKey};

use super::errors::{ApiError, IsNow};
use super::labels::Known;
use super::look::{labels_of, Look};
use super::views::open_units;
use super::Shared;
use crate::run::{Place, Unfit};

/// What a user is asked about, for example one button of one alert.
pub struct Question<'a> {
    pub look: &'a Look,
    pub about: String,
    /// What the browser has sent back.
    pub numbers_seen: Option<&'a str>,
}

impl Question<'_> {
    /// The browser gets no more than this of what must be the same again, so it cannot
    /// say yes to numbers that nobody has shown. None when they could not be read.
    fn stamp(&self, places: Option<&[Unfit]>) -> String {
        let asked = format!("{}/{places:?}", self.about);
        self.look.numbers.opaque("misfit", &asked)
    }

    /// True when the user has seen these and says yes.
    pub fn is_answered(&self, places: Option<&[Unfit]>) -> bool {
        self.numbers_seen == Some(self.stamp(places).as_str())
    }

    /// `text` says it in words.
    pub async fn ask(
        &self,
        shared: &Shared,
        places: &[Unfit],
        text: impl Fn(Vec<Unfit>) -> String,
    ) -> ApiError {
        let held: Vec<_> = places.iter().map(held).collect();
        let labels = labels_of(shared, &self.look.user, &held).await;
        let named = places.iter().map(|place| named(place, &labels)).collect();
        ApiError {
            units: Some(open_units(&held, &self.look.numbers, &labels)),
            ..self.asked(Some(places), &text(named))
        }
    }

    /// The same when the account could not be read.
    pub fn ask_unread(&self, text: impl ToString) -> ApiError {
        self.asked(None, &text.to_string())
    }

    fn asked(&self, places: Option<&[Unfit]>, text: &str) -> ApiError {
        let numbers = IsNow::Numbers(self.stamp(places));
        ApiError::does_not_fit(self.look.text(text)).with(Some(numbers))
    }
}

fn held(place: &Unfit) -> Place {
    Place {
        account: place.account.clone(),
        key: place.key.clone(),
        units: place.holds,
        lot_size: None,
    }
}

/// For a text: with the name of the instrument.
fn named(place: &Unfit, labels: &Known) -> Unfit {
    let instrument = labels.name(&place.key.instrument);
    Unfit {
        key: PositionKey {
            instrument: InstrumentId(instrument.to_string()),
            ..place.key.clone()
        },
        ..place.clone()
    }
}
