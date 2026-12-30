//! What the user can ask for besides turning on: each goes to the task of the
//! user, so that it never runs beside an event.

use tradinx_core::Setup;

use super::user::{Applied, Apply, ChangeError, How, NotReady, Request, TurnOff, TurnedOff};
use super::{Now, Runner};
use crate::store::SavedSetup;

impl Runner {
    /// Ends copying for a setup, with the exits too. One that is off already
    /// stays off, and one that is being turned on is not turned on.
    ///
    /// Units that followers still hold are not exited any more. So it is refused
    /// while there are any, unless `user_knows`.
    pub async fn turn_off(
        &self,
        user: &str,
        setup_id: &str,
        user_knows: bool,
    ) -> Result<TurnedOff, ChangeError> {
        let request = |answer| {
            Request::TurnOff(TurnOff {
                setup_id: setup_id.to_string(),
                user_knows,
                answer,
            })
        };
        changed(self.ask_in_time(user, request).await)
    }

    /// True for a setup that counts as off, although it could not be saved as that
    /// yet.
    pub fn is_not_off(&self, user: &str, setup_id: &str) -> bool {
        let term = self.term();
        term.is_some_and(|term| term.is_not_off(user, setup_id))
    }

    /// Creates this setup, or changes the one with the same ID. It is never
    /// turned on or off by this, and a follower that is paused or stopped stays
    /// so. While it is on, only sizes and limits can change.
    pub async fn apply(&self, user: &str, wanted: &Setup) -> Result<Applied, ChangeError> {
        self.save(user, wanted, (How::Either, None)).await
    }

    /// The same for a setup that must not be there yet.
    pub(crate) async fn create(
        &self,
        user: &str,
        wanted: &Setup,
        name: &str,
    ) -> Result<Applied, ChangeError> {
        self.save(user, wanted, (How::Create, Some(name))).await
    }

    /// The same for one that must still be as the user has seen it.
    pub(crate) async fn change(
        &self,
        user: &str,
        (seen, wanted): (SavedSetup, &Setup),
        name: &str,
    ) -> Result<Applied, ChangeError> {
        self.save(user, wanted, (How::Change(Box::new(seen)), Some(name)))
            .await
    }

    /// What the task of the user knows and nothing saves. Nothing is known while
    /// nobody is in charge.
    pub(crate) fn shown(&self, user: &str) -> Now {
        let term = self.term();
        term.and_then(|term| term.shown(user)).unwrap_or_default()
    }

    async fn save(
        &self,
        user: &str,
        wanted: &Setup,
        (how, name): (How, Option<&str>),
    ) -> Result<Applied, ChangeError> {
        let request = |answer| {
            Request::Apply(Apply {
                wanted: wanted.clone(),
                name: name.map(String::from),
                how: how.clone(),
                answer,
            })
        };
        changed(self.ask_in_time(user, request).await)
    }
}

fn changed<T>(answer: Result<Option<Result<T, ChangeError>>, NotReady>) -> Result<T, ChangeError> {
    match answer {
        Ok(Some(answer)) => answer,
        Ok(None) => Err(ChangeError::GoesOn),
        Err(why) => Err(ChangeError::NotReady(why)),
    }
}
