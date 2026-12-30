//! Answers the questions of the commands. What changes something goes to the
//! task of the user. The rest is only read.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;
use tradinx_cirrus::{AccountView, Cirrus, CirrusError, NoToken, TokenSource};
use tradinx_core::{AccountId, Setup};
use url::Url;

use super::setup_file;
use super::wire::{Answer, Applied, Ask, Question, Reason, Refusal};
use super::{print, rows};
use crate::clock::Clock;
use crate::run::{self, left_open, Runner, TurnedOff, TurnedOn, UserTokens};
use crate::store::{Found, Store, Unreadable};
use crate::tokens::Tokens;

/// How many copies are shown.
const MOST_COPIES: i64 = 200;
/// Before a token that was refused is tried once more.
const LOGIN_WAIT: Duration = Duration::from_secs(3);

/// All copies share their state.
#[derive(Clone)]
pub struct Desk {
    pub runner: Arc<Runner>,
    pub store: Store,
    pub cirrus: Cirrus,
    pub tokens: Tokens,
    pub clock: Clock,
    pub paper_only: bool,
    /// Where a user logs in.
    pub login_page: Url,
}

pub enum Reply {
    Now(Answer),
    /// It takes long, and goes on when nobody waits for it.
    Later(JoinHandle<Answer>),
}

impl Desk {
    pub async fn reply(&self, question: Question) -> Reply {
        let user = match self.user(question.user).await {
            Ok(user) => user,
            Err(refusal) => return Reply::Now(Answer::Refused(refusal)),
        };
        let answer = match question.ask {
            Ask::TurnOn {
                setup_id,
                leave_open,
            } => return Reply::Later(self.turn_on(user, setup_id, leave_open)),
            Ask::Accounts => self.accounts(&user).await,
            Ask::Setups => self.setups(&user).await,
            Ask::Copies => self.copies(&user).await,
            Ask::Alerts => self.alerts(&user).await,
            Ask::TurnOff {
                setup_id,
                leave_open,
            } => self.turn_off(&user, &setup_id, leave_open).await,
            Ask::Apply { file } => self.apply(&user, &file).await,
        };
        Reply::Now(answer.unwrap_or_else(Answer::Refused))
    }

    /// The only user that there is, or the one that was named.
    async fn user(&self, named: Option<String>) -> Result<String, Refusal> {
        let mut users: BTreeSet<String> = self.store.connected_users().await?.into_iter().collect();
        users.extend(self.store.users().await?);
        let users: Vec<String> = users.into_iter().collect();
        let (reason, text) = match (named, &users[..]) {
            (_, []) => {
                let text = format!("Nobody has logged in yet. Open {} first.", self.login_page);
                (Reason::NoUser, text)
            }
            (Some(user), users) if users.contains(&user) => return Ok(user),
            (None, [user]) => return Ok(user.clone()),
            (Some(_), _) => (Reason::UnknownUser, "There is no such user.".to_string()),
            (None, _) => (
                Reason::SeveralUsers,
                "There is more than one user. Say which one with --user.".to_string(),
            ),
        };
        Err(Refusal {
            users,
            ..Refusal::new(reason, text)
        })
    }

    /// A task of its own, so that it goes on when the command is ended.
    fn turn_on(&self, user: String, setup_id: String, leave_open: bool) -> JoinHandle<Answer> {
        let desk = self.clone();
        tokio::spawn(async move {
            let done = desk.begin(&user, &setup_id, leave_open).await;
            done.map_or_else(Answer::Refused, |done| {
                let names =
                    |rows: Vec<AccountId>| rows.into_iter().map(|account| account.0).collect();
                Answer::TurnedOn {
                    not_logged_in: names(done.not_ready),
                    loss_not_kept: names(done.loss_not_kept),
                }
            })
        })
    }

    /// Turns the setup on. It takes long, and ends when the caller goes away.
    pub(crate) async fn begin(
        &self,
        user: &str,
        setup_id: &str,
        leave_open: bool,
    ) -> Result<TurnedOn, Refusal> {
        tracing::info!(setup_id, "a setup is being turned on");
        match self.runner.turn_on(user, setup_id, leave_open).await {
            Ok(done) => {
                tracing::info!(setup_id, "a setup was turned on");
                Ok(done)
            }
            Err(error) => {
                tracing::warn!(setup_id, %error, "a setup was not turned on");
                Err(named(&self.store, user, setup_id, error.into()).await)
            }
        }
    }

    /// Turns the setup off.
    pub(crate) async fn end(
        &self,
        user: &str,
        setup_id: &str,
        leave_open: bool,
    ) -> Result<TurnedOff, Refusal> {
        let done = match self.runner.turn_off(user, setup_id, leave_open).await {
            Ok(done) => done,
            Err(error) => return Err(named(&self.store, user, setup_id, error.into()).await),
        };
        tracing::info!(setup_id, was_on = done.was_on, "a setup was turned off");
        Ok(done)
    }

