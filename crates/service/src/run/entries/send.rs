//! From entries to orders.
//!
//! Two rules keep an entry from being placed twice. It is saved as sent before
//! its request leaves, and nothing that is saved as sent is ever taken up
//! again. And a request is only repeated, with the same key and body, when the
//! earlier try is known to have placed nothing.

use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use tradinx_core::{Copy, CopyKind, CopyState};

use super::super::ids::client_tag;
use super::super::Ctx;
use super::check::check;
use super::request::Request;
use super::save::{find, skip};
use crate::store::StoreError;

/// The number of the request that carries all followers of a fill. An entry
/// that is sent alone uses its place in the fill, from 1.
const TOGETHER: u32 = 0;

/// Sends the entries that are still to be sent, one request per fill, and gives
/// all of them back as they are saved then, in the same order. The others are
/// not touched. Entries without a limit wait for `price_entries`.
///
/// One that comes back `Pending` with a limit could not be saved, so nothing
/// was sent: give it here again.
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
    filled_at: Option<DateTime<Utc>>,
    /// The IDs of all entries of the fill, in their fixed order.
    all: Vec<String>,
}

impl<'a> Sending<'a> {
    async fn begin(ctx: &'a Ctx, fill_id: &'a str) -> Result<(Sending<'a>, Vec<Copy>), StoreError> {
        let fill = ctx.store.fill(&ctx.user, fill_id).await?;
        let saved = ctx.store.entries_of(&ctx.user, fill_id).await?;
        let sending = Sending {
            ctx,
            fill_id,
            filled_at: fill.and_then(|fill| fill.at),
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
        let (ready, ended) = self.check_all(ready, Duration::ZERO).await;
        let (requests, unsaved) = self.requests(ready).await;
        let sent = join_all(requests.into_iter().map(|request| self.run(request))).await;
        let alone = sent.iter().flat_map(|outcome| outcome.alone.clone());
        let alone = join_all(alone.map(|copy| self.send_alone(copy))).await;
        let done = sent.into_iter().flat_map(|outcome| outcome.done);
        let rest = [others, ended, unsaved, alone.concat()];
        done.chain(rest.into_iter().flatten()).collect()
    }

    /// Those that may be sent after `wait`, and those that were ended because
    /// they may not.
    pub(super) async fn check_all(
        &self,
        copies: Vec<Copy>,
        wait: Duration,
    ) -> (Vec<Copy>, Vec<Copy>) {
        let (mut ready, mut ended) = (Vec::new(), Vec::new());
        for copy in copies {
            match check(self.ctx, &copy, self.filled_at, wait).await {
                Ok(Ok(())) => ready.push(copy),
                Ok(Err(reason)) => ended.push(skip(self.ctx, &copy, reason).await),
                Err(error) => {
                    tracing::error!(copy = copy.id, %error, "an entry was not checked");
                    ended.push(copy);
                }
            }
        }
        (ready, ended)
    }

    /// Saves the entries as sent, all in one request when it is the first of
    /// this fill. Cirrus keeps a key together with the request, so the key of
    /// the first one can never be used for others.
    async fn requests(&self, copies: Vec<Copy>) -> (Vec<Request>, Vec<Copy>) {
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
                return (Vec::new(), copies);
            }
        };
        let is_first = entries.iter().all(|copy| copy.sent_at.is_none());
        let groups: Vec<(u32, Vec<Copy>)> = match is_first {
            true => vec![(TOGETHER, copies)],
            false => {
                let alone = copies.into_iter();
                alone.map(|copy| (self.place(&copy), vec![copy])).collect()
            }
        };
        let (mut requests, mut unsaved) = (Vec::new(), Vec::new());
        for (attempt, copies) in groups {
            let (copies, failed) = self.mark_all(copies, attempt).await;
            unsaved.extend(failed);
            if !copies.is_empty() {
                requests.push(Request::new(copies, attempt));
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
    pub(super) async fn mark_all(&self, copies: Vec<Copy>, attempt: u32) -> (Vec<Copy>, Vec<Copy>) {
        let (mut marked, mut failed) = (Vec::new(), Vec::new());
        for copy in copies {
            match self.mark(&copy, attempt).await {
                Ok(copy) => marked.push(copy),
                Err(error) => {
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
        let save = ctx
            .store
            .save_copy(&ctx.lease, &ctx.user, copy, &sent, None);
        save.await?;
        Ok(sent)
    }

    pub(super) async fn newest(&self, copy: Copy) -> Copy {
        find(self.ctx, &copy.id).await.unwrap_or(copy)
    }

    async fn send_alone(&self, copy: Copy) -> Vec<Copy> {
        let (ready, ended) = self.check_all(vec![copy], Duration::ZERO).await;
        let Some(copy) = ready.first() else {
            return ended;
        };
        let attempt = self.place(copy);
        let (copies, failed) = self.mark_all(ready, attempt).await;
        if copies.is_empty() {
            return failed;
        }
        // One entry never leaves others to be sent alone.
        self.run(Request::new(copies, attempt)).await.done
    }
}
