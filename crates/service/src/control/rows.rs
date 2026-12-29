//! What is shown of accounts, setups, copies and alerts.

use tradinx_cirrus::{AccountReadiness, AccountView};
use tradinx_core::{AccountId, Book, Copy, CopyKind, Follower, Setup, Size};

use super::wire::{AccountRow, AlertRow, CopyRow, FollowerRow, SetupRow};
use crate::alerts::SavedAlert;
use crate::run::open_places;

pub fn account(view: &AccountView, setups: &[Setup], paper_only: bool) -> AccountRow {
    let is_logged_in = view.status == AccountReadiness::Ready;
    let mut not_a_follower = Vec::new();
    if !view.supported || view.status == AccountReadiness::Unsupported {
        not_a_follower.push("Cirrus cannot trade in it".to_string());
    } else if !is_logged_in {
        not_a_follower.push("it is not logged in to its broker".to_string());
    }
    if paper_only && !view.is_paper() {
        not_a_follower.push("it is not a paper account".to_string());
    }
    not_a_follower.extend(use_of(&view.account, setups));
    AccountRow {
        id: view.account.0.clone(),
        broker: view.broker.clone(),
        name: view.tag.clone().or_else(|| view.broker_name.clone()),
        is_logged_in,
        can_lead: view.can_lead(),
        not_a_follower,
    }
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

pub fn setup(setup: &Setup, book: Option<&Book>) -> SetupRow {
    SetupRow {
        id: setup.id.clone(),
        state: setup.state.clone(),
        lead: setup.lead.0.clone(),
        followers: setup.followers.iter().map(follower).collect(),
        open: book.map(open_places).unwrap_or_default(),
    }
}

fn follower(row: &Follower) -> FollowerRow {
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
