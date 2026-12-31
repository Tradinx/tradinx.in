//! What is shown of accounts, setups, copies and alerts.

use tradinx_cirrus::{AccountReadiness, AccountView};
use tradinx_core::{AccountId, Copy, CopyKind, Follower, Setup, SetupState, Size};

use super::wire::{AccountRow, AlertRow, CopyRow, FollowerRow, SetupRow, ShownState};
use crate::alerts::SavedAlert;
use crate::run::{is_paper, LeftOpen};
use crate::store::Unreadable;

pub fn account(
    view: &AccountView,
    all: &[AccountView],
    setups: &[Setup],
    paper_only: bool,
) -> AccountRow {
    let use_of = use_of(&view.account, setups);
    let not_a_follower = not_a_follower(view, all, paper_only).into_iter();
    let not_a_follower = not_a_follower.map(String::from).chain(use_of);
    AccountRow {
        id: view.account.0.clone(),
        broker: view.broker.clone(),
        name: view.tag.clone().or_else(|| view.broker_name.clone()),
        is_logged_in: is_logged_in(view),
        can_lead: view.can_lead(),
        not_a_follower: not_a_follower.collect(),
    }
}

pub fn is_logged_in(view: &AccountView) -> bool {
    view.status == AccountReadiness::Ready
}

/// Why Cirrus cannot send it orders now.
pub fn not_usable(view: &AccountView) -> Option<&'static str> {
    if !view.supported || view.status == AccountReadiness::Unsupported {
        return Some("Cirrus cannot trade in it");
    }
    (!is_logged_in(view)).then_some("it is not logged in to its broker")
}

/// Why it could not follow anybody, besides being in a setup already.
pub fn not_a_follower(
    view: &AccountView,
    all: &[AccountView],
    paper_only: bool,
) -> Vec<&'static str> {
    let is_real = paper_only && !is_paper(all, &view.account);
    let real = is_real.then_some("it is not a paper account");
    not_usable(view).into_iter().chain(real).collect()
}

/// An account has one place in all setups.
fn use_of(account: &AccountId, setups: &[Setup]) -> Option<String> {
    let follows = |setup: &&Setup| setup.followers.iter().any(|row| row.account == *account);
    if let Some(setup) = setups.iter().find(|setup| setup.lead == *account) {
        return Some(format!("it is the lead of setup {}", setup.id));
    }
    let setup = setups.iter().find(follows)?;
    Some(format!("it is a follower in setup {}", setup.id))
}

/// Why a follower gets no entries, in a service that copies to paper accounts
/// only. `accounts` is None when Cirrus did not give them.
pub fn left_out(accounts: Option<&[AccountView]>, account: &AccountId) -> Option<String> {
    let why = match accounts {
        Some(accounts) if is_paper(accounts, account) => return None,
        Some(_) => "It is not a paper account, so it gets no entries.",
        None => "Cirrus does not say now whether it is a paper account. It gets no entries then.",
    };
    Some(why.to_string())
}

/// `is_not_off` says that it counts as off, whatever is saved.
pub fn setup(
    setup: &Setup,
    is_not_off: bool,
    left_open: LeftOpen,
    left_out: impl Fn(&AccountId) -> Option<String>,
) -> SetupRow {
    let row = |row: &Follower| follower(row, left_out(&row.account));
    SetupRow {
        id: Some(setup.id.clone()),
        state: match setup.state {
            SetupState::Off => ShownState::Off,
            _ if is_not_off => ShownState::BeingTurnedOff,
            SetupState::On => ShownState::On,
            SetupState::Paused => ShownState::Paused,
        },
        lead: Some(setup.lead.0.clone()),
        followers: setup.followers.iter().map(row).collect(),
        combine_ms: setup.combine_ms,
        left_open,
    }
}

pub fn unreadable(row: &Unreadable) -> SetupRow {
    SetupRow {
        id: row.setup_id.clone(),
        state: ShownState::Unreadable,
        lead: row.account.as_ref().map(|account| account.0.clone()),
        followers: Vec::new(),
        combine_ms: None,
        left_open: LeftOpen::unknown(),
    }
}

fn follower(row: &Follower, left_out: Option<String>) -> FollowerRow {
    let (multiplier, fixed_lots) = match row.size {
        Size::Multiplier(multiplier) => (Some(multiplier), None),
        Size::FixedLots(lots) => (None, Some(lots)),
    };
    FollowerRow {
        account: row.account.0.clone(),
        state: row.state.clone(),
        multiplier,
        fixed_lots,
        max_lots: row.max_lots,
        daily_loss: row.daily_loss,
        max_delay_secs: row.max_delay_secs,
        max_gap_pct: row.max_gap_pct,
        left_out,
    }
}

pub fn copy(copy: &Copy) -> CopyRow {
    CopyRow {
        id: copy.id.clone(),
        at: copy.created_at,
        setup_id: copy.setup_id.clone(),
        follower: copy.follower.0.clone(),
        is_entry: matches!(copy.kind, CopyKind::Entry { .. }),
        side: copy.side,
        instrument: copy.key.instrument.0.clone(),
        units: copy.units,
        filled_units: copy.filled_units,
        average_price: copy.average_price,
        state: copy.state,
        reason: copy.reason,
        message: copy.message.clone(),
    }
}

pub fn alert(saved: SavedAlert) -> AlertRow {
    let alert = saved.alert;
    AlertRow {
        kind: alert.kind,
        setup_id: alert.setup_id,
        account: alert.account.map(|account| account.0),
        text: alert.text,
        first_at: saved.first_at,
        at: saved.at,
    }
}
