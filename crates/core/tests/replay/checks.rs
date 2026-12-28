//! What must hold after each step of a player.

use tradinx_core::{Copy, CopyKind, CopyState, Follower, LeadOrder, Seen, SkipReason};

use crate::common::OWN_APP;
use crate::expected::{entry, is_limit_right, lots_for};
use crate::lead::Heard;
use crate::player::{Fills, Given, Id, Job, Player};

/// Each order of the copier has a tag that begins like this.
pub const OWN_TAG: &str = "tdx-1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub check: &'static str,
    pub detail: String,
}

pub type Checked = Result<(), Failure>;

pub fn check(is_right: bool, check: &'static str, detail: impl FnOnce() -> String) -> Checked {
    match is_right {
        true => Ok(()),
        false => Err(Failure {
            check,
            detail: detail(),
        }),
    }
}

impl Player<'_> {
    /// The same update once more changes nothing, and neither does an order that
    /// the copier has sent itself. That is only tried when there `is_new` fill.
    pub(super) fn check_ignored(&self, order: &LeadOrder, seen: Seen, is_new: bool) -> Checked {
        let own = |tag: Option<&str>, app: Option<&str>| LeadOrder {
            order_id: order.order_id.as_ref().map(|id| format!("{id}-own")),
            client_tag: tag.map(str::to_string),
            partner_client_id: app.map(str::to_string),
            ..order.clone()
        };
        let again = [("the same update again changes something", order.clone())];
        let own = [
            ("an order with an own tag counts", own(Some(OWN_TAG), None)),
            ("an order of the own app counts", own(None, Some(OWN_APP))),
        ];
        let own = own.into_iter().filter(|_| is_new);
        for (name, order) in again.into_iter().chain(own) {
            let step = self.step(&order, seen);
            let is_ignored = step.copies.is_empty() && step.book == self.book;
            check(is_ignored, name, || format!("{:?}", step.copies))?;
        }
        Ok(())
    }

    pub(super) fn check_lead(&self, order: &LeadOrder, heard: &Heard, units: i64) -> Checked {
        check(heard.units == units, "the lead's fill", || {
            format!("{units} units, not {}", heard.units)
        })?;
        let mut nets = self.book.lead_net.iter();
        let net = nets.find(|(key, _)| *key == order.key);
        let (net, expected) = (net.map_or(0, |row| row.1), self.lead.net(&order.key));
        check(net == expected, "the lead's position", || {
            format!("{net}, not {expected}")
        })
    }

    /// Every ID is new, and each follower gets the entry that is due to it: not
    /// twice, not less and not later.
    pub(super) fn check_given(
        &mut self,
        order: &LeadOrder,
        heard: &Heard,
        seen: Seen,
        copies: &[Copy],
    ) -> Checked {
        for copy in copies {
            let is_new = self.ids.insert(copy.id.clone());
            check(is_new, "a copy is given twice", || copy.id.clone())?;
            let (is_entry, limit) = match &copy.kind {
                CopyKind::Entry { limit } => (true, *limit),
                CopyKind::Exit { .. } => (false, None),
            };
            self.given.push(Given {
                follower: copy.follower.clone(),
                lead_order_id: copy.lead_order_id.clone(),
                id: copy.id.clone(),
                is_entry,
                units: copy.units,
                reason: copy.reason,
                limit,
            });
            if is_entry && copy.state == CopyState::Pending {
                self.check_limit(copy, heard)?;
                self.positions.enter(copy);
                let id = (copy.follower.clone(), copy.lead_order_id.clone());
                *self.entered.entry(id).or_default() += copy.units;
            }
        }
        for follower in &self.setup.followers {
            let expected = entry(follower, order, heard, seen, self.conditions.now);
            self.check_entry(follower, order, heard, expected, copies)?;
        }
        Ok(())
    }

    fn check_limit(&self, copy: &Copy, heard: &Heard) -> Checked {
        let CopyKind::Entry { limit } = copy.kind else {
            return Ok(());
        };
        let mut followers = self.setup.followers.iter();
        let is_right = followers.any(|row| {
            row.account == copy.follower && is_limit_right(row, copy.side, heard.price, limit)
        });
        check(is_right, "the limit of an entry", || {
            format!("{limit:?} for a price of {:?}", heard.price)
        })
    }

    fn check_entry(
        &self,
        follower: &Follower,
        order: &LeadOrder,
        heard: &Heard,
        expected: Option<(i64, Option<SkipReason>)>,
        copies: &[Copy],
    ) -> Checked {
        let entries = copies.iter().filter(|copy| {
            matches!(copy.kind, CopyKind::Entry { .. }) && copy.follower == follower.account
        });
        // An exit that did not fill keeps an entry from being sent.
        let id = (follower.account.clone(), order.key.clone());
        let holds_other_side = self.held_by(&id) * order.side.sign() < 0;
        let is_excused = |reason| {
            let is_other = reason == Some(SkipReason::HoldsOtherSide);
            self.fills != Fills::AtOnce && is_other && holds_other_side
        };
        let found: Vec<_> = entries.map(|copy| (copy.units, copy.reason)).collect();
        let is_right = match (found.as_slice(), expected) {
            ([], None) => true,
            ([(units, reason)], Some((due, None))) => {
                *units == due && (reason.is_none() || is_excused(*reason))
            }
            ([one], Some(due)) => *one == due,
            _ => false,
        };
        check(is_right, "an entry", || {
            format!("{}: {found:?}, not {expected:?}", follower.account.0)
        })?;
        let Some(order_id) = &order.order_id else {
            return Ok(());
        };
        let id = (follower.account.clone(), order_id.clone());
        let units = self.entered.get(&id).copied().unwrap_or(0);
        let most = lots_for(&follower.size, heard.opened, order.lot_size) * order.lot_size;
        check(units <= most, "copied more than the lead opened", || {
            format!("{}: {units} of {most}", follower.account.0)
        })
    }

    /// Everything has filled, so each follower holds its share, on the lead's
    /// side.
    pub(super) fn check_exact(&self, order: &LeadOrder) -> Checked {
        for follower in &self.setup.followers {
            let id = (follower.account.clone(), order.key.clone());
            self.check_side(&id)?;
            self.check_count(&id)?;
            let held = self.held_by(&id);
            let exact = self.positions.exact(&id);
            check(held == exact, "a follower does not hold its share", || {
                format!("{} holds {held}, not {exact}", id.0 .0)
            })?;
        }
        Ok(())
    }

    pub(super) fn held_by(&self, id: &Id) -> i64 {
        self.held.get(id).copied().unwrap_or(0)
    }

    /// No units on a side that the lead is not on. So a follower is flat when the
    /// lead is.
    pub(super) fn check_side(&self, id: &Id) -> Checked {
        let (held, lead) = (self.held_by(id), self.lead.net(&id.1));
        check(
            held == 0 || held.signum() == lead.signum(),
            "units on a side that the lead is not on",
            || format!("{} holds {held}, the lead {lead}", id.0 .0),
        )
    }

    pub(super) fn check_count(&self, id: &Id) -> Checked {
        let held = self.held_by(id);
        let row = self.book.held_by(&id.0, &id.1);
        let units = row.map_or(0, |row| row.units);
        check(units == held, "the book counts other units", || {
            format!("{} has {held}, the book says {units}", id.0 .0)
        })
    }

    /// Units on a side that the lead has left must be on their way out, or the
    /// last exit has failed or is in doubt.
    pub(super) fn check_rough(&self) -> Checked {
        for id in self.held.keys() {
            self.check_count(id)?;
            let is_same = |copy: &Copy| copy.follower == id.0 && copy.key == id.1;
            let is_exit = |job: &Job| matches!(job.copy.kind, CopyKind::Exit { .. });
            let mut exits = self.queue.iter().filter(|job| is_exit(job));
            let is_leaving = exits.any(|job| is_same(&job.copy));
            let held = self.held_by(id);
            let mut doubted = self.in_doubt.iter();
            let is_doubted = doubted.any(|exit| is_same(exit) && exit.side.sign() * held < 0);
            let is_known = self.failed.contains(id) || is_doubted;
            if !is_leaving && !is_known {
                self.check_side(id)?;
            }
            check(
                self.positions.is_enough(id, held),
                "a follower has sold more than it owes",
                || format!("{} holds {held}", id.0 .0),
            )?;
        }
        Ok(())
    }
}
