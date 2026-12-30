use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, serialize_to_bson, Bson, DateTime as BsonDateTime, Document};
use mongodb::ClientSession;
use serde::Serialize;
use tradinx_core::{AccountId, Book, Copy, CopyKind, CopyState, Halt, PositionKey, Setup};

use crate::alerts::{Alert, AlertChanges, AlertKind, Cause, Solved};
use crate::india;
use crate::open::{closed_after_stop, closed_late, is_explained_now, News, Sale};

use super::books::next;
use super::open::{Bookless, Units, Writer};
use super::rows::{bson_date, by_id, check_size, CopyRow};
use super::transaction::{Failure, Work};
use super::{all, limited, names, Found, Lease, Store, StoreError};

impl Store {
    /// Puts `after` in place of the copy `before`, which is what the caller
    /// read, and with it saves the book, if one is given. The version of `book`
    /// is the one that was read. It is saved one higher.
    ///
    /// It is also Ok when `after` was saved before. The book can be further by
    /// then, so read it again after an `Unavailable`.
    ///
    /// Gives the alerts about open units that began or changed with it.
    pub async fn save_copy(
        &self,
        lease: &Lease,
        user: &str,
        before: &Copy,
        after: &Copy,
        book: Option<&Book>,
    ) -> Result<Vec<Alert>, StoreError> {
        let change = CopyChange {
            book,
            ..CopyChange::new(before, after)
        };
        self.save_change(lease, user, &change).await
    }

    /// The same with everything else that belongs to it, all or nothing.
    pub async fn save_change(
        &self,
        lease: &Lease,
        user: &str,
        change: &CopyChange<'_>,
    ) -> Result<Vec<Alert>, StoreError> {
        let work = SaveCopy::new(user, *change)?;
        self.transact(Some(lease), &work).await
    }

    pub async fn copy(&self, user: &str, id: &str) -> Result<Option<Copy>, StoreError> {
        self.one_copy(by_id(user, id)).await
    }

    /// True when the book that the setup has now still knows the copy: it was given
    /// since the setup was last turned on, and the user has not said that its units are
    /// done. Ask after the book was read.
    pub async fn is_of_current_book(&self, user: &str, copy: &Copy) -> Result<bool, StoreError> {
        let (copies, books) = (self.copies(), self.books());
        let rows = limited(async {
            let row = copies.find_one(by_id(user, &copy.id)).await?;
            let book = books.find_one(by_id(user, &copy.setup_id)).await?;
            Ok(row.zip(book))
        });
        let (row, book) = rows.await?.ok_or(StoreError::NotFound)?;
        Ok(row.version > book.began_at && !row.copy.is_left_behind)
    }

    /// The copy whose orders carry this tag, in whatever state it is.
    pub async fn copy_by_tag(&self, user: &str, tag: &str) -> Result<Option<Copy>, StoreError> {
        self.one_copy(doc! { "user": user, "copy.client_tag": tag })
            .await
    }

    /// The exits in this account with an order that has one of these tags or
    /// broker IDs. A broker uses its IDs again on another day, so there can be
    /// several, and the caller must look which one it is.
    pub async fn copies_by_order(
        &self,
        user: &str,
        follower: &AccountId,
        names: &[&str],
    ) -> Result<Vec<Copy>, StoreError> {
        let is_one = doc! { "$in": names };
        let any = [
            doc! { "copy.tries.order_tags": is_one.clone() },
            doc! { "copy.tries.order_ids": is_one },
        ];
        let filter = doc! { "user": user, "copy.follower": &follower.0, "$or": any.to_vec() };
        self.sorted_copies(filter).await
    }

    async fn one_copy(&self, filter: Document) -> Result<Option<Copy>, StoreError> {
        let copies = self.copies();
        let row = limited(async { copies.find_one(filter).await }).await?;
        Ok(row.map(|row| row.copy))
    }

    /// The copies of a user that are not finished: pending and sent, the oldest
    /// first, and those of one step in their own order. Without those that cannot
    /// be read: see `found_copies`.
    pub async fn open_copies(&self, user: &str) -> Result<Vec<Copy>, StoreError> {
        let filter = doc! { "user": user, "state": is_open()? };
        Ok(self.found_sorted(filter).await?.rows)
    }

    /// With them all that have an order that can still fill or show up, and what is
    /// known of those that cannot be read.
    pub async fn found_copies(
        &self,
        user: &str,
        now: DateTime<Utc>,
    ) -> Result<Found<Copy>, StoreError> {
        let today = doc! { "$gte": bson_date(india::midnight(now)) };
        let unknown = doc! { "state": to_bson(&CopyState::Unknown)?, "created_at": today };
        let any = [
            &[doc! { "state": is_open()? }, unknown][..],
            &with_old_orders(now),
        ];
        let filter = doc! { "user": user, "$or": any.concat() };
        self.found_sorted(filter).await
    }

