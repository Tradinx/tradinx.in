//! Answers as text for a person. Times are in India time.

use std::fmt::Write;

use chrono::{DateTime, Utc};
use tradinx_core::{CopyState, FollowerState, Side, SkipReason};

use super::wire::{
    AccountRow, AlertRow, Answer, Applied, CopyRow, FollowerRow, Refusal, SetupRow, ShownState,
};
use crate::india;
use crate::run::LeftOpen;

const HEADINGS: [&str; 6] = [
    "ACCOUNT",
    "BROKER",
    "NAME",
    "LOGGED IN",
    "CAN LEAD",
    "CAN FOLLOW",
];

/// What a line is about, and the line. While something is watched, a line is
/// shown again only when it has changed.
pub type Line = (String, String);

/// Everything in an answer that is no list to watch.
pub fn answer(answer: &Answer) -> String {
    let text = match answer {
        Answer::Began => "It has begun.".to_string(),
        Answer::Accounts(rows) => accounts(rows),
        Answer::Setups(rows) if rows.is_empty() => "There is no setup.".to_string(),
        Answer::Setups(rows) => rows.iter().map(setup).collect::<Vec<_>>().join("\n"),
        Answer::Copies(rows) if rows.is_empty() => "Nothing was copied yet.".to_string(),
        Answer::Copies(rows) => join(&copies(rows)),
        Answer::Alerts(rows) if rows.is_empty() => "No alert is open.".to_string(),
        Answer::Alerts(rows) => join(&alerts(rows)),
        Answer::TurnedOn {
            not_logged_in,
            loss_not_kept,
        } => turned_on(not_logged_in, loss_not_kept),
        Answer::TurnedOff {
            was_on,
            has_ended_a_start,
            left_open,
        } => turned_off(*was_on, *has_ended_a_start, left_open),
        Answer::Applied { setup_id, how } => applied(setup_id, *how),
        Answer::Refused(refusal) => refused(refusal),
    };
    clean_lines(&text)
}

fn join(lines: &[Line]) -> String {
    let texts: Vec<_> = lines.iter().map(|(_, text)| text.as_str()).collect();
    texts.join("\n")
}

/// Texts of a broker or of Cirrus are shown too, and must not change what the
/// terminal does.
fn clean(text: &str) -> String {
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    text.chars().map(plain).collect()
}

fn clean_lines(text: &str) -> String {
    text.lines().map(clean).collect::<Vec<_>>().join("\n")
}

fn time(at: DateTime<Utc>) -> String {
    india::local(at).format("%d %b %H:%M:%S").to_string()
}

fn yes_or_no(is_so: bool) -> &'static str {
    match is_so {
        true => "yes",
        false => "no",
    }
}

fn accounts(rows: &[AccountRow]) -> String {
    if rows.is_empty() {
        return "No account is linked in Cirrus.".to_string();
    }
    let cells = rows.iter().map(|row| {
        let can_follow = match row.not_a_follower.is_empty() {
            true => "yes".to_string(),
            false => format!("no: {}", row.not_a_follower.join(", and ")),
        };
        [
            clean(&row.id),
            clean(row.broker.as_deref().unwrap_or("not known")),
            clean(row.name.as_deref().unwrap_or("-")),
            yes_or_no(row.is_logged_in).to_string(),
            yes_or_no(row.can_lead).to_string(),
            clean(&can_follow),
        ]
    });
    let headings = [HEADINGS.map(String::from)];
    let table: Vec<_> = headings.into_iter().chain(cells).collect();
    let width = |column: usize| table.iter().map(|row| row[column].chars().count()).max();
    let widths: Vec<_> = (0..HEADINGS.len())
        .map(|column| width(column).unwrap_or(0))
        .collect();
    let line = |row: &[String; 6]| {
        let cells = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:width$}"));
        cells.collect::<Vec<_>>().join("  ").trim_end().to_string()
    };
    table.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn setup(row: &SetupRow) -> String {
    let id = row.id.as_deref().unwrap_or("without a readable id");
    let mut text = match row.state {
        ShownState::Off => format!("Setup {id}: off"),
        ShownState::On => format!("Setup {id}: on"),
        ShownState::Paused => format!("Setup {id}: paused: exits are copied, and no new entries"),
        ShownState::BeingTurnedOff => {
            format!("Setup {id}: is being turned off. Nothing is copied or exited any more")
        }
        ShownState::Unreadable => unreadable(id),
    };
    if let Some(lead) = &row.lead {
        let _ = write!(text, "\n  lead {lead}");
    }
    if let Some(time) = row.combine_ms {
        let _ = write!(
            text,
            "\n  orders of the lead within {time} ms are copied as one"
        );
    }
    for follower in &row.followers {
        // Writing to a text always works.
        let _ = write!(text, "\n  follower {}", follower_text(follower));
        if let Some(why) = &follower.left_out {
            let _ = write!(text, "\n    {why}");
        }
    }
    if !row.left_open.open.is_empty() {
        let _ = write!(text, "\n  these copied units count as open: ");
        text.push_str(&row.left_open.open.join(", "));
    }
    // It has said so already.
    let notes = match row.state {
        ShownState::Unreadable => Vec::new(),
        ShownState::On | ShownState::Paused => row.left_open.notes(true),
        ShownState::Off | ShownState::BeingTurnedOff => row.left_open.notes(false),
    };
    for note in notes {
        let _ = write!(text, "\n  {note}");
    }
    text
}

