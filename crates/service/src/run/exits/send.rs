//! Sending an exit that has its units, until all of it is closed or it is clear
//! that it cannot be.
//!
//! Every round reads the exit again and goes on from what is saved, so a
//! restart changes nothing. Two rules keep an exit from being sent twice. A try
//! is saved before it is sent. And while the last try has no answer, only that
//! same request is sent again, with the same key and units.

use std::time::Duration;

use tradinx_core::{Copy, ExitTry};

use super::super::entries::feed::read_orders;
use super::super::entries::save::{find, Tries};
use super::super::hours::{is_open, Market, Purpose};
use super::super::known::has_passed;
use super::super::login::Login;
use super::super::market::market_of;
use super::super::Ctx;
use super::answer::{then, Answer, Asked, Refusal, Then};
use super::ask::ask;
use super::finish::{why_dropped, Ending};
use super::position::{certain_holds, Holds};
use super::save::change_copy;
use super::search::{search, Found};
use super::watch::{watch, Watched};
use crate::alerts::AlertKind;
use crate::store::StoreError;

/// Before each new try after a refusal. There is one more try than waits.
const WAITS: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(20),
];
/// Before the same request is sent again. The last one is used again and again.
const REPEATS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
];
/// After its first send. Then nobody knows what became of it.
const LONGEST_UNCLEAR: Duration = Duration::from_secs(5 * 60);

/// What one round leads to.
enum Round {
    Again,
    End(Ending),
}

/// One exit while it is sent.
pub struct Sending<'a> {
    ctx: &'a Ctx,
    login: Login,
    /// What Cirrus asked for with the last refusal. After a restart the usual
    /// wait has to do.
    asked_wait: Duration,
}

/// Gives the end of the exit, and the exit as it is saved then.
pub async fn send(ctx: &Ctx, copy_id: &str) -> Result<(Copy, Ending), StoreError> {
    let mut sending = Sending {
        ctx,
        login: Login::default(),
        asked_wait: Duration::ZERO,
    };
    let mut tries = Tries::default();
    loop {
        match sending.round(copy_id).await {
            Ok(Round::Again) => tries = Tries::default(),
            Ok(Round::End(ending)) => return Ok((find(ctx, copy_id).await?, ending)),
            Err(error) if tries.go_on(ctx, &error).await => {}
            Err(error) => return Err(error),
        }
    }
}