    pub(super) async fn users_with_copies(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let any = [&[doc! { "state": is_open()? }][..], &with_old_orders(now)];
        let (copies, filter) = (self.copies(), doc! { "$or": any.concat() });
        names(limited(async { copies.distinct("user", filter).await }).await?)
    }

    /// The open copies of one follower, and with them those of today that are
    /// `Unknown`: their orders can still show up. Without those that cannot be
    /// read, which is only right for who looks at each on its own.
    pub async fn watched_copies(
        &self,
        user: &str,
        follower: &AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let filter = watched(user, follower, now)?;
        Ok(self.found_sorted(filter).await?.rows)
    }

    /// The same, and an error when one of them cannot be read.
    pub async fn all_watched_copies(
        &self,
        user: &str,
        follower: &AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        self.sorted_copies(watched(user, follower, now)?).await
    }

    /// The exits of one follower of today of which units were taken for never
    /// placed.
    pub async fn exits_never_placed(
        &self,
        user: &str,
        follower: &AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let ended = [CopyState::Rejected, CopyState::PartlyCopied];
        let filter = doc! {
            "user": user,
            "copy.follower": &follower.0,
            "state": { "$in": to_bson(&ended)? },
            "created_at": { "$gte": bson_date(india::midnight(now)) },
            "copy.never_placed": { "$gt": 0 },
        };
        Ok(self.found_sorted(filter).await?.rows)
    }

    /// The exits of one follower with an order that can still fill or show up,
    /// although nobody waits for it any more.
    pub async fn exits_with_old_orders(
        &self,
        user: &str,
        follower: &AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let any = with_old_orders(now).to_vec();
        let filter = doc! { "user": user, "copy.follower": &follower.0, "$or": any };
        Ok(self.found_sorted(filter).await?.rows)
    }

    /// All exits of today for one position of a follower, in every setup.
    pub async fn exits_of_today(
        &self,
        user: &str,
        (follower, key): (&AccountId, &PositionKey),
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let filter = doc! {
            "user": user,
            "copy.follower": &follower.0,
            "copy.key": to_bson(key)?,
            "copy.kind.Exit": { "$exists": true },
            "created_at": { "$gte": bson_date(india::midnight(now)) },
        };
        Ok(self.found_sorted(filter).await?.rows)
    }

    /// True when orders of ours may have changed the position of this exit since then: a
    /// fill was counted, or another order is on its way, has no known end or can still
    /// show up.
    pub async fn may_have_filled(
        &self,
        user: &str,
        exit: &Copy,
        since: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let on_its_way = [CopyState::Sent, CopyState::Unknown];
        let is_other = doc! { "$ne": &exit.id };
        let any = [
            doc! { "filled_at": { "$gte": bson_date(since) } },
            doc! { "copy.id": is_other, "state": { "$in": to_bson(&on_its_way)? } },
        ];
        let any = [&any[..], &with_old_orders(since)].concat();
        // No order is open for longer than a day.
        let of_today = bson_date(since - TimeDelta::days(1));
        let filter = doc! {
            "user": user,
            "copy.follower": &exit.follower.0,
            "copy.key": to_bson(&exit.key)?,
            "created_at": { "$gte": of_today },
            "$or": any,
        };
        let copies = self.copies();
        let found = limited(async { copies.count_documents(filter).limit(1).await });
        Ok(found.await? > 0)
    }

    /// The other exits of today for the position of this one whose units are in
    /// no book: those that found units gone, those of an earlier book, and those that
    /// the user has said are done.
    pub async fn exits_without_book(
        &self,
        user: &str,
        exit: &Copy,
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let books = self.books();
        let book = limited(async { books.find_one(by_id(user, &exit.setup_id)).await });
        let is_earlier = match book.await? {
            Some(book) => doc! { "version": { "$lte": to_bson(&book.began_at)? } },
            None => doc! {},
        };
        let any = [
            doc! { "copy.found_gone": { "$gt": 0 } },
            doc! { "copy.is_left_behind": true },
            is_earlier,
        ];
        let filter = doc! {
            "user": user,
            "setup_id": &exit.setup_id,
            "copy.id": { "$ne": &exit.id },
            "copy.follower": &exit.follower.0,
            "copy.key": to_bson(&exit.key)?,
            "copy.kind.Exit": { "$exists": true },
            "created_at": { "$gte": bson_date(india::midnight(now)) },
            "$or": any.to_vec(),
        };
        self.sorted_copies(filter).await
    }

