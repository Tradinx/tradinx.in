//! "Done": the user has taken care of what an alert names. When it names units, they
//! leave the book, so that no exit sells them again. Before that they are compared with
//! what the account really holds, which is read beside the loop.

mod claims;
mod compare;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fmt;

use chrono::{DateTime, Utc};
use tokio::sync::oneshot;
use tradinx_core::{open_units, AccountId, Book, Copy, NotYet, PositionKey, SetupState};

use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::exit_now::ExitNow;
use super::leaving::ExitAll;
use super::numbers::{in_words, list, Unfit};
use super::state::{Report, UserLoop};
use crate::alerts::{AlertKind, SavedAlert};
use crate::store::{DoneChange, StoreError};
use claims::{after, all_of, asks, exits_of, without, Asks, Claim};
pub(super) use compare::{filled, position_of, Position};

/// An open alert as the user was told it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub kind: AlertKind,
    pub account: Option<AccountId>,
    pub key: Option<PositionKey>,
    pub at: DateTime<Utc>,
    pub units: Option<i64>,
}

impl From<&SavedAlert> for Seen {
    fn from(row: &SavedAlert) -> Seen {
        Seen {
            kind: row.alert.kind,
            account: row.alert.account.clone(),
            key: row.alert.key.clone(),
            at: row.at,
            units: row.alert.units,
        }
    }
}

impl Seen {
    /// The open alert about the same, whatever it says now.
    pub(super) fn find<'a>(&self, open: &'a [SavedAlert]) -> Option<&'a SavedAlert> {
        open.iter().find(|row| {
            let alert = &row.alert;
            (alert.kind, &alert.account, &alert.key) == (self.kind, &self.account, &self.key)
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Says {
    /// The units are gone. The account must not hold more than is left without them.
    #[default]
    Gone,
    /// The same after `DoesNotFit`, with its numbers: the user has seen them, and what
    /// the account holds in addition is their own. When they are others by now, nothing
    /// is done. Without any after `PositionUnknown`.
    GoneForSure(Vec<Unfit>),
    /// Only for `ExitedTooMuch`: no order has closed them, so nothing changes.
    StillThere,
}

impl Says {
    /// True when the user has seen this answer before, with these numbers.
    fn knows(&self, next: &Next) -> bool {
        match (self, next) {
            (Says::GoneForSure(seen), Next::Answer(Err(DoneError::DoesNotFit(places)))) => {
                seen == places
            }
            (Says::GoneForSure(seen), Next::Answer(Err(DoneError::PositionUnknown))) => {
                seen.is_empty()
            }
            _ => false,
        }
    }
}

/// The alert is closed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// Units of the same positions that still count as held, because nobody knows
    /// whether an exit has sold them. Each has an alert of its own.
    pub in_doubt: Vec<InDoubt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InDoubt {
    pub setup_id: String,
    /// The exit.
    pub copy_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    pub units: i64,
}

/// Nothing was changed.
#[derive(Clone, Debug, PartialEq)]
pub enum DoneError {
    NotReady(NotReady),
    /// The alert is not open any more.
    NotFound,
    /// It says something else by now. Show it to the user again.
    Changed,
    /// It closes by itself, once what it says is over.
    ClosesItself,
    /// "Done" is `Runner::take_lead_position` for this one.
    AsksForTheLead,
    /// The alert names units that are open, so they cannot stay as they are.
    StillOpen,
    DoesNotFit(Vec<Unfit>),
    PositionUnknown,
    NotYet(NotYet),
    /// It takes longer than a request may wait. The alert closes when it was done.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for DoneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            DoneError::NotReady(why) => return why.fmt(f),
            DoneError::NotYet(why) => return why.fmt(f),
            DoneError::Store(error) => return error.fmt(f),
            DoneError::DoesNotFit(places) => {
                let counted = |place: &Unfit| {
                    let units = in_words(place.would_count);
                    format!("without these units it should hold {units}")
                };
                list(f, places, counted)?;
                "Confirm it if the others are your own, or if you exit these yourself now."
            }
            DoneError::NotFound => IS_CLOSED,
            DoneError::Changed => "This alert has changed. Read it again.",
            DoneError::ClosesItself => "This alert closes by itself when it is over.",
            DoneError::AsksForTheLead => "This alert asks about the position of the lead.",
            DoneError::StillOpen => "This alert names units that are still open.",
            DoneError::PositionUnknown => {
                "The position could not be read, so it was not compared with this. Look at it in \
                 your broker's app, and confirm it if these units are gone or you exit them \
                 yourself now."
            }
            DoneError::GoesOn => "This takes longer. Look at the alerts in a minute.",
        };
        f.write_str(text)
    }
}

