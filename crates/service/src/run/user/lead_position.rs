//! Whether the lead holds what its orders say. When it does not, something has
//! changed the position without an order that could be counted. Nothing is sent
//! for that: the user is told and decides.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::NaiveDate;
use tradinx_core::{
    is_over, lead_differs, AccountId, Book, InstrumentId, LeadDiffers, PositionKey, Setup,
};

use super::state::UserLoop;
use super::texts;
use super::today::last_day_of;
use crate::alerts::{Alert, AlertKind, SavedAlert, Solved};
use crate::india;
use crate::store::{Found, StoreError};

/// A fill and the position that it leads to do not arrive together, so a
/// difference must stay the same for this long.
const SETTLED: Duration = Duration::from_secs(30);

/// Each position that differs in a setup, and since when.
pub type Differs = BTreeMap<(String, PositionKey), (LeadDiffers, Duration)>;

impl UserLoop {
    /// `setups` are all of the user, and `alerts` all that are open. Call it
    /// after the books were looked at.
    pub(super) async fn look_at_leads(
        &mut self,
        setups: &Found<Setup>,
        alerts: &[SavedAlert],
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let before = std::mem::take(&mut self.daily.differs);
        let told = alerts.iter().map(|row| &row.alert);
        let told: Vec<&Alert> = told
            .filter(|alert| alert.kind == AlertKind::PositionChanged)
            .collect();
        let is_of =
            |alert: &Alert, setup: &Setup| alert.setup_id.as_deref() == Some(setup.id.as_str());
        for alert in &told {
            let id = alert.setup_id.as_deref();
            let is_unreadable = id.is_some_and(|id| setups.is_unreadable(id));
            if !is_unreadable && !setups.rows.iter().any(|setup| is_of(alert, setup)) {
                self.is_as_expected(alert).await?;
            }
        }
        for setup in &setups.rows {
            let own = told.iter().filter(|alert| is_of(alert, setup));
            let own: Vec<&Alert> = own.copied().collect();
            self.look_at_lead(setup, &own, &before, today).await?;
        }
        Ok(())
    }

    async fn look_at_lead(
        &mut self,
        setup: &Setup,
        told: &[&Alert],
        before: &Differs,
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let Some(book) = self.daily.book(&setup.id).cloned() else {
            return Ok(());
        };
        let is_counted = self.is_counted(setup, &book);
        let goes_on = |id: &InstrumentId| last_day_of(&self.ctx, id) >= Some(today);
        let differs = match (is_counted, self.nets_of_lead(setup)) {
            // It copies nothing any more, so it has nothing to say.
            (false, _) => Vec::new(),
            (true, Some(nets)) => differences(&book, &nets, goes_on),
            // Nobody knows it now, and what was told stays.
            (true, None) => return Ok(()),
        };
        let is_about = |alert: &Alert, row: &LeadDiffers| alert.key.as_ref() == Some(&row.key);
        for alert in told {
            if !differs.iter().any(|row| is_about(alert, row)) {
                self.is_as_expected(alert).await?;
            }
        }
        let (trading, now) = (self.trades_in(&setup.lead, today), self.ctx.clock.steady());
        let settled = differs
            .into_iter()
            .filter(|row| !trading.contains(&row.key.instrument));
        for row in settled {
            let place = (setup.id.clone(), row.key.clone());
            let since = since(before, &place, &row).unwrap_or(now);
            if now.saturating_sub(since) >= SETTLED {
                let earlier = told.iter().find(|alert| is_about(alert, &row));
                self.tell_difference(
                    texts::position_changed(setup, &book, &row),
                    earlier.copied(),
                )
                .await?;
            }
            self.daily.differs.insert(place, (row, since));
        }
        Ok(())
    }