    /// The entries that were given for a fill of the lead, in a fixed order: a
    /// later one never comes before those that were there.
    pub async fn entries_of(&self, user: &str, fill_id: &str) -> Result<Vec<Copy>, StoreError> {
        let filter = doc! { "user": user, "copy.fill_id": fill_id };
        let copies = self.sorted_copies(filter).await?;
        let is_entry = |copy: &Copy| matches!(copy.kind, CopyKind::Entry { .. });
        Ok(copies.into_iter().filter(is_entry).collect())
    }

    async fn sorted_copies(&self, filter: Document) -> Result<Vec<Copy>, StoreError> {
        let copies = self.copies();
        let rows = limited(async { all(copies.find(filter).sort(in_order()).await?).await });
        Ok(rows.await?.into_iter().map(|row| row.copy).collect())
    }

    async fn found_sorted(&self, filter: Document) -> Result<Found<Copy>, StoreError> {
        let copies = self.copies();
        let what = ("copies", ["copy", "follower"]);
        let found = limited(async {
            let cursor = copies.find(filter).sort(in_order()).await?;
            self.found((what.0, &what.1), cursor).await
        });
        let found = found.await?;
        Ok(Found {
            rows: found.rows.into_iter().map(|row| row.copy).collect(),
            unreadable: found.unreadable,
        })
    }

    /// Puts each second copy in place of the first one, which is what was read. Gives
    /// the version of each.
    pub(super) async fn replace_copies(
        &self,
        user: &str,
        changes: &[(Copy, Copy)],
        (write, now): (ObjectId, DateTime<Utc>),
        session: &mut ClientSession,
    ) -> Result<Vec<u64>, Failure> {
        let mut versions = Vec::new();
        for (before, after) in changes {
            let row = self.copy_row(user, &before.id, session).await?;
            let row = row.filter(|row| row.copy == *before);
            let row = row.ok_or(StoreError::Conflict)?;
            versions.push(row.version);
            let change = doc! { "$set": {
                "state": to_bson(&after.state)?,
                "copy": to_bson(after)?,
                "write": write,
                "filled_at": filled_at(&row, after, now),
            } };
            let copies = self.copies();
            let update = copies.update_one(by_id(user, &after.id), change);
            update.session(&mut *session).await?;
        }
        Ok(versions)
    }

    async fn copy_row(
        &self,
        user: &str,
        id: &str,
        session: &mut ClientSession,
    ) -> Result<Option<CopyRow>, Failure> {
        let copies = self.copies();
        let find = copies.find_one(by_id(user, id));
        Ok(find.session(session).await?)
    }
}

/// A copy that changes, with all that is saved in the same step.
#[derive(Clone, Copy)]
pub struct CopyChange<'a> {
    /// As the caller read it.
    pub before: &'a Copy,
    pub after: &'a Copy,
    /// With the version that was read.
    pub book: Option<&'a Book>,
    /// What `exit` and `book` were worked out from. When it has changed since,
    /// it is a `Conflict`: the follower may be stopped by now.
    pub setup: Option<&'a Setup>,
    /// The setup counts as off, although it is saved in another state.
    pub is_off: bool,
    /// A new copy.
    pub exit: Option<&'a Copy>,
    /// Those about open units are not among them: they are worked out here.
    pub alerts: Option<&'a AlertChanges>,
    /// Why units of this position are open now that nothing closes.
    pub cause: Option<&'a Cause>,
    /// The account was seen without the units of this position, so they leave the
    /// book with this. No exit of the position that has ended, or that nobody
    /// knows the end of, changes the book any more.
    pub is_write_off: bool,
    /// Other exits that change with this one, each as it was read and as it is
    /// now.
    pub others: &'a [(Copy, Copy)],
    /// Units that `after` has closed and that no exit had.
    pub beyond: i64,
    /// Units that `after` has closed before they were found gone, or only now.
    pub unclear: i64,
}

impl<'a> CopyChange<'a> {
    /// Only the copy.
    pub fn new(before: &'a Copy, after: &'a Copy) -> Self {
        CopyChange {
            before,
            after,
            book: None,
            setup: None,
            is_off: false,
            exit: None,
            alerts: None,
            cause: None,
            is_write_off: false,
            others: &[],
            beyond: 0,
            unclear: 0,
        }
    }
}

struct SaveCopy<'a> {
    user: &'a str,
    change: CopyChange<'a>,
    new_state: Bson,
    new_copy: Bson,
    /// The new book, with its new version.
    book: Option<Book>,
    write: ObjectId,
}