/// Units can move from one alert to another while the user reads.
pub(super) const IS_CLOSED: &str = "This alert is closed already. Look at the other alerts of \
                                    this position before you exit anything: they can name its \
                                    units now.";

impl std::error::Error for DoneError {}

impl From<StoreError> for DoneError {
    fn from(error: StoreError) -> DoneError {
        match error {
            StoreError::Unavailable | StoreError::Conflict => {
                DoneError::NotReady(NotReady::DatabaseAway)
            }
            error => DoneError::Store(error),
        }
    }
}

pub struct Finish {
    pub seen: Seen,
    pub says: Says,
    pub answer: oneshot::Sender<Result<Done, DoneError>>,
}

/// True for an alert that the user can end now. `PositionChanged` is one that
/// `Runner::take_lead_position` ends.
pub(crate) fn can_be_done(row: &SavedAlert) -> bool {
    match asks(row, &Says::Gone) {
        Err(DoneError::AsksForTheLead) => row.alert.lead_holds.is_some(),
        asked => asked.is_ok(),
    }
}

/// True when the user can also say that the units are still there after all.
pub(crate) fn can_be_there(row: &SavedAlert) -> bool {
    row.parts.iter().any(|part| part.uncounted > 0) && asks(row, &Says::StillThere).is_ok()
}

/// Those that wait for positions.
pub(super) enum Asked {
    Done(Finish),
    ExitNow(ExitNow),
    ExitAll(ExitAll),
}

pub(super) struct Reading {
    pub request: Asked,
    /// How often they were read.
    pub count: u32,
}

/// After so many reads with a fill in between, the user has to try again.
pub(super) const MOST_READS: u32 = 3;

enum Next {
    Answer(Result<Done, DoneError>),
    /// These positions must be read first.
    Read(Vec<(AccountId, PositionKey)>),
}

impl From<DoneError> for Next {
    fn from(why: DoneError) -> Next {
        Next::Answer(Err(why))
    }
}

/// What a request changes.
struct Change {
    /// Each as it was read and as it is without the units.
    books: Vec<(Book, Book)>,
    exits: Vec<(Copy, Copy)>,
    claims: Vec<Claim>,
}

impl UserLoop {
    pub(super) async fn on_done(&mut self, request: Finish) -> Result<(), StoreError> {
        self.go_on_with_done((request, 0), None).await
    }

    /// None when the work broke off.
    pub(super) async fn on_positions_read(
        &mut self,
        number: u64,
        read: Option<Vec<Position>>,
    ) -> Result<(), StoreError> {
        let Some(Reading { request, count }) = self.reading.remove(&number) else {
            return Ok(());
        };
        let read = Some(read.unwrap_or_default());
        match request {
            Asked::Done(request) => self.go_on_with_done((request, count), read).await,
            Asked::ExitNow(request) => self.go_on_with_exit((request, count), read).await,
            Asked::ExitAll(request) => self.go_on_with_all((request, count), read).await,
        }
    }

