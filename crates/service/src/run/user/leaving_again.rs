//! One more try for an exit of "Exit all" that the broker has rejected. The margin can be
//! enough once the other exits have ended. The rules owe nothing for units that the user
//! has asked to exit, so it is the leaving that goes on. The alert about the first one
//! says that the broker has rejected it, so a restart changes nothing.

use chrono::{DateTime, Utc};
use tradinx_core::{AccountId, Book, Copy, PositionKey, Setup};

use super::super::exits::again::{is_second, LONGEST_WAIT};
use super::super::known::has_passed;
use super::pausing::keys_of;
use super::state::UserLoop;
use crate::alerts::{Alert, AlertKind, Cause};
use crate::store::StoreError;

/// What follows for one position of a follower that leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Due {
    First,
    /// The second one, now.
    Again,
    /// The second one, at a later look.
    Later,
    /// Only the user can try it again.
    Nothing,
}

impl UserLoop {
    /// Nothing is on its way for the position.
    pub(super) async fn due(
        &self,
        setup: &Setup,
        book: &Book,
        (account, key): (&AccountId, &PositionKey),
        since: DateTime<Utc>,
    ) -> Result<Due, StoreError> {
        let asked = self.asked_since(setup, (account, key), since).await?;
        if asked.is_empty() {
            return Ok(Due::First);
        }
        let Some(at) = self.rejected_at(setup, (account, key)).await? else {
            return Ok(Due::Nothing);
        };
        if asked.iter().any(is_second) {
            return Ok(Due::Nothing);
        }
        if has_passed(at, LONGEST_WAIT, self.ctx.clock.now()) {
            return Ok(Due::Again);
        }
        let is_other_open = book
            .exiting
            .iter()
            .any(|exit| exit.account == *account && exit.key != *key);
        if is_other_open {
            return Ok(Due::Later);
        }
        for other in keys_of(book, account).iter().filter(|other| *other != key) {
            let others = self.asked_since(setup, (account, other), since).await?;
            if !others.is_empty() {
                return Ok(Due::Again);
            }
        }
        Ok(Due::Later)
    }

    /// The exits of this position since then that the user asked for, also with "Exit now".
    async fn asked_since(
        &self,
        setup: &Setup,
        place: (&AccountId, &PositionKey),
        since: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let exits = self.ctx.store.exits_of_today(&self.ctx.user, place, since);
        let is_one = |exit: &Copy| {
            exit.asked_while.is_some() && exit.setup_id == setup.id && exit.created_at >= since
        };
        Ok(exits.await?.into_iter().filter(is_one).collect())
    }

    /// When the broker has rejected the last exit, if that is why the units are open.
    async fn rejected_at(
        &self,
        setup: &Setup,
        (account, key): (&AccountId, &PositionKey),
    ) -> Result<Option<DateTime<Utc>>, StoreError> {
        let open = self.ctx.store.open_alerts(&self.ctx.user).await?;
        let is_it = |part: &Alert| {
            part.kind == AlertKind::ExitNeeded
                && part.setup_id.as_ref() == Some(&setup.id)
                && part.account.as_ref() == Some(account)
                && part.key.as_ref() == Some(key)
                && matches!(part.cause, Some(Cause::Rejected(_)))
        };
        let found = open.iter().find(|row| row.parts.iter().any(is_it));
        Ok(found.map(|row| row.at))
    }
}