    async fn turn_off(
        &self,
        user: &str,
        setup_id: &str,
        leave_open: bool,
    ) -> Result<Answer, Refusal> {
        let done = self.end(user, setup_id, leave_open).await?;
        Ok(Answer::TurnedOff {
            was_on: done.was_on,
            has_ended_a_start: done.has_ended_a_start,
            left_open: done.left_open,
        })
    }

    async fn apply(&self, user: &str, file: &str) -> Result<Answer, Refusal> {
        let others = self.store.found_setups(user).await?.rows;
        let wanted: Setup = setup_file::read(user, file, &others)?;
        let how = match self.runner.apply(user, &wanted).await {
            Ok(run::Applied::Created) => Applied::Created,
            Ok(run::Applied::Changed) => Applied::Changed,
            Ok(run::Applied::Same) => Applied::Same,
            Err(error) => return Err(named(&self.store, user, &wanted.id, error.into()).await),
        };
        tracing::info!(setup_id = wanted.id, ?how, "a setup was given");
        Ok(Answer::Applied {
            setup_id: wanted.id,
            how,
        })
    }

    async fn setups(&self, user: &str) -> Result<Answer, Refusal> {
        let Found {
            rows: setups,
            unreadable,
        } = self.store.found_setups(user).await?;
        let accounts = match self.paper_only && !setups.is_empty() {
            true => self.read_accounts(user).await.ok(),
            false => None,
        };
        let left_out = |account: &AccountId| match self.paper_only {
            true => rows::left_out(accounts.as_deref(), account),
            false => None,
        };
        let mut found = Vec::new();
        for setup in setups {
            let left_open = left_open(&self.store, user, &setup.id).await?;
            let is_not_off = self.runner.is_not_off(user, &setup.id);
            found.push(rows::setup(&setup, is_not_off, left_open, left_out));
        }
        let unreadable = unreadable.iter().map(rows::unreadable);
        Ok(Answer::Setups(
            found.into_iter().chain(unreadable).collect(),
        ))
    }

    async fn copies(&self, user: &str) -> Result<Answer, Refusal> {
        let copies = self.store.newest_copies(user, MOST_COPIES).await?;
        Ok(Answer::Copies(copies.iter().map(rows::copy).collect()))
    }

    async fn alerts(&self, user: &str) -> Result<Answer, Refusal> {
        let alerts = self.store.open_alerts(user).await?.into_iter();
        Ok(Answer::Alerts(alerts.map(rows::alert).collect()))
    }

    async fn accounts(&self, user: &str) -> Result<Answer, Refusal> {
        let setups = self.store.found_setups(user).await?.rows;
        let accounts = self.read_accounts(user).await?;
        let row = |view: &AccountView| rows::account(view, &accounts, &setups, self.paper_only);
        Ok(Answer::Accounts(accounts.iter().map(row).collect()))
    }

    /// With a new token when Cirrus does not take the one that is there twice.
    pub(crate) async fn read_accounts(&self, user: &str) -> Result<Vec<AccountView>, Refusal> {
        let tokens = UserTokens {
            tokens: self.tokens.clone(),
            user: user.to_string(),
        };
        let no_token = |why: NoToken| match why {
            NoToken::AccessRemoved => {
                let text = format!("Log in with Cirrus again: open {}.", self.login_page);
                Refusal::new(Reason::LoginNeeded, text)
            }
            NoToken::Unavailable => {
                Refusal::new(Reason::NotReady, "Cirrus gives no access now. Try again.")
            }
        };
        let mut token = tokens.token().await.map_err(no_token)?;
        let mut read = self.cirrus.accounts(&token).await;
        if matches!(read, Err(CirrusError::Unauthorized)) {
            // It can be wrong, and a new token ends the old one for good.
            self.clock.pause(LOGIN_WAIT).await;
            read = self.cirrus.accounts(&token).await;
        }
        if matches!(read, Err(CirrusError::Unauthorized)) {
            token = tokens.renew(&token).await.map_err(no_token)?;
            read = self.cirrus.accounts(&token).await;
        }
        read.map_err(|error| {
            tracing::warn!(%error, "the accounts were not read");
            Refusal::new(
                Reason::NotReady,
                "Cirrus did not give the accounts. Try again.",
            )
        })
    }
}

/// A refusal of the database says which setup it was when that cannot be read.
async fn named(store: &Store, user: &str, setup_id: &str, refusal: Refusal) -> Refusal {
    if refusal.reason != Reason::Failed {
        return refusal;
    }
    let found = store.found_setups(user).await;
    let unreadable = found.map_or(Vec::new(), |found| found.unreadable);
    let is_it = |row: &Unreadable| row.setup_id.as_deref() == Some(setup_id);
    match unreadable.iter().any(is_it) {
        true => {
            let text = format!(
                "{}\n{}",
                print::unreadable(setup_id),
                "Nothing was changed."
            );
            Refusal { text, ..refusal }
        }
        false => refusal,
    }
}
