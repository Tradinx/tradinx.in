//! "Done" when the position of the lead has changed without an order: the book
//! goes on from what the lead really holds. Units that followers then hold too much
//! go only when the user asks for it.

use std::fmt;

use tokio::sync::oneshot;
use tradinx_core::{
    is_over, take_lead_position, units_by_hand, AccountId, Book, LeadOrder, NotYet, PositionKey,
    Seen, Setup, Step,
};

use super::begin::{LeadRead, Meant, NotReady, ReadPositions};
use super::conflicts::Conflicts;
use super::moment::{Not, Reason};
use super::state::UserLoop;
use super::today::{book_of_today, contracts_of, last_day_of};
use crate::alerts::{AlertKind, Solved};
use crate::store::StoreError;

/// The book counts from what the lead holds now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenOver {
    /// Units of this position that the lead does not hold any more, below 0 when
    /// they were sold. Nothing exits them until the user asks for it.
    pub only_by_hand: Vec<(AccountId, i64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TakeLeadError {
    /// What must be known of the lead was not known in time.
    NotReady(NotReady),
    AccessRemoved,
    /// The setup does not exist.
    NotFound,
    /// The lead holds another number now than the user has seen. Nothing was
    /// changed.
    Changed {
        held: i64,
    },
    /// The orders of the lead cannot be saved.
    CopyingFails,
    NotYet(NotYet),
    /// It takes longer than a request may wait. Asking again gives the result.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for TakeLeadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TakeLeadError::NotReady(NotReady::OrderNotUsable) => write!(
                f,
                "The lead has traded this contract today with an order that cannot be read, so \
                 nobody can say what its position is made of. Try again on the next trading day. \
                 Until then no new entries of this contract are copied. Exits go on."
            ),
            TakeLeadError::NotReady(why) => why.fmt(f),
            TakeLeadError::AccessRemoved => write!(f, "Log in with Cirrus again."),
            TakeLeadError::NotFound => write!(f, "The setup does not exist."),
            TakeLeadError::Changed { held } => write!(
                f,
                "The position of the lead has changed again: it is {held} now. Compare it once \
                 more, and then choose \"Done\" again."
            ),
            TakeLeadError::CopyingFails => write!(
                f,
                "Some orders of the lead are not saved yet. They are tried again by themselves. \
                 Try this again in a minute."
            ),
            TakeLeadError::NotYet(why) => why.fmt(f),
            TakeLeadError::GoesOn => write!(f, "This takes longer. Ask again in a minute."),
            TakeLeadError::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for TakeLeadError {}

impl From<NotReady> for TakeLeadError {
    fn from(why: NotReady) -> TakeLeadError {
        TakeLeadError::NotReady(why)
    }
}

impl Reason for TakeLeadError {
    fn of_the_store(error: StoreError) -> TakeLeadError {
        match error {
            StoreError::NotFound => TakeLeadError::NotFound,
            error => TakeLeadError::Store(error),
        }
    }
}

pub struct TakeLead {
    pub setup_id: String,
    pub key: PositionKey,
    /// What the lead held when the user chose "Done", with its sign.
    pub seen: i64,
    pub answer: oneshot::Sender<Result<TakenOver, TakeLeadError>>,
}

/// The lead at one moment.
struct Moment {
    orders: Vec<LeadOrder>,
    net: i64,
}

impl UserLoop {
    /// Nothing else happens in this loop meanwhile, so no order of the lead comes
    /// between its position and the book.
    pub(super) async fn take_lead(
        &mut self,
        request: &TakeLead,
        read: &LeadRead,
        kept: &mut Option<ReadPositions>,
    ) -> Result<TakenOver, Not<TakeLeadError>> {
        if !self.is_ready() {
            return Err(Not::Yet(NotReady::NoFeed));
        }
        if self.ctx.removed.is_not_off(&request.setup_id) {
            return Err(Not::Yet(NotReady::BeingTurnedOff));
        }
        let key = &request.key;
        let setup = self.ctx.setup(&request.setup_id).await?;
        let setup = setup.ok_or(Not::Ever(TakeLeadError::NotFound))?;
        let meant = Meant::Contract(key.instrument.clone(), self.today());
        let (orders, nets) = self.one_moment(&setup.lead, read, kept, &meant)?;
        let net = nets.get(key).copied().unwrap_or_default();
        if net != request.seen {
            return Err(Not::Ever(TakeLeadError::Changed { held: net }));
        }
        // Whatever can be counted is copied first. What is left is no order.
        let known = self.known_orders(&setup.lead);
        self.count_in(&setup, &known, Seen::AfterReconnect).await?;
        if self.is_failing(&setup.id) {
            return Err(Not::Ever(TakeLeadError::CopyingFails));
        }
        let taken = self
            .take_over(&setup, request, &Moment { orders, net })
            .await?;
        self.is_taken_over(&setup, key).await?;
        Ok(taken)
    }

    async fn take_over(
        &mut self,
        setup: &Setup,
        request: &TakeLead,
        moment: &Moment,
    ) -> Result<TakenOver, Not<TakeLeadError>> {
        let mut conflicts = Conflicts::default();
        loop {
            match self.take_over_once(setup, request, moment).await {
                // An exit of a follower has filled meanwhile, for example.
                Err(Not::Yet(NotReady::LeadIsTrading)) if conflicts.can_go_on() => {
                    conflicts.wait().await;
                }
                result => return result,
            }
        }
    }

    async fn take_over_once(
        &mut self,
        setup: &Setup,
        request: &TakeLead,
        moment: &Moment,
    ) -> Result<TakenOver, Not<TakeLeadError>> {
        let (key, today) = (&request.key, self.today());
        let Some((setup, saved)) = self.view(&setup.id).await? else {
            // It is off and holds nothing, so it counts nothing any more.
            return Ok(by_hand(None, key));
        };
        // First without contracts that are over. Later they would take along what the
        // user confirms now.
        let book = book_of_today(&saved, &contracts_of(&self.ctx, &saved), today);
        let goes_on = last_day_of(&self.ctx, &key.instrument) >= Some(today);
        if is_over(&book, &key.instrument) && !goes_on {
            // A broker can go on listing it.
            return Ok(by_hand(Some(&book), key));
        }
        let after = take_lead_position(&book, key, moment.net, &moment.orders, today)
            .map_err(|why| Not::Ever(TakeLeadError::NotYet(why)))?;
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it is done.
            return Err(Not::Yet(NotReady::OrdersNotRead));
        }
        let taken = by_hand(Some(&after), key);
        if after != saved {
            let step = Step {
                book: after,
                fill: None,
                copies: Vec::new(),
                late_price: None,
            };
            self.ctx.save_step(&setup, saved.version, &step).await?;
        }
        Ok(taken)
    }

    /// The next look would find the same. When this fails, that one closes the alert.
    async fn is_taken_over(&mut self, setup: &Setup, key: &PositionKey) -> Result<(), StoreError> {
        let place = (setup.id.clone(), key.clone());
        self.daily.differs.remove(&place);
        self.ctx.unclear.remove(&place);
        let solved = Solved {
            kinds: vec![AlertKind::PositionChanged],
            account: Some(setup.lead.clone()),
            key: Some(key.clone()),
            setup_id: Some(setup.id.clone()),
            copy_id: None,
        };
        let closed = self.ctx.store.solve_alerts(&self.ctx.user, &solved).await;
        self.unless_lost("the position of a lead", closed)
    }
}

fn by_hand(book: Option<&Book>, key: &PositionKey) -> TakenOver {
    let rows = book.into_iter().flat_map(|book| {
        let rows = book.by_hand.iter().filter(|row| row.key == *key);
        rows.map(|row| (row.account.clone(), units_by_hand(book, &row.account, key)))
    });
    TakenOver {
        only_by_hand: rows.filter(|(_, units)| *units != 0).collect(),
    }
}
