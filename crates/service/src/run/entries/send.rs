//! From entries to orders.
//!
//! Two rules keep an entry from being placed twice. It is saved as sent before
//! its request leaves, and nothing that is saved as sent is ever taken up
//! again. And a request is only repeated, with the same key and body, when the
//! earlier try is known to have placed nothing.
//!
//! A third one keeps an old entry from being sent: whatever can take long comes
//! first, the instrument, the token and the saves, and the clock is read last.

use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::{join, join_all};
use tradinx_core::{Copy, CopyKind, CopyState, Secret, SkipReason};

use super::super::hours::{Market, Purpose};
use super::super::ids::client_tag;
use super::super::login::Login;
use super::super::market::{market_by_now, market_of};
use super::super::paper::{ask_after_closing, ask_who_is_paper, may_enter, Since};
use super::super::Ctx;
use super::check::Checked;
use super::own_units::is_against;
use super::request::Request;
use super::save::{find, skip};
use crate::store::{CopyChange, StoreError};
use crate::tokens::TokenError;

/// The number of the request that carries all followers of a fill. An entry
/// that is sent alone uses its place in the fill, from 1.
const TOGETHER: u32 = 0;

/// Sends the entries that are still to be sent, one request per fill, and gives
/// all of them back as they are saved then, in the same order. The others are
/// not touched. Entries without a limit wait for `price_entries`.
///
/// One that comes back `Pending` with a limit could not be saved, or nothing may
/// be sent any more. So nothing was sent: give it here again.
pub async fn send_entries(ctx: &Ctx, copies: &[Copy]) -> Vec<Copy> {
    let fills = copies.iter().fold(Vec::new(), |fills: Vec<&str>, copy| {
        let is_new = !fills.contains(&copy.fill_id.as_str());
        let new = is_new.then_some(copy.fill_id.as_str());
        fills.into_iter().chain(new).collect()
    });
    let sent = fills.into_iter().map(|fill_id| {
        let own = copies.iter().filter(move |copy| copy.fill_id == fill_id);
        send_fill(ctx, fill_id, own.collect())
    });
    let sent = join_all(sent).await.concat();
    let newest = |copy: &Copy| sent.iter().find(|row| row.id == copy.id).cloned();
    let all = copies
        .iter()
        .map(|copy| newest(copy).unwrap_or_else(|| copy.clone()));
    all.collect()
}

async fn send_fill(ctx: &Ctx, fill_id: &str, copies: Vec<&Copy>) -> Vec<Copy> {
    match Sending::begin(ctx, fill_id).await {
        Ok((sending, saved)) => {
            let is_asked = |copy: &Copy| copies.iter().any(|asked| asked.id == copy.id);
            sending
                .send(saved.into_iter().filter(is_asked).collect())
                .await
        }
        Err(error) => {
            tracing::error!(fill = fill_id, %error, "entries were not sent");
            Vec::new()
        }
    }
}

/// The entries of one fill of the lead.
pub(super) struct Sending<'a> {
    pub(super) ctx: &'a Ctx,
    pub(super) fill_id: &'a str,
    pub(super) filled_at: Option<DateTime<Utc>>,
    /// What was said earlier about who has a paper account does not count.
    pub(super) heard: Since,
    /// The IDs of all entries of the fill, in their fixed order.
    all: Vec<String>,
}

impl<'a> Sending<'a> {
    async fn begin(ctx: &'a Ctx, fill_id: &'a str) -> Result<(Sending<'a>, Vec<Copy>), StoreError> {
        let heard = ctx.papers.so_far();
        let fill = ctx.store.fill(&ctx.user, fill_id).await?;
        let saved = ctx.store.entries_of(&ctx.user, fill_id).await?;
        let sending = Sending {
            ctx,
            fill_id,
            filled_at: fill.and_then(|fill| fill.at),
            heard,
            all: saved.iter().map(|copy| copy.id.clone()).collect(),
        };
        Ok((sending, saved))
    }

    async fn send(&self, copies: Vec<Copy>) -> Vec<Copy> {
        let is_ready = |copy: &Copy| {
            let has_limit = matches!(copy.kind, CopyKind::Entry { limit: Some(_) });
            copy.state == CopyState::Pending && has_limit
        };
        let (ready, others): (Vec<_>, Vec<_>) = copies.into_iter().partition(is_ready);
        let (prepared, ended) = self
            .prepare(&mut Login::default(), ready, Duration::ZERO)
            .await;
        let Some(Prepared { token, ready }) = prepared else {
            return [others, ended].concat();
        };
        let now = self.ctx.clock.now();
        let (waiting, ready): (Vec<_>, Vec<_>) = ready
            .into_iter()
            .partition(|one| one.waits_for_cover(now) || is_against(self.ctx, &one.copy));
        // The others of the fill do not wait for these.
        let waiting = self.send_each(copies_of(&waiting));
        let ready = self.send_ready(Prepared { token, ready });
        let (sent, waited) = join(ready, waiting).await;
        [sent, others, ended, waited].concat()
    }