pub fn unreadable(setup_id: &str) -> String {
    format!("Setup {setup_id} cannot be read. Which copied units are open in it is not known.")
}

fn follower_text(row: &FollowerRow) -> String {
    let state = match &row.state {
        FollowerState::On => "on".to_string(),
        FollowerState::Paused { until: None } => "paused".to_string(),
        FollowerState::Paused { until: Some(day) } => format!("paused until {day}"),
        FollowerState::Stopped => "stopped".to_string(),
        FollowerState::Leaving { .. } => "being exited, stops after that".to_string(),
    };
    let size = match (row.multiplier, row.fixed_lots) {
        (Some(multiplier), _) => format!("{multiplier} times the lead"),
        (None, Some(lots)) => format!("{lots} lots for each order"),
        (None, None) => "no size".to_string(),
    };
    format!(
        "{}: {state}, {size}, {}, {}, {}, {}",
        row.account,
        limit(
            row.max_lots,
            |lots| format!("at most {lots} lots open"),
            "any number of lots open"
        ),
        limit(
            row.daily_loss,
            |loss| format!("daily loss {loss}"),
            "no daily loss limit"
        ),
        limit(
            row.max_delay_secs,
            |secs| format!("at most {secs} s late"),
            "however late"
        ),
        limit(
            row.max_gap_pct,
            |gap| format!("price gap at most {gap} %"),
            "at any price"
        ),
    )
}

fn limit<T>(limit: Option<T>, words: impl Fn(T) -> String, none: &str) -> String {
    limit.map_or_else(|| none.to_string(), words)
}

pub fn copies(rows: &[CopyRow]) -> Vec<Line> {
    let line = |row: &CopyRow| (row.id.clone(), clean(&copy(row)));
    rows.iter().map(line).collect()
}

fn copy(row: &CopyRow) -> String {
    let kind = match row.is_entry {
        true => "entry",
        false => "exit",
    };
    let side = match row.side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    };
    format!(
        "{}  {}  {}  {kind}: {side} {} of {}  {}",
        time(row.at),
        row.setup_id,
        row.follower,
        row.units,
        row.instrument,
        result(row)
    )
}

fn result(row: &CopyRow) -> String {
    let price = row.average_price;
    let price = price.map_or(String::new(), |price| format!(" at {}", price.normalize()));
    let message = row.message.as_ref();
    let message = message.map_or(String::new(), |text| format!(": {text}"));
    match row.state {
        CopyState::Pending => "waiting".to_string(),
        CopyState::Sent => format!("sent, {} filled{price}", row.filled_units),
        CopyState::Copied => format!("copied {}{price}", row.filled_units),
        CopyState::PartlyCopied => {
            format!("copied only {}{price}{message}", row.filled_units)
        }
        CopyState::Skipped => {
            let reason = row.reason.map_or("no reason is known", reason);
            format!("skipped: {reason}")
        }
        CopyState::Rejected => format!("refused{message}"),
        CopyState::Unknown => "nobody knows whether it was placed".to_string(),
    }
}

