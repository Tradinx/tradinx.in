//! More than one alert can name units of the same position: an exit without an answer
//! has its own, and so have an earlier book and another setup. The account has only one
//! position for all of them, so whoever has exited some must not count those for each
//! alert once more. One sentence says how many they are together. It is added when the
//! alerts are read or told, because every other alert that begins or ends changes it.

use super::{Cause, KINDS};
use crate::alerts::{Alert, AlertKind};

/// How an older version began a text that was not the only one.
const OLD_START: &str = "These units come in addition to ";

/// The sentences for an alert with these texts, `own`, while `open` are all texts of
/// all open alerts, those included. None when nothing else names units of the position.
pub fn in_all(own: &[Alert], open: &[Alert]) -> Option<String> {
    let of_a_side = [false, true].map(|is_sold| of_side(own, open, is_sold));
    let sentences: Vec<String> = of_a_side.into_iter().flatten().collect();
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

/// Nobody takes sold units for bought ones, and the two never add up.
fn of_side(own: &[Alert], open: &[Alert], is_sold: bool) -> Option<String> {
    let is_meant = |alert: &&Alert| alert.is_sold == is_sold && names_open_units(alert);
    let own: Vec<&Alert> = own.iter().filter(is_meant).collect();
    let first = own.first()?;
    let is_there = |alert: &&Alert| alert.account == first.account && alert.key == first.key;
    let all: Vec<&Alert> = open.iter().filter(is_meant).filter(is_there).collect();
    if all.len() < 2 {
        return None;
    }
    let who = match all.len() > own.len() {
        true => "This alert and the others that are open for this position name",
        false => "This alert names",
    };
    let (exited, exit) = match is_sold {
        true => ("bought back", "buy back"),
        false => ("exited", "exit"),
    };
    // Nobody may have worked out how many an earlier book has left.
    let units: Option<i64> = all.iter().map(|alert| alert.units).sum();
    let units = match (units, is_sold) {
        (Some(units), false) => format!("{units} units in all"),
        (Some(units), true) => format!("{units} sold units in all"),
        (None, _) => "different units".to_string(),
    };
    // One of them can say to choose "Done" first.
    let how = match all.len() > own.len() {
        true => ", for each alert as it says",
        false => "",
    };
    Some(format!(
        "{who} {units}. Count what you have {exited} already against all of them, and {exit} only \
         the rest{how}."
    ))
}

/// Units that the user must leave to an order are not for them to count.
fn names_open_units(alert: &Alert) -> bool {
    let is_about_open = KINDS.contains(&alert.kind) && alert.kind != AlertKind::LeftBehindClosed;
    let is_for_the_user = alert.cause.as_ref().is_none_or(Cause::is_for_the_user);
    is_about_open && is_for_the_user && alert.is_worked_out() && !alert.is_over()
}

/// A text as the rules have written it, also from the older version.
pub fn bare(text: &str) -> &str {
    match text.strip_prefix(OLD_START) {
        Some(rest) => rest.find(". ").map_or(text, |at| &rest[at + 2..]),
        None => text,
    }
}