    async fn go_on_with_done(
        &mut self,
        (request, count): (Finish, u32),
        read: Option<Vec<Position>>,
    ) -> Result<(), StoreError> {
        let mut conflicts = Conflicts::default();
        let next = loop {
            match self.try_to_end(&request, read.as_deref()).await {
                Err(StoreError::Conflict) if conflicts.can_go_on() => conflicts.wait().await,
                Err(error @ StoreError::LeaseLost) => return Err(error),
                Err(error) => break Next::Answer(Err(error.into())),
                Ok(next) => break next,
            }
        };
        let answer = match next {
            Next::Answer(answer) => answer,
            Next::Read(_) if count >= MOST_READS => Err(DoneError::NotYet(NotYet::OnItsWay)),
            Next::Read(places) => {
                let (request, count) = (Asked::Done(request), count + 1);
                self.read_positions(Reading { request, count }, places);
                return Ok(());
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    pub(super) fn read_positions(
        &mut self,
        reading: Reading,
        places: Vec<(AccountId, PositionKey)>,
    ) {
        self.readings += 1;
        let (number, ctx) = (self.readings, self.ctx.clone());
        self.reading.insert(number, reading);
        self.aside(Report::PositionsRead(number, None), async move {
            let read = compare::read_all(&ctx, places).await;
            Report::PositionsRead(number, Some(read))
        });
    }

    async fn try_to_end(
        &self,
        request: &Finish,
        read: Option<&[Position]>,
    ) -> Result<Next, StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let seen = &request.seen;
        let open = store.open_alerts(user).await?;
        let Some(alert) = seen.find(&open) else {
            return Ok(DoneError::NotFound.into());
        };
        if Seen::from(alert) != *seen {
            return Ok(DoneError::Changed.into());
        }
        let claims = match asks(alert, &request.says) {
            Ok(Asks::Units(claims)) => claims,
            Ok(Asks::AllThatIsOff) => self.all_that_is_off().await?,
            Err(why) => return Ok(why.into()),
        };
        let change = match self.change_of(claims).await? {
            Ok(change) => change,
            Err(why) => return Ok(DoneError::NotYet(why).into()),
        };
        if change.has_units() {
            let next = self.compare(&change, &open, read).await?;
            if let Some(next) = next.filter(|next| !request.says.knows(next)) {
                return Ok(next);
            }
        }
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it was done.
            return Ok(DoneError::GoesOn.into());
        }
        self.save_done(alert, &change).await?;
        Ok(Next::Answer(Ok(change.done())))
    }

    /// What the setups that are off still count.
    async fn all_that_is_off(&self) -> Result<Vec<Claim>, StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let setups = store.found_setups(user).await?.rows;
        let mut claims = Vec::new();
        for setup in setups.iter().filter(|row| row.state == SetupState::Off) {
            let found = store.found_book(user, &setup.id).await?;
            claims.extend(found.rows.iter().flat_map(all_of));
        }
        Ok(claims)
    }

    async fn change_of(&self, claims: Vec<Claim>) -> Result<Result<Change, NotYet>, StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let orders = match claims.is_empty() {
            true => Vec::new(),
            false => store.open_copies(user).await?,
        };
        let is_on_its_way = |claim: &Claim| {
            let mut orders = orders.iter();
            orders.any(|copy| copy.follower == claim.account && copy.key == claim.key)
        };
        if claims.iter().any(is_on_its_way) {
            return Ok(Err(NotYet::OnItsWay));
        }
        let setups: BTreeSet<&String> = claims.iter().map(|claim| &claim.setup_id).collect();
        let (mut books, mut exits) = (Vec::new(), Vec::new());
        for setup_id in setups {
            // Without a book nothing counts them any more.
            let Some(before) = store.book(user, setup_id).await? else {
                continue;
            };
            let mut book = before.clone();
            for claim in claims.iter().filter(|claim| claim.setup_id == *setup_id) {
                exits.extend(self.exits_with(&book, claim).await?);
                book = match without(&book, claim) {
                    Ok(book) => book,
                    Err(why) => return Ok(Err(why)),
                };
            }
            books.push((before, book));
        }
        Ok(Ok(Change {
            books,
            exits,
            claims,
        }))
    }

    async fn exits_with(
        &self,
        book: &Book,
        claim: &Claim,
    ) -> Result<Vec<(Copy, Copy)>, StoreError> {
        let mut exits = Vec::new();
        for id in exits_of(book, claim) {
            let exit = self.ctx.store.copy(&self.ctx.user, &id).await?;
            exits.extend(exit.map(|exit| (exit.clone(), after(&exit, claim))));
        }
        Ok(exits)
    }

    async fn save_done(&self, seen: &SavedAlert, change: &Change) -> Result<(), StoreError> {
        let is_off = |book: &Book| self.ctx.removed.is_not_off(&book.setup_id);
        let books = change.books.iter();
        let books: Vec<_> = books.map(|(_, new)| (new.clone(), is_off(new))).collect();
        let change = DoneChange {
            seen,
            books: &books,
            exits: &change.exits,
        };
        self.ctx.save_done(&change).await
    }
}

impl Change {
    /// False when no unit leaves a book.
    fn has_units(&self) -> bool {
        self.books.iter().any(|(before, after)| before != after)
    }

    fn done(&self) -> Done {
        let mut in_doubt: Vec<InDoubt> = Vec::new();
        for claim in &self.claims {
            let own = self.books.iter().map(|(_, book)| book);
            let own = own.filter(|book| book.setup_id == claim.setup_id);
            let left =
                own.flat_map(|book| open_units(book, None, &claim.account, &claim.key).in_doubt);
            let left = left.map(|(copy_id, units)| InDoubt {
                setup_id: claim.setup_id.clone(),
                copy_id,
                account: claim.account.clone(),
                key: claim.key.clone(),
                units,
            });
            let new: Vec<_> = left.filter(|one| !in_doubt.contains(one)).collect();
            in_doubt.extend(new);
        }
        Done { in_doubt }
    }
}