fn reason(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::SetupPaused => "the setup is paused or off",
        SkipReason::FollowerPaused => "the follower is paused",
        SkipReason::FollowerStopped => "the follower is stopped",
        SkipReason::LoginNeeded => "the account is not logged in",
        SkipReason::SegmentOff => "this segment is not copied",
        SkipReason::ProductOff => "this product is not copied",
        SkipReason::ProductNotSupported => "units with broker funding (MTF) are not copied",
        SkipReason::TooLate => "it was too late",
        SkipReason::MarketClosed => "the market was closed",
        SkipReason::NoPrice => "the price of the lead is not known",
        SkipReason::PriceMoved => "the price moved too far",
        SkipReason::HoldsOtherSide => "the account still holds the other side",
        SkipReason::MaxLots => "too many lots would be open",
        SkipReason::DailyLoss => "the daily loss is reached",
        SkipReason::BelowOneLot => "it is less than one lot",
        SkipReason::DayUnreadable => "nobody knows what the account has lost today",
        SkipReason::LeadPositionUnclear => {
            "the lead does not hold what its orders say, and an alert asks about it"
        }
        SkipReason::CoverMissed => {
            "the account did not get the bought option that limits the loss of this one"
        }
        SkipReason::AlreadyFlat => "nothing was left to exit",
        SkipReason::PositionTurned => "the account holds the other side, not from copying",
        SkipReason::TurnedOnAgain => "the setup was turned on again meanwhile",
        SkipReason::ClosedBefore => "the units were closed before",
        SkipReason::OnlyPaper => {
            "it is not known to be a paper account, and only those are copied to"
        }
    }
}

pub fn alerts(rows: &[AlertRow]) -> Vec<Line> {
    let line = |row: &AlertRow| {
        let about = format!("{:?} {:?} {}", row.kind, row.account, row.first_at);
        let setup = row.setup_id.as_ref();
        let setup = setup.map_or(String::new(), |id| format!("setup {id}: "));
        (
            about,
            clean(&format!("{}  {setup}{}", time(row.at), row.text)),
        )
    };
    rows.iter().map(line).collect()
}

fn turned_on(not_logged_in: &[String], loss_not_kept: &[String]) -> String {
    let on = "The setup is on. New trades of the lead are copied from now on.".to_string();
    let away = (!not_logged_in.is_empty()).then(|| {
        format!(
            "Not logged in to the broker: {}. Nothing is copied to them until they are.",
            not_logged_in.join(", ")
        )
    });
    let lost = (!loss_not_kept.is_empty()).then(|| {
        format!(
            "What these have lost today before this is not known, and does not count for their \
             daily loss: {}.",
            loss_not_kept.join(", ")
        )
    });
    let texts: Vec<_> = [on].into_iter().chain(away).chain(lost).collect();
    texts.join("\n")
}

fn turned_off(was_on: bool, has_ended_a_start: bool, left_open: &LeftOpen) -> String {
    let off = match (was_on, has_ended_a_start) {
        (true, _) => "The setup is off. Nothing is copied any more.",
        (false, true) => "The setup is off. It is not turned on any more.",
        (false, false) => "The setup was off already.",
    };
    let open = (!left_open.open.is_empty()).then(|| {
        format!(
            "These copied units count as open, and nobody exits them for you: {}.",
            left_open.open.join(", ")
        )
    });
    let texts = [off.to_string()].into_iter().chain(open);
    let texts: Vec<_> = texts.chain(left_open.notes(false)).collect();
    texts.join("\n")
}

fn applied(setup_id: &str, how: Applied) -> String {
    match how {
        Applied::Created => format!("Setup {setup_id} was created. It is off."),
        Applied::Changed => {
            format!("Setup {setup_id} was changed. This counts from the next entry.")
        }
        Applied::Same => format!("Setup {setup_id} is like that already."),
    }
}

fn refused(refusal: &Refusal) -> String {
    let field = refusal.field.as_ref();
    let field = field.map_or(String::new(), |field| format!("{field}: "));
    let users = match &refusal.users[..] {
        [] => String::new(),
        users => format!(" Users: {}.", users.join(", ")),
    };
    format!("{field}{}{users}", refusal.text)
}

#[cfg(test)]
#[path = "print_tests.rs"]
mod tests;
