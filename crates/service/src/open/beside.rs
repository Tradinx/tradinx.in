//! More than one alert can name units of the same position: an exit without an
//! answer has its own, and so has a book from before. Whoever has exited those of
//! one alert must not take the ones of the next for them, so each text begins with
//! a sentence about the others.
//!
//! The rules know nothing of it: they get the texts without it, see `bare`.

use super::{is_about_the_same, KINDS};
use crate::alerts::{Alert, AlertKind};

const START: &str = "These units come in addition to ";

/// The open alerts as the rules have written them.
pub fn bare(open: &[Alert]) -> Vec<Alert> {
    let bare = open.iter().map(|alert| Alert {
        text: parts(&alert.text).1.to_string(),
        ..alert.clone()
    });
    bare.collect()
}

/// What is to be saved of `changed`, and those of `open` that name units besides
/// them now. `open` are the alerts of the setup as they are saved.
pub fn told_apart(open: &[Alert], changed: &[Alert]) -> (Vec<Alert>, Vec<Alert>) {
    let is_kept = |old: &&Alert| !changed.iter().any(|new| is_about_the_same(new, old));
    let kept: Vec<&Alert> = open.iter().filter(is_kept).collect();
    let now: Vec<&Alert> = kept.iter().copied().chain(changed).collect();
    let told = |alert: &Alert| {
        let before = open.iter().find(|old| is_about_the_same(old, alert));
        beside(alert, before, &now)
    };
    let kept = kept.into_iter().map(|old| (old, told(old)));
    let reworded = kept.filter(|(old, new)| old.text != new.text);
    (
        changed.iter().map(told).collect(),
        reworded.map(|(_, new)| new).collect(),
    )
}

/// Once the user has marked the other alert as done, these units are still not the
/// same ones, so the sentence of `before` stays. With another number of units they
/// can be.
fn beside(alert: &Alert, before: Option<&Alert>, open: &[&Alert]) -> Alert {
    let (_, text) = parts(&alert.text);
    let before = before.filter(|before| before.units == alert.units);
    let before = || before.map_or("", |before| parts(&before.text).0);
    let sentence = match names_open_units(alert) {
        true => about_others(alert, open).unwrap_or_else(|| before().to_string()),
        false => String::new(),
    };
    Alert {
        text: sentence + text,
        ..alert.clone()
    }
}

fn about_others(alert: &Alert, open: &[&Alert]) -> Option<String> {
    let is_other = |other: &&&Alert| {
        let is_same_place = other.account == alert.account && other.key == alert.key;
        // Nobody takes sold units for bought ones, and the two never add up.
        let is_same_side = other.is_sold == alert.is_sold;
        is_same_place && is_same_side && names_open_units(other) && !is_about_the_same(other, alert)
    };
    let others: Vec<_> = open.iter().filter(is_other).collect();
    let name = match others.len() {
        0 => return None,
        1 => "another alert names",
        _ => "other alerts name",
    };
    // Nobody may have worked out how many an earlier book has left.
    let units: Option<i64> = others.iter().map(|other| other.units).sum();
    let units = units.map_or("those".to_string(), |units| format!("the {units}"));
    Some(format!("{START}{units} that {name}. "))
}

/// The sentence about the others, and all that comes after it.
fn parts(text: &str) -> (&str, &str) {
    let end = match text.starts_with(START) {
        true => text.find(". ").map_or(0, |at| at + 2),
        false => 0,
    };
    text.split_at(end)
}

fn names_open_units(alert: &Alert) -> bool {
    let is_about_open = KINDS.contains(&alert.kind) && alert.kind != AlertKind::LeftBehindClosed;
    is_about_open && alert.is_worked_out() && !alert.is_over()
}
