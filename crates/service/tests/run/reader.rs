//! A user who does exactly what a text says, and knows no more than it.

use tradinx::alerts::AlertKind;
use tradinx::run::{Done, DoneError, Says};
use tradinx_core::Side;

use crate::done::done;
use crate::house::*;

const ALL_OF_THEM: &str = " units in all. Count what you have ";
const NOT_AMONG: &str = "Units that you have marked as done already are not among them.";

/// What they have exited in the broker's app so far.
#[derive(Default)]
pub struct Reader {
    /// For alerts that they have marked as done since.
    marked: i64,
    /// Without those.
    exited: i64,
}

impl Reader {
    /// One who has exited `units` before anything asked for it.
    pub fn has_exited(units: i64) -> Reader {
        Reader {
            exited: units,
            ..Reader::default()
        }
    }

    /// Trades by hand for the open alert of this kind, which must name `units`, and
    /// marks it as done.
    pub async fn ends(&mut self, house: &House, service: &Service, kind: AlertKind, units: i64) {
        let text = self.reads(house, kind, units).await;
        let is_done_first =
            text.contains("choose \"Done\" instead") || text.contains("choose \"Done\" first: ");
        if is_done_first {
            self.is_done(house, service, kind).await;
            self.trades(house, &text, units);
        } else {
            self.trades(house, &text, units);
            house.looked_at().await;
            self.is_done(house, service, kind).await;
        }
        let covered = self.exited.min(units);
        self.exited -= covered;
        self.marked += covered;
    }

    /// The same, but they mark nothing as done.
    pub async fn only_trades(&mut self, house: &House, kind: AlertKind, units: i64) {
        let text = self.reads(house, kind, units).await;
        self.trades(house, &text, units);
    }

    async fn reads(&self, house: &House, kind: AlertKind, units: i64) -> String {
        let named = format!(" {units} units of I1 in account F1");
        let (is_there, what) = (&named, format!("{kind:?} does not name {units}"));
        let is_named = || async move {
            let told = house.alert(kind).await;
            told.is_some_and(|told| {
                format!(" {}", told.alert.text).contains(is_there)
                    || adds_up(&told.alert.text, units)
            })
        };
        house.pass_until(&what, is_named).await;
        house.alert(kind).await.unwrap().alert.text
    }

    /// They believe that what they have exited before is part of what is named, unless
    /// the text says something else. Whoever is not told that units were sold sells them.
    fn trades(&mut self, house: &House, text: &str, units: i64) {
        let exited = match text.contains(NOT_AMONG) {
            true => self.exited,
            false => self.exited + self.marked,
        };
        let says_so = [
            "yourself already, only choose \"Done\"",
            "Those that you have closed yourself already need nothing more",
            "exited any of them in your broker's app already",
            "bought back any of them in your broker's app already",
            "as far as they are still open",
        ];
        let rest = match in_all(text) {
            Some(all) => units.min(all - exited),
            None if says_so.iter().any(|part| text.contains(part)) => units - exited,
            None => units,
        };
        let side = match text.contains("(sold, to be bought back)") {
            true => Side::Buy,
            false => Side::Sell,
        };
        if rest > 0 {
            house.lead_of("F1", INSTRUMENT, side, rest);
            self.exited += rest;
        }
    }

    /// Units of their own do not fit the numbers, so they are asked again.
    async fn is_done(&self, house: &House, service: &Service, kind: AlertKind) {
        let mut answer = done(house, service, kind, Says::Gone).await;
        if let Err(DoneError::DoesNotFit(_) | DoneError::PositionUnknown) = answer {
            answer = done(house, service, kind, Says::GoneForSure).await;
        }
        assert_eq!(answer, Ok(Done::default()), "{kind:?}");
    }
}

/// The number of the sentence about all alerts of the position.
fn in_all(text: &str) -> Option<i64> {
    let text = text.replace(" sold units in all.", " units in all.");
    let (before, _) = text.split_once(ALL_OF_THEM)?;
    before.rsplit(' ').next()?.parse().ok()
}

/// True when the texts of one alert name so many together, and no other alert does.
fn adds_up(text: &str, units: i64) -> bool {
    text.contains("This alert names") && in_all(text) == Some(units)
}