    async fn send_ready(&self, prepared: Prepared) -> Vec<Copy> {
        let (requests, unsaved) = match prepared.ready.is_empty() {
            true => return Vec::new(),
            false => self.requests(prepared).await,
        };
        let sent = join_all(requests.into_iter().map(|request| self.run(request))).await;
        let alone = sent.iter().flat_map(|outcome| outcome.alone.clone());
        let alone = self.send_each(alone.collect()).await;
        let done = sent.into_iter().flat_map(|outcome| outcome.done);
        done.chain(unsaved).chain(alone).collect()
    }

    /// Each with a request of its own.
    async fn send_each(&self, copies: Vec<Copy>) -> Vec<Copy> {
        let sent = copies.into_iter().map(|copy| self.send_alone(copy));
        join_all(sent).await.concat()
    }

    /// Waits, gets what a request needs, and then checks the entries. None when
    /// none of them is left. The others have ended.
    ///
    /// An entry for which the wait is too long ends before it.
    pub(super) async fn prepare(
        &self,
        login: &mut Login,
        copies: Vec<Copy>,
        wait: Duration,
    ) -> (Option<Prepared>, Vec<Copy>) {
        let (mut left, mut ended, mut wait) = (copies, Vec::new(), wait);
        let mut since = self.heard;
        while let Some(first) = left.first() {
            let instrument = first.key.instrument.clone();
            let market = market_of(self.ctx, &instrument).await;
            if !wait.is_zero() {
                let (in_time, late) = self.check_all(left, market.as_ref(), wait, since).await;
                ended.extend(late);
                left = copies_of(&in_time);
                if left.is_empty() {
                    break;
                }
                self.ctx.clock.pause(wait).await;
                since = self.ctx.papers.so_far();
            }
            match login.token(self.ctx).await {
                Ok(token) => {
                    ask_who_is_paper(self.ctx, since).await;
                    let market = market_by_now(self.ctx, &instrument, market).await;
                    let market = market.as_ref();
                    ask_after_closing(self.ctx, &instrument, market, Purpose::Entry).await;
                    let (ready, late) = self.check_all(left, market, Duration::ZERO, since).await;
                    ended.extend(late);
                    let prepared = Prepared { token, ready };
                    return (Some(prepared).filter(|it| !it.ready.is_empty()), ended);
                }
                Err(TokenError::Unavailable) => wait = self.ctx.timings.retry_wait,
                Err(TokenError::AccessRemoved) => {
                    ended.extend(self.without_login(&left).await);
                    break;
                }
            }
        }
        (None, ended)
    }

    /// Those that may be sent after `wait`, and those that were ended because
    /// they may not.
    async fn check_all(
        &self,
        copies: Vec<Copy>,
        market: Option<&Market>,
        wait: Duration,
        since: Since,
    ) -> (Vec<Checked>, Vec<Copy>) {
        let checks = copies
            .iter()
            .map(|copy| self.check(copy, market, wait, since));
        divided(join_all(checks).await)
    }

    async fn check(
        &self,
        copy: &Copy,
        market: Option<&Market>,
        wait: Duration,
        since: Since,
    ) -> Result<Checked, Ended> {
        let checked = match Checked::read(self.ctx, copy, market).await {
            Ok(checked) => checked,
            Err(error) => {
                tracing::error!(copy = copy.id, %error, "an entry was not checked");
                return Err(Box::new(copy.clone()));
            }
        };
        self.in_time(checked, wait, since).await
    }

    /// Reads the clock. Gives the ended copy when it may not be sent `wait` from
    /// now. Who has a paper account must have been said after `since`.
    pub(super) async fn in_time(
        &self,
        checked: Checked,
        wait: Duration,
        since: Since,
    ) -> Result<Checked, Ended> {
        // Who has a paper account can become known during a wait.
        let is_kept_out = wait.is_zero() && !may_enter(self.ctx, &checked.copy.follower, since);
        let allowed = match is_kept_out {
            true => Err(SkipReason::OnlyPaper),
            false => checked.allows(self.filled_at, self.ctx.clock.now(), wait),
        };
        match allowed {
            Ok(()) => Ok(checked),
            Err(reason) => Err(Box::new(skip(self.ctx, &checked.copy, reason).await)),
        }
    }