impl<'a> SaveCopy<'a> {
    fn new(user: &'a str, change: CopyChange<'a>) -> Result<Self, StoreError> {
        check_size(change.after)?;
        change.book.map_or(Ok(()), check_size)?;
        change.exit.map_or(Ok(()), check_size)?;
        Ok(SaveCopy {
            user,
            change,
            new_state: to_bson(&change.after.state)?,
            new_copy: to_bson(change.after)?,
            book: change.book.map(|book| Book {
                version: next(book.version),
                ..book.clone()
            }),
            write: ObjectId::new(),
        })
    }
}

impl Work for SaveCopy<'_> {
    type Done = Vec<Alert>;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Vec<Alert>>, Failure> {
        let row = store
            .copy_row(self.user, &self.change.after.id, session)
            .await?;
        // Without a change in the copy only the own mark tells.
        let is_change = self.change.before != self.change.after;
        let is_saved =
            |row: &CopyRow| row.write == self.write || is_change && row.copy == *self.change.after;
        let Some(row) = row.filter(is_saved) else {
            return Ok(None);
        };
        if row.write != self.write {
            return Ok(Some(Vec::new()));
        }
        let raised = store.raised_by(self.user, self.write, session).await?;
        // The caller knows its own.
        let own = self.change.alerts.map_or(&[][..], |alerts| &alerts.raised);
        let raised = raised.into_iter().filter(|alert| !own.contains(alert));
        Ok(Some(raised.collect()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Vec<Alert>, Failure> {
        let row = store
            .copy_row(self.user, &self.change.after.id, session)
            .await?;
        let row = row.ok_or(StoreError::NotFound)?;
        if row.copy != *self.change.before {
            return Err(StoreError::Conflict.into());
        }
        if let Some(setup) = self.change.setup {
            let hold = store.hold_setup(self.user, setup, self.write, session);
            hold.await?;
        }
        // Its date and its place among the others stay as they are.
        let change = doc! { "$set": {
            "state": &self.new_state,
            "copy": &self.new_copy,
            "write": self.write,
            "filled_at": filled_at(&row, self.change.after, now),
        } };
        let copies = store.copies();
        let update = copies.update_one(by_id(self.user, &self.change.after.id), change);
        update.session(&mut *session).await?;
        if let Some(book) = &self.book {
            store
                .replace_book(self.user, book, (self.write, now), &mut *session)
                .await?;
        }
        // They are compared with what was read, so nothing is marked before.
        let others = store
            .replace_copies(self.user, self.change.others, (self.write, now), session)
            .await?;
        self.write_off(store, session).await?;
        if let Some(exit) = self.change.exit {
            let version = self.book.as_ref().map_or(0, |book| book.version);
            let row = CopyRow::new(self.user, exit, (version, 0), self.write);
            copies.insert_one(row).session(&mut *session).await?;
        }
        if let Some(alerts) = self.change.alerts {
            let write = store.write_alerts(self.user, alerts, self.write, now, session);
            write.await?;
        }
        self.end_gone(store, session, now).await?;
        let versions = (row.version, &others[..]);
        self.tell_open_units(store, versions, session, now).await
    }
}

impl SaveCopy<'_> {
    /// The user need not ask any more who has closed units that were gone, once our own
    /// orders have closed them all.
    async fn end_gone(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let own = (self.change.before, self.change.after);
        let others = self
            .change
            .others
            .iter()
            .map(|(before, after)| (before, after));
        let explained = others.chain([own]);
        let explained = explained.filter(|(before, after)| is_explained_now(before, after));
        let solved = explained.map(|(_, exit)| Solved {
            kinds: vec![AlertKind::HeldFewer, AlertKind::ClosedElsewhere],
            account: Some(exit.follower.clone()),
            key: Some(exit.key.clone()),
            setup_id: Some(exit.setup_id.clone()),
            copy_id: Some(exit.id.clone()),
        });
        let changes = AlertChanges {
            solved: solved.collect(),
            raised: Vec::new(),
        };
        let write = store.write_alerts(self.user, &changes, self.write, now, session);
        write.await
    }

    /// Whoever finds more of these later must know that no book has their units
    /// any more. Those of an earlier book know it, and one that is not worked out
    /// yet can be for units that are copied later.
    async fn write_off(&self, store: &Store, session: &mut ClientSession) -> Result<(), Failure> {
        let (copy, setup_id) = (self.change.after, &self.change.after.setup_id);
        let book = store.book_row(self.user, setup_id, session).await?;
        let Some(book) = book.filter(|_| self.change.is_write_off) else {
            return Ok(());
        };
        let exits = doc! {
            "user": self.user,
            "setup_id": setup_id,
            "copy.follower": &copy.follower.0,
            "copy.key": to_bson(&copy.key)?,
            "copy.kind.Exit": { "$exists": true },
            "copy.is_written_off": false,
            "copy.is_left_behind": { "$ne": true },
            "state": { "$not": is_open()? },
            "version": { "$gt": to_bson(&book.began_at)? },
        };
        let mark = doc! { "$set": { "copy.is_written_off": true } };
        let copies = store.copies();
        let update = copies.update_many(exits, mark);
        update.session(&mut *session).await?;
        Ok(())
    }

    /// The setup is asked for only when something was closed.
    async fn sold_after_stop(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<i64, Failure> {
        let (before, copy) = (self.change.before, self.change.after);
        let most = closed_after_stop(before, copy, None);
        if most == 0 {
            return Ok(0);
        }
        if self.change.is_off {
            return Ok(closed_after_stop(before, copy, Some(Halt::Off)));
        }
        let setup = store
            .setup_row(self.user, &copy.setup_id, session)
            .await?
            .map(|row| row.setup.halt_of(&copy.follower));
        Ok(closed_after_stop(before, copy, setup))
    }

    /// The versions are those of the copy and of the others.
    async fn tell_open_units(
        &self,
        store: &Store,
        (version, others): (u64, &[u64]),
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Vec<Alert>, Failure> {
        let (before, copy) = (self.change.before, self.change.after);
        let by = Writer {
            user: self.user,
            write: self.write,
            now,
        };
        let Some(book) = &self.book else {
            let bookless = |(before, after), version| Bookless {
                before,
                after,
                version,
            };
            let pairs = self.change.others.iter().zip(others);
            let others: Vec<Bookless<'_>> = pairs
                .map(|((before, after), version)| bookless((before, after), *version))
                .collect();
            let rest = (self.change.beyond, self.change.unclear);
            let exit = bookless((before, copy), version);
            let tell = store.tell_without_book(by, exit, (&others, rest), session);
            return tell.await;
        };
        // Asked before the alerts of now change.
        let sold = match closed_late(before, copy) {
            0 => (self.sold_after_stop(store, session).await?, Sale::Stopped),
            units => {
                let asked = store.asked_to_exit(self.user, copy, session).await?;
                (units.min(asked), Sale::Lost)
            }
        };
        let news = self.change.cause.map(|cause| News { copy, cause });
        let is_off = self.change.is_off;
        let units = Units::Book { book, news, is_off };
        let told = store.tell_open_units(by, units, session).await?;
        let late = store.tell_named_units(by, (copy, sold), session).await?;
        Ok(told.into_iter().chain(late).collect())
    }
}

fn in_order() -> Document {
    doc! { "created_at": 1, "version": 1, "position": 1 }
}

fn watched(user: &str, follower: &AccountId, now: DateTime<Utc>) -> Result<Document, StoreError> {
    let today = doc! { "$gte": bson_date(india::midnight(now)) };
    let unknown = doc! { "state": to_bson(&CopyState::Unknown)?, "created_at": today };
    let any = [doc! { "state": is_open()? }, unknown];
    Ok(doc! { "user": user, "copy.follower": &follower.0, "$or": any.to_vec() })
}

/// True for the exits of today whose units left the book without them or were
/// taken for never placed, and for those with an order that counts as open.
fn with_old_orders(now: DateTime<Utc>) -> [Document; 3] {
    let today = doc! { "$gte": bson_date(india::midnight(now)) };
    [
        doc! { "created_at": today.clone(), "copy.is_written_off": true },
        doc! { "created_at": today, "copy.never_placed": { "$gt": 0 } },
        doc! { "copy.still_open.open_units": { "$gt": 0 } },
    ]
}

fn filled_at(row: &CopyRow, after: &Copy, now: DateTime<Utc>) -> Option<BsonDateTime> {
    match after.filled_units > row.copy.filled_units {
        true => Some(bson_date(now)),
        false => row.filled_at,
    }
}

fn is_open() -> Result<Document, StoreError> {
    let states = [to_bson(&CopyState::Pending)?, to_bson(&CopyState::Sent)?];
    Ok(doc! { "$in": states.to_vec() })
}

fn to_bson(value: &impl Serialize) -> Result<Bson, StoreError> {
    let bson = serialize_to_bson(value);
    bson.map_err(|_| StoreError::Database("a document cannot be written".to_string()))
}