impl Sending<'_> {
    async fn round(&mut self, copy_id: &str) -> Result<Round, StoreError> {
        let copy = find(self.ctx, copy_id).await?;
        match copy.tries.last() {
            None => self.try_once(&copy).await,
            Some(last) if !last.is_answered => self.repeat(&copy, last).await,
            Some(_) => {
                let watched = watch(self.ctx, copy_id).await?;
                if let Some(ending) = ending(&watched) {
                    return Ok(Round::End(ending));
                }
                let wait = self.wait_after(&watched.copy);
                self.ctx.clock.pause(wait).await;
                let copy = find(self.ctx, copy_id).await?;
                match copy.filled_units >= copy.units {
                    // The rest filled during the wait.
                    true => Ok(Round::End(Ending::Done)),
                    false => self.try_once(&copy).await,
                }
            }
        }
    }

    /// How long the next try waits after the last one. One that was cancelled
    /// because it rested has waited already.
    fn wait_after(&self, copy: &Copy) -> Duration {
        let Some(last) = copy.tries.last() else {
            return Duration::ZERO;
        };
        if last.refusal.is_none() && last.placed_units >= last.units {
            return Duration::ZERO;
        }
        let usual = WAITS.get(copy.tries.len() - 1).copied();
        usual.unwrap_or_default().max(self.asked_wait)
    }

    /// Checks everything and sends the next try. What can take long comes
    /// first, and `ask` reads the clock last.
    async fn try_once(&mut self, copy: &Copy) -> Result<Round, StoreError> {
        let ctx = self.ctx;
        let market = market_of(ctx, &copy.key.instrument).await;
        if !is_open(market.as_ref(), Purpose::Exit, ctx.clock.now()) {
            let why = Refusal::closed().text;
            return Ok(Round::End(failed(AlertKind::ExitNeeded, why)));
        }
        let holds = certain_holds(ctx, copy).await;
        let setup = ctx.store.setup(&ctx.user, &copy.setup_id).await?;
        if let Some(reason) = why_dropped(copy, setup.as_ref()) {
            return Ok(Round::End(Ending::Dropped(reason)));
        }
        let units = match holds {
            Holds::Flat => return Ok(Round::End(Ending::Flat)),
            Holds::Turned => return Ok(Round::End(Ending::Turned { was_sent: false })),
            Holds::NotCertain => 0,
            Holds::Expected(most) => units_to_send(copy, most),
        };
        let tried = self.save_try(copy, units).await?;
        let answer = match units {
            0 => Answer::refused(Refusal::not_certain()),
            _ => self.ask(&tried, market, false).await,
        };
        self.take(&tried, answer).await
    }

    /// Nothing is sent when this fails. When it was saved all the same, the
    /// next round finds a try without an answer and repeats it.
    async fn save_try(&self, copy: &Copy, units: i64) -> Result<Copy, StoreError> {
        let ctx = self.ctx;
        let now = ctx.clock.now();
        let new = ExitTry {
            units,
            sent_at: now,
            ..ExitTry::default()
        };
        let tried = Copy {
            attempt: u32::try_from(copy.tries.len()).unwrap_or(u32::MAX),
            tries: copy.tries.iter().cloned().chain([new]).collect(),
            sent_at: copy.sent_at.or(Some(now)),
            ..copy.clone()
        };
        let (store, lease) = (&ctx.store, &ctx.lease);
        store
            .save_copy(lease, &ctx.user, copy, &tried, None)
            .await?;
        Ok(tried)
    }

    async fn ask(&mut self, copy: &Copy, market: Option<Market>, is_repeat: bool) -> Asked {
        ask(self.ctx, copy, &mut self.login, market, is_repeat).await
    }

    /// Saves a clear answer. Without one the next round repeats the request.
    async fn take(&mut self, copy: &Copy, asked: Asked) -> Result<Round, StoreError> {
        if let Asked::Answered(answer) = asked {
            let refusal = answer.refusal.as_ref();
            self.asked_wait = refusal.map_or(Duration::ZERO, |refusal| refusal.wait);
            change_copy(self.ctx, &copy.id, |copy| answer.on(copy)).await?;
        }
        Ok(Round::Again)
    }

    /// Sends the last try again and again, until Cirrus says what became of it.
    async fn repeat(&mut self, copy: &Copy, last: &ExitTry) -> Result<Round, StoreError> {
        let ctx = self.ctx;
        let is_too_late = || has_passed(last.sent_at, LONGEST_UNCLEAR, ctx.clock.now());
        let market = market_of(ctx, &copy.key.instrument).await;
        let mut waits = REPEATS.iter().chain(REPEATS.last().into_iter().cycle());
        while !is_too_late() {
            let wait = waits.next().copied().unwrap_or(LONGEST_UNCLEAR);
            ctx.clock.pause(wait).await;
            if is_too_late() {
                break;
            }
            let Asked::Answered(answer) = self.ask(copy, market.clone(), true).await else {
                continue;
            };
            let Some(answer) = self.checked(copy, *answer).await? else {
                break;
            };
            return self.take(copy, Asked::Answered(Box::new(answer))).await;
        }
        Ok(Round::End(Ending::Unknown))
    }

    /// A refusal is of the request that was sent now. The first one may have
    /// placed an order all the same, so the order book is read before the units
    /// are sent under a new key. None when it does not say which order it is.
    async fn checked(&self, copy: &Copy, answer: Answer) -> Result<Option<Answer>, StoreError> {
        if answer.refusal.is_none() || answer.has_orders() {
            return Ok(Some(answer));
        }
        read_orders(self.ctx, &copy.follower).await;
        Ok(match search(self.ctx, copy).await? {
            Found::Nothing => Some(answer),
            Found::One(found) => Some(found),
            Found::Several => None,
        })
    }
}

/// The rest of the exit, and never more than the account holds. Less than a lot
/// is sent as it is: Cirrus says best why that does not work.
fn units_to_send(copy: &Copy, most: Option<i64>) -> i64 {
    let rest = copy.units - copy.filled_units;
    let units = most.map_or(rest, |most| most.min(rest));
    let lot = copy.lot_size.max(1);
    match units / lot * lot {
        0 => units,
        whole => whole,
    }
}

fn failed(kind: AlertKind, why: String) -> Ending {
    Ending::Failed { kind, why }
}

/// None when there is something left to try.
fn ending(watched: &Watched) -> Option<Ending> {
    let (copy, progress) = (&watched.copy, &watched.progress);
    if copy.filled_units >= copy.units {
        return Some(Ending::Done);
    }
    if !progress.is_finished {
        return Some(Ending::Unknown);
    }
    if let Some(why) = &progress.rejected {
        return Some(failed(AlertKind::ExitNeeded, why.clone()));
    }
    let why = || copy.message.clone().unwrap_or_default();
    let last = copy.tries.last()?;
    let refused = match last.refusal.as_deref().map(then) {
        None | Some(Then::TryAgain) => None,
        Some(Then::GiveUp) => Some(failed(AlertKind::ExitNeeded, why())),
        Some(Then::Closed) => Some(failed(AlertKind::ExitNeeded, why())),
        Some(Then::LogIn) => Some(failed(AlertKind::LoginNeeded, why())),
        Some(Then::AskForAccess) => Some(failed(AlertKind::AccessRemoved, why())),
        Some(Then::Flat) => Some(Ending::Flat),
        Some(Then::Turned { was_sent }) => Some(Ending::Turned { was_sent }),
        Some(Then::NobodyKnows) => Some(Ending::Unknown),
    };
    let is_last = copy.tries.len() > WAITS.len();
    let spent = || match last.refusal {
        Some(_) => why(),
        None => format!("It did not fill in {} tries.", copy.tries.len()),
    };
    refused.or_else(|| is_last.then(|| failed(AlertKind::ExitNeeded, spent())))
}
