//! Calls to Cirrus with the user's token, and what happens when it is refused.
//! A refusal can be wrong, and a refresh ends the old token for good, so the
//! same token is tried once more first.

use std::future::Future;
use std::time::Duration;

use tradinx_cirrus::{Budget, CirrusError, NoToken, TokenSource};
use tradinx_core::Secret;

use super::Ctx;
use crate::tokens::{TokenError, Tokens};

/// The same token twice, and a new one once.
const MOST_CALLS: usize = 3;

/// The token of one piece of work with several calls.
#[derive(Default)]
pub struct Login {
    token: Option<Secret>,
    is_refused_before: bool,
}

impl Login {
    pub async fn token(&mut self, ctx: &Ctx) -> Result<Secret, TokenError> {
        match self.token.take() {
            Some(token) => Ok(token),
            None => ctx.tokens.get(&ctx.user).await,
        }
    }

    /// Cirrus did not take this token. Gives how long to wait before the next
    /// call.
    pub async fn refused(&mut self, ctx: &Ctx, token: Secret) -> Result<Duration, TokenError> {
        if !self.is_refused_before {
            (self.token, self.is_refused_before) = (Some(token), true);
            return Ok(ctx.timings.login_wait);
        }
        self.token = Some(ctx.tokens.renew(&ctx.user, &token).await?);
        self.is_refused_before = false;
        Ok(Duration::ZERO)
    }
}

/// Makes a call that may be made again after a refused login.
pub async fn with_login<T, F>(ctx: &Ctx, call: impl Fn(Secret) -> F) -> Result<T, CirrusError>
where
    F: Future<Output = Result<T, CirrusError>>,
{
    let no_token = |error: TokenError| CirrusError::NotSent(error.to_string());
    let mut login = Login::default();
    for _ in 0..MOST_CALLS {
        let token = login.token(ctx).await.map_err(no_token)?;
        match call(token.clone()).await {
            Err(CirrusError::Unauthorized) => {
                let wait = login.refused(ctx, token).await.map_err(no_token)?;
                ctx.clock.pause(wait).await;
            }
            result => return result,
        }
    }
    Err(CirrusError::Unauthorized)
}

/// The tokens of one user, for the live feed.
#[derive(Clone)]
pub struct UserTokens {
    pub tokens: Tokens,
    pub user: String,
}

impl TokenSource for UserTokens {
    async fn token(&self) -> Result<Secret, NoToken> {
        self.tokens.get(&self.user).await.map_err(no_token)
    }

    async fn renew(&self, refused: &Secret) -> Result<Secret, NoToken> {
        let renewed = self.tokens.renew(&self.user, refused).await;
        renewed.map_err(no_token)
    }

    fn budget(&self) -> Budget {
        self.tokens.budget().clone()
    }
}

fn no_token(error: TokenError) -> NoToken {
    match error {
        TokenError::AccessRemoved => NoToken::AccessRemoved,
        TokenError::Unavailable => NoToken::Unavailable,
    }
}
