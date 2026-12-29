//! What a user can do with a setup or a follower that copies. Each call goes to the task
//! of the user, so that it never runs beside an event.

use tradinx_core::AccountId;

use super::runner::Runner;
use super::user::{Action, ChangeState, Request, Resumed, StateError};

impl Runner {
    /// No new entries, for no follower. What is on its way is cancelled. Exits go on.
    pub async fn pause_setup(&self, user: &str, setup_id: &str) -> Result<(), StateError> {
        let done = self.change_state(user, setup_id, Action::PauseSetup).await;
        done.map(|_| ())
    }

    /// Copying goes on with the same book. What the lead has bought in the pause is not
    /// copied.
    pub async fn resume_setup(&self, user: &str, setup_id: &str) -> Result<(), StateError> {
        let done = self.change_state(user, setup_id, Action::ResumeSetup).await;
        done.map(|_| ())
    }

    /// The same as `pause_setup` for one follower, until the user resumes it.
    pub async fn pause_follower(
        &self,
        user: &str,
        setup_id: &str,
        account: &AccountId,
    ) -> Result<(), StateError> {
        let action = Action::Pause(account.clone());
        self.change_state(user, setup_id, action).await.map(|_| ())
    }

    /// Also for a follower that has stopped. Units that it still has from before go only
    /// when the user asks for it then: they may have exited them meanwhile. So it is
    /// refused while there are any, unless `user_knows`.
    pub async fn resume_follower(
        &self,
        user: &str,
        setup_id: &str,
        account: &AccountId,
        user_knows: bool,
    ) -> Result<Resumed, StateError> {
        let account = account.clone();
        let action = Action::Resume {
            account,
            user_knows,
        };
        self.change_state(user, setup_id, action).await
    }

    /// No entries and no exits any more. It is refused while the follower has copied
    /// units, unless `user_knows`.
    pub async fn stop_follower(
        &self,
        user: &str,
        setup_id: &str,
        account: &AccountId,
        user_knows: bool,
    ) -> Result<(), StateError> {
        let account = account.clone();
        let action = Action::Stop {
            account,
            user_knows,
        };
        self.change_state(user, setup_id, action).await.map(|_| ())
    }

    async fn change_state(
        &self,
        user: &str,
        setup_id: &str,
        action: Action,
    ) -> Result<Resumed, StateError> {
        let request = |answer| {
            Request::ChangeState(ChangeState {
                setup_id: setup_id.to_string(),
                action,
                answer,
            })
        };
        match self.ask_in_time(user, request).await {
            Ok(Some(answer)) => answer,
            Ok(None) => Err(StateError::GoesOn),
            Err(why) => Err(StateError::NotReady(why)),
        }
    }
}
