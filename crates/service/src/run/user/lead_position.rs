//! Whether the lead holds what its orders say. When it does not, something has
//! changed the position without an order that could be counted. Nothing is sent
//! for that: the user is told and decides.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::NaiveDate;
use tradinx_core::{
    is_over, lead_differs, AccountId, Book, InstrumentId, LeadDiffers, PositionKey, Setup,
};

use super::super::hours::has_closed;
use super::super::market::market_seldom;
use super::super::unclear;
use super::differing::Differing;
use super::state::UserLoop;
use super::texts;
use super::today::last_day_of;
use crate::alerts::{Alert, AlertKind, SavedAlert, Solved};
use crate::india;
use crate::store::{Found, StoreError};

/// A fill and the position that it leads to do not arrive together, so a
/// difference must stay the same for this long.
const SETTLED: Duration = Duration::from_secs(30);

/// The same while the lead has an open order in the contract. Such an order can
/// rest for the whole day, so it never holds this up for longer.
const SETTLED_WITH_AN_ORDER: Duration = Duration::from_secs(120);

/// A position of a setup.
type Place = (String, PositionKey);

/// Each position that differs in a setup, or did just before.
pub type Differs = BTreeMap<Place, Differing>;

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
        let unsaved = before.iter().filter(|(_, row)| row.is_unsaved);
        let unsaved = unsaved.map(|(place, _)| place.clone());
        let open = unclear::told(alerts.iter().map(|row| &row.alert));
        self.ctx
            .unclear
            .set(open.into_iter().chain(unsaved).collect());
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
                let closed = self.is_as_expected(alert).await;
                self.unless_lost("a position of a lead", closed)?;
            }
        }
        for setup in &setups.rows {
            let own = told.iter().filter(|alert| is_of(alert, setup));
            let own: Vec<&Alert> = own.copied().collect();
            let looked = self.look_at_lead(setup, &own, &before, today).await;
            self.unless_lost(&setup.id, looked)?;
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
        let is_settled = |key: &PositionKey| self.is_settled(&book, &key.instrument, today);
        let (settled, differs): (Vec<_>, Vec<_>) =
            differs.into_iter().partition(|row| is_settled(&row.key));
        let due = self.remember(setup, differs, before, today);
        for alert in told {
            let place = alert.key.clone().map(|key| (setup.id.clone(), key));
            let is_known = place.is_some_and(|place| self.daily.differs.contains_key(&place));
            if !is_known && !settled.iter().any(|row| is_about(alert, row)) {
                self.is_as_expected(alert).await?;
            }
        }
        for (row, differing) in due {
            let earlier = told.iter().find(|alert| is_about(alert, &row));
            let alert = texts::position_changed(setup, &book, &row);
            let place = (setup.id.clone(), row.key.clone());
            self.ctx.unclear.add(place.clone());
            let is_saved = self.tell(alert, earlier.copied(), &differing).await;
            if let Ok(is_saved) = is_saved {
                self.daily.differs.insert(place, differing.told(is_saved));
            }
            self.unless_lost(&setup.id, is_saved.map(|_| ()))?;
        }
        Ok(())
    }

    /// Remembers all of them, so that an error with one does not begin the time of
    /// the others anew. Gives those that differ for long enough.
    fn remember(
        &mut self,
        setup: &Setup,
        differs: Vec<LeadDiffers>,
        before: &Differs,
        today: NaiveDate,
    ) -> Vec<(LeadDiffers, Differing)> {
        let (trading, now) = (self.trades_in(&setup.lead, today), self.ctx.clock.steady());
        let own = before.iter().filter(|((id, _), _)| *id == setup.id);
        for (place, before) in own {
            let known = Differing::after(Some(before), 0, now);
            let known = known.filter(|_| !differs.iter().any(|row| row.key == place.1));
            let known = known.map(|known| (place.clone(), known));
            self.daily.differs.extend(known);
        }
        let mut due = Vec::new();
        for row in differs {
            let place = (setup.id.clone(), row.key.clone());
            let more = row.held - row.expected;
            let Some(known) = Differing::after(before.get(&place), more, now) else {
                continue;
            };
            self.daily.differs.insert(place, known);
            let wait = match trading.contains(&row.key.instrument) {
                true => SETTLED_WITH_AN_ORDER,
                false => SETTLED,
            };
            if now.saturating_sub(known.since) >= wait {
                due.push((row, known));
            }
        }
        due
    }

    /// Tells it once. Later only the numbers of the alert change. False when the
    /// user was told and the alert is not saved.
    async fn tell(
        &self,
        alert: Alert,
        earlier: Option<&Alert>,
        differing: &Differing,
    ) -> Result<bool, StoreError> {
        match earlier {
            None if !differing.is_unsaved => return Ok(self.ctx.raise(alert).await),
            Some(earlier) if earlier.text == alert.text => return Ok(true),
            _ => {}
        }
        let store = &self.ctx.store;
        store.raise_alert(&self.ctx.user, &alert).await?;
        Ok(true)
    }

    /// True in the evening of the last day of a contract. A broker can take it out
    /// of the positions before the day is over.
    fn is_settled(&self, book: &Book, instrument: &InstrumentId, today: NaiveDate) -> bool {
        let mut known = book.expiries.iter();
        let known = known.find(|row| row.instrument == *instrument);
        let known = known.map(|row| row.last_day);
        let market = market_seldom(&self.ctx, instrument);
        last_day_of(&self.ctx, instrument).max(known) == Some(today)
            && has_closed(market.as_ref(), self.ctx.clock.now())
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

    async fn is_as_expected(&self, alert: &Alert) -> Result<(), StoreError> {
        let solved = Solved {
            kinds: vec![AlertKind::PositionChanged],
            account: alert.account.clone(),
            key: alert.key.clone(),
            setup_id: alert.setup_id.clone(),
            copy_id: None,
        };
        self.ctx.store.solve_alerts(&self.ctx.user, &solved).await?;
        if let Some(place) = unclear::place_of(alert) {
            self.ctx.unclear.remove(&place);
        }
        Ok(())
    }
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
}