    /// None when nobody knows now what the lead holds or what it has traded.
    fn nets_of_lead(&self, setup: &Setup) -> Option<Vec<(PositionKey, i64)>> {
        let lead = &setup.lead;
        // One whose orders were not heard is away too.
        let is_known = !self.away.contains_key(lead) && !self.is_failing(&setup.id);
        let nets = self.ctx.known.nets(lead).filter(|_| is_known)?;
        Some(nets.into_iter().collect())
    }

    /// The instruments of which the lead has an order that is not finished. One
    /// of an earlier day is over as soon as the order book of today was heard.
    fn trades_in(&self, lead: &AccountId, today: NaiveDate) -> BTreeSet<InstrumentId> {
        let is_heard_today = self.daily.heard_on.get(lead) == Some(&today);
        let open = self.rows.of(lead).filter(|row| !row.state.is_final());
        let open = open.filter(|row| !is_heard_today || india::day(row.created_at) == today);
        open.map(|row| row.instrument_token.clone()).collect()
    }

    /// Told once. Later only the numbers of the alert change.
    async fn tell_difference(
        &self,
        alert: Alert,
        earlier: Option<&Alert>,
    ) -> Result<(), StoreError> {
        match earlier {
            None => {
                self.ctx.raise(alert).await;
                Ok(())
            }
            Some(earlier) if earlier.text == alert.text => Ok(()),
            Some(_) => self.ctx.store.raise_alert(&self.ctx.user, &alert).await,
        }
    }

    async fn is_as_expected(&self, alert: &Alert) -> Result<(), StoreError> {
        let solved = Solved {
            kinds: vec![AlertKind::PositionChanged],
            account: alert.account.clone(),
            key: alert.key.clone(),
            setup_id: alert.setup_id.clone(),
            copy_id: None,
        };
        self.ctx.store.solve_alerts(&self.ctx.user, &solved).await
    }
}

/// Since when it differs in the same way. None when that is new.
fn since(before: &Differs, place: &(String, PositionKey), row: &LeadDiffers) -> Option<Duration> {
    let (same, since) = before.get(place)?;
    (same == row).then_some(*since)
}

/// A broker can go on listing a contract that is over. `goes_on` is true for one
/// whose last day is known and still to come. When the book has an older one that
/// is over, the number was used again.
fn differences(
    book: &Book,
    nets: &[(PositionKey, i64)],
    goes_on: impl Fn(&InstrumentId) -> bool,
) -> Vec<LeadDiffers> {
    let differs = lead_differs(book, nets).into_iter();
    let is_listed = |id: &InstrumentId| !is_over(book, id) || goes_on(id);
    differs
        .filter(|row| is_listed(&row.key.instrument))
        .collect()
}

#[cfg(test)]
mod tests {
    use tradinx_core::Expiry;

    use super::*;
    use crate::samples::key;

    fn differs(held: i64) -> LeadDiffers {
        LeadDiffers {
            key: key("I1"),
            expected: 75,
            held,
        }
    }

    /// The lead has bought it with an order that nobody can use.
    #[test]
    fn a_new_contract_with_an_old_number_is_not_over() {
        let old = Expiry {
            instrument: key("I1").instrument,
            last_day: "2027-01-15".parse().unwrap(),
            is_over: true,
        };
        let book = Book {
            expiries: vec![old],
            ..Book::begin("S1", &[], &[])
        };
        let seen = |goes_on: bool| differences(&book, &[(key("I1"), 75)], |_| goes_on).len();
        assert_eq!((seen(false), seen(true)), (0, 1));
    }

    #[test]
    fn another_difference_begins_anew() {
        let place = |setup: &str| (setup.to_string(), key("I1"));
        let began = Duration::from_secs(7);
        let before: Differs = [(place("S1"), (differs(0), began))].into();
        assert_eq!(since(&before, &place("S1"), &differs(0)), Some(began));
        assert_eq!(since(&before, &place("S1"), &differs(25)), None);
        assert_eq!(since(&before, &place("S2"), &differs(0)), None);
    }
}