    /// Saves the entries as sent, all in one request when it is the first of
    /// this fill. Cirrus keeps a key together with the request, so the key of
    /// the first one can never be used for others.
    async fn requests(&self, prepared: Prepared) -> (Vec<Request>, Vec<Copy>) {
        let Prepared { token, ready } = prepared;
        let _turn = self.ctx.first_request.lock().await;
        let entries = match self
            .ctx
            .store
            .entries_of(&self.ctx.user, self.fill_id)
            .await
        {
            Ok(entries) => entries,
            Err(error) => {
                tracing::error!(fill = self.fill_id, %error, "entries were not sent");
                return (Vec::new(), copies_of(&ready));
            }
        };
        let Some(sending) = self.ctx.gate.send() else {
            return (Vec::new(), copies_of(&ready));
        };
        let is_first = entries.iter().all(|copy| copy.sent_at.is_none());
        let groups: Vec<(u32, Vec<Checked>)> = match is_first {
            true => vec![(TOGETHER, ready)],
            false => {
                let alone = ready.into_iter();
                let alone = alone.map(|entry| (self.place(&entry.copy), vec![entry]));
                alone.collect()
            }
        };
        let (mut requests, mut unsaved) = (Vec::new(), Vec::new());
        for (attempt, copies) in groups {
            let (copies, failed) = self.mark_all(copies, attempt).await;
            unsaved.extend(failed);
            if !copies.is_empty() {
                requests.push(Request::new(
                    copies,
                    attempt,
                    token.clone(),
                    sending.clone(),
                ));
            }
        }
        (requests, unsaved)
    }

    fn place(&self, copy: &Copy) -> u32 {
        let place = self.all.iter().position(|id| *id == copy.id);
        // An entry of this fill is always among them. One that is not would
        // get a key that nobody else has.
        let place = place.unwrap_or(self.all.len()) + 1;
        u32::try_from(place).unwrap_or(u32::MAX)
    }

    /// Those that are saved as sent now, and those that are not, which must not
    /// be sent.
    pub(super) async fn mark_all(
        &self,
        entries: Vec<Checked>,
        attempt: u32,
    ) -> (Vec<Checked>, Vec<Copy>) {
        let (mut marked, mut failed) = (Vec::new(), Vec::new());
        for entry in entries {
            match self.mark(&entry.copy, attempt).await {
                Ok(copy) => marked.push(entry.with(copy)),
                Err(error) => {
                    let copy = entry.copy;
                    tracing::warn!(copy = copy.id, %error, "an entry was not saved as sent");
                    failed.push(self.newest(copy).await);
                }
            }
        }
        (marked, failed)
    }

    /// Fails when the copy is not as it was read, or when this process may no
    /// longer write. So it is never sent by two of them.
    async fn mark(&self, copy: &Copy, attempt: u32) -> Result<Copy, StoreError> {
        let ctx = self.ctx;
        let sent = Copy {
            state: CopyState::Sent,
            client_tag: Some(client_tag(&ctx.user, &copy.id)),
            attempt,
            sent_at: Some(ctx.clock.now()),
            ..copy.clone()
        };
        ctx.save(&CopyChange::new(copy, &sent)).await?;
        Ok(sent)
    }

    pub(super) async fn newest(&self, copy: Copy) -> Copy {
        find(self.ctx, &copy.id).await.unwrap_or(copy)
    }

    async fn send_alone(&self, copy: Copy) -> Vec<Copy> {
        let attempt = self.place(&copy);
        let copy = match self.wait_for_cover(copy).await {
            Ok(copy) => copy,
            Err(ended) => return vec![*ended],
        };
        let copy = match self.look_for_own_units(copy).await {
            Ok(copy) => copy,
            Err(ended) => return vec![*ended],
        };
        let mut login = Login::default();
        let (prepared, ended) = self.prepare(&mut login, vec![copy], Duration::ZERO).await;
        let Some(Prepared { token, ready }) = prepared else {
            return ended;
        };
        let Some(sending) = self.ctx.gate.send() else {
            return copies_of(&ready);
        };
        let (copies, failed) = self.mark_all(ready, attempt).await;
        if copies.is_empty() {
            return failed;
        }
        // One entry never leaves others to be sent alone.
        self.run(Request::new(copies, attempt, token, sending))
            .await
            .done
    }
}

/// An entry that may not be sent, as it is saved.
pub(super) type Ended = Box<Copy>;

/// Entries that may be sent now, with the token for it.
pub(super) struct Prepared {
    pub(super) token: Secret,
    pub(super) ready: Vec<Checked>,
}

pub(super) fn copies_of(entries: &[Checked]) -> Vec<Copy> {
    entries.iter().map(|entry| entry.copy.clone()).collect()
}

/// Those that are still in time, and those that have ended.
pub(super) fn divided(results: Vec<Result<Checked, Ended>>) -> (Vec<Checked>, Vec<Copy>) {
    let (ready, ended): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    let ready = ready.into_iter().filter_map(Result::ok).collect();
    let ended = ended.into_iter().filter_map(Result::err);
    (ready, ended.map(|copy| *copy).collect())
}
