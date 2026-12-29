//! The accounts that the user has linked in Cirrus, and what each can be.

use axum::extract::State;
use axum::Extension;
use serde::Serialize;
use tradinx_cirrus::{AccountReadiness, AccountView};

use super::guard::User;
use super::look::Look;
use super::numbers::tail;
use super::{ok, Answer, Shared};
use crate::control::rows::{is_logged_in, not_a_follower, not_usable};
use crate::run::is_paper;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    id: String,
    /// Empty when Cirrus does not say it.
    broker: String,
    name: String,
    tail: String,
    is_paper: bool,
    is_logged_in: bool,
    /// False when it never can. It is still true for one that must first be logged in
    /// to its broker.
    can_lead: bool,
    /// Why it cannot now. That it is in a setup is only said by `in_setup`.
    not_a_lead: Option<String>,
    not_a_follower: Option<String>,
    in_setup: Option<String>,
}

pub async fn list(State(shared): State<Shared>, Extension(User(user)): Extension<User>) -> Answer {
    let views = shared.desk.read_accounts(&user).await?;
    let look = Look::at(&shared, &user).await?.with_accounts(&views);
    let paper_only = shared.desk.paper_only;
    let accounts = views
        .iter()
        .map(|view| account(view, &views, &look, paper_only));
    ok(&accounts.collect::<Vec<_>>())
}

fn account(view: &AccountView, all: &[AccountView], look: &Look, paper_only: bool) -> Account {
    let not_heard = "Cirrus does not hear of its orders at once";
    let not_a_lead = not_usable(view).or((!view.can_lead()).then_some(not_heard));
    let broker = view.broker.clone().unwrap_or_default();
    let name = view.tag.as_ref().or(view.broker_name.as_ref());
    Account {
        id: look.numbers.id(&view.account),
        name: look.text(name.unwrap_or(&broker)),
        broker,
        tail: tail(&view.account).to_string(),
        is_paper: is_paper(all, &view.account),
        is_logged_in: is_logged_in(view),
        can_lead: could_lead(view),
        not_a_lead: sentences(not_a_lead.into_iter()),
        not_a_follower: sentences(not_a_follower(view, all, paper_only).into_iter()),
        in_setup: look.in_setups.get(&view.account).cloned(),
    }
}

/// As if it were logged in to its broker.
fn could_lead(view: &AccountView) -> bool {
    let is_unsupported = !view.supported || view.status == AccountReadiness::Unsupported;
    let is_logged_out = !is_logged_in(view) && view.updates.is_none();
    let logged_in = AccountView {
        status: AccountReadiness::Ready,
        ..view.clone()
    };
    !is_unsupported && (is_logged_out || logged_in.can_lead())
}

/// None without a reason.
fn sentences(reasons: impl Iterator<Item = &'static str>) -> Option<String> {
    let sentences = reasons.map(|reason| {
        let mut letters = reason.chars();
        let first = letters.next().map(|letter| letter.to_ascii_uppercase());
        format!(
            "{}{}.",
            first.into_iter().collect::<String>(),
            letters.as_str()
        )
    });
    Some(sentences.collect::<Vec<_>>().join(" ")).filter(|text| !text.is_empty())
}
