//! What the user can ask for besides turning on: each goes to the task of the
//! user, so that it never runs beside an event.

use tradinx_core::Setup;

use super::user::{Applied, Apply, ChangeError, Request, TurnOff, TurnedOff};
use super::Runner;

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
        let answer = self.ask(user, request).await;
        answer.unwrap_or_else(|why| Err(ChangeError::NotReady(why)))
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
        let request = |answer| {
            Request::Apply(Apply {
                wanted: wanted.clone(),
                answer,
            })
        };
        let answer = self.ask(user, request).await;
        answer.unwrap_or_else(|why| Err(ChangeError::NotReady(why)))
    }
}
