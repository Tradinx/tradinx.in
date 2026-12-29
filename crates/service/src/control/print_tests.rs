use chrono::DateTime;
use rust_decimal_macros::dec;

use super::*;
use crate::alerts::AlertKind;
use crate::control::wire::Reason;

fn at() -> DateTime<Utc> {
    "2027-01-15T05:00:07Z".parse().unwrap()
}

fn copy_row(state: CopyState) -> CopyRow {
    CopyRow {
        id: "c1".into(),
        at: at(),
        setup_id: "S1".into(),
        follower: "F1".into(),
        is_entry: true,
        side: Side::Buy,
        instrument: "I1".into(),
        units: 75,
        filled_units: 50,
        average_price: Some(dec!(100.50)),
        state,
        reason: Some(SkipReason::OnlyPaper),
        message: Some("no margin\u{1b}[2J\nnow".into()),
    }
}

#[test]
fn a_copy_is_one_line_with_what_became_of_it() {
    let begin = "15 Jan 10:30:07  S1  F1  entry: buy 75 of I1  ";
    for (state, end) in [
        (CopyState::Pending, "waiting"),
        (CopyState::Sent, "sent, 50 filled at 100.5"),
        (CopyState::Copied, "copied 50 at 100.5"),
        (
            CopyState::PartlyCopied,
            "copied only 50 at 100.5: no margin [2J now",
        ),
        (
            CopyState::Skipped,
            "skipped: it is not known to be a paper account, and only those are copied to",
        ),
        (CopyState::Rejected, "refused: no margin [2J now"),
        (CopyState::Unknown, "nobody knows whether it was placed"),
    ] {
        let lines = copies(&[copy_row(state)]);
        assert_eq!(lines, [("c1".to_string(), format!("{begin}{end}"))]);
    }
}

/// Somebody who tries it in the evening must not look for a fault.
#[test]
fn an_entry_after_closing_says_so() {
    let row = CopyRow {
        reason: Some(SkipReason::MarketClosed),
        ..copy_row(CopyState::Skipped)
    };
    let shown = &copies(&[row])[0].1;
    assert!(shown.ends_with("skipped: the market is closed, as far as TradinX knows"));
}

/// A name that somebody else chose must not write on the terminal.
#[test]
fn no_text_from_outside_controls_the_terminal() {
    let row = AccountRow {
        id: "A1".into(),
        broker: None,
        name: Some("x\u{1b}]0;y\u{7}\nA9  paper".into()),
        is_logged_in: true,
        can_lead: false,
        not_a_follower: vec!["one".into(), "two".into()],
    };
    let shown = answer(&Answer::Accounts(vec![row]));
    assert_eq!(shown.lines().count(), 2, "{shown}");
    assert!(!shown.chars().any(|c| c.is_control() && c != '\n'));
    assert!(shown.contains("not known") && shown.contains("no: one, and two"));
    let refusal = Refusal::new(Reason::Failed, "a\u{1b}[1mb");
    assert_eq!(answer(&Answer::Refused(refusal)), "a [1mb");
}

#[test]
fn a_refusal_names_the_field_and_the_users() {
    let refusal = Refusal {
        field: Some("followers[0].max_lots".into()),
        users: vec!["u1".into(), "u2".into()],
        ..Refusal::new(Reason::BadSetup, "Too few.")
    };
    let shown = answer(&Answer::Refused(refusal));
    assert_eq!(shown, "followers[0].max_lots: Too few. Users: u1, u2.");
}

#[test]
fn an_alert_shows_all_of_its_text() {
    let row = AlertRow {
        kind: AlertKind::ExitNeeded,
        setup_id: Some("S1".into()),
        account: Some("F1".into()),
        text: "75 units are open. Exit them.".into(),
        first_at: at(),
        at: at(),
    };
    let shown = answer(&Answer::Alerts(vec![row]));
    assert_eq!(
        shown,
        "15 Jan 10:30:07  setup S1: 75 units are open. Exit them."
    );
}
