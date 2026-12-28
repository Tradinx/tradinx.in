//! What must hold after each step of a player.

use tradinx_core::{Copy, CopyKind, CopyState, Follower, LeadOrder, Seen, SkipReason};

use crate::expected::{entry, lots_for};
use crate::lead::Heard;
use crate::player::{Fills, Given, Id, Job, Player};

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
            let is_entry = matches!(copy.kind, CopyKind::Entry { .. });
            self.given.push(Given {
                follower: copy.follower.clone(),
                lead_order_id: copy.lead_order_id.clone(),
                id: copy.id.clone(),
                is_entry,
                units: copy.units,
                reason: copy.reason,
            });
            if is_entry && copy.state == CopyState::Pending {
                let id = (copy.follower.clone(), copy.key.clone());
                self.shares.enter(id, &copy.lead_order_id, copy.units);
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
        // An exit that did not fill can keep an entry from being sent.
        let is_excused =
            |reason| self.fills != Fills::AtOnce && reason == Some(SkipReason::HoldsOtherSide);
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
            check(
                self.shares.is_met(&id, held, order.lot_size),
                "a follower does not hold its share",
                || format!("{} holds {held}", id.0 .0),
            )?;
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
            let is_known = self.failed.contains(id) || self.in_doubt.iter().any(is_same);
            if !is_leaving && !is_known {
                self.check_side(id)?;
            }
        }
        Ok(())
    }
}
