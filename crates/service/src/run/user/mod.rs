//! One user: what the feed brings, one event after the other.
//!
//! 1. Nothing is done before the whole first set of snapshots has arrived
//!    (`feed`). Then what a stop has left open is taken up again, and after it
//!    what the lead has filled meanwhile (`lead`, `sweep`).
//! 2. Each update of a lead is saved with its copies before anything is sent.
//!    Sending happens in other tasks, which report when they are over.
//! 3. Once a second everything that is open is looked at, so nothing depends on
//!    one event (`tick`). Each account has its own loops for its orders
//!    (`follow`).
//! 4. Accounts that Cirrus cannot trade in now are `away` (`accounts`). What
//!    they owe is asked for when they are back (`owed`).
//! 5. What cannot be saved for one setup holds up no other (`failing`), and
//!    neither does what cannot be read (`unreadable`).
//! 6. A new day, the daily loss and the position of the lead do not need an
//!    event either (`daily`, `lead_position`).
//! 7. What the user asks for comes as a `Request`: `turning` turns a setup on,
//!    `changing` turns one off, creates or changes one, `taking_over` takes over the
//!    position of a lead, and `deleting` deletes a setup. Turning on and taking over
//!    need the lead of one moment (`moment`). `pausing` pauses, resumes and stops, and
//!    `leaving` exits everything of a follower first. `exit_now` exits what the lead
//!    does not hold any more, and `done` ends an alert when the user has taken care of
//!    what it names.
//! 8. `access` ends copying when the user has taken the access back, and
//!    `access_back` tells what is open after the next login.

mod access;
mod access_back;
mod accounts;
mod begin;
mod calendar;
mod changing;
mod combining;
mod conflicts;
mod cover;
mod daily;
mod deleting;
mod differing;
mod done;
mod exit_fits;
mod exit_now;
mod failing;
mod feed;
mod follow;
mod kept_prices;
mod lead;
mod lead_position;
mod leaving;
mod leaving_again;
mod moment;
mod numbers;
pub(super) mod owed;
mod pausing;
mod rows;
mod state;
mod sweep;
mod taking_over;
mod texts;
mod tick;
mod today;
mod turning;
mod unreadable;
mod unreadable_days;
mod unsaved;
mod works;

/// Goes to the task of the user, which is the only one that does these.
pub(super) enum Request {
    TurnOn(TurnOn),
    TakeLead(TakeLead),
    Delete(Deletion),
    ExitNow(ExitNow),
    Done(Finish),
    ChangeState(ChangeState),
    ExitAll(ExitAll),
    TurnOff(TurnOff),
    Apply(Apply),
}

pub(crate) use access_back::Place;
pub(super) use access_back::{held_places, lot_size, waiting_places};
pub use begin::NotReady;
pub use changing::{Applied, ChangeError, TurnedOff};
pub(super) use changing::{Apply, How, TurnOff};
pub(super) use deleting::Deletion;
pub use deleting::{DeleteError, Deleted};
pub(super) use done::Finish;
pub(crate) use done::{can_be_done, can_be_there};
pub use done::{Done, DoneError, InDoubt, Says, Seen};
pub(crate) use exit_now::offers_exit;
pub(super) use exit_now::ExitNow;
pub use exit_now::{ExitAsked, ExitNowError};
pub use leaving::AllAsked;
pub(super) use leaving::ExitAll;
pub use numbers::Unfit;
pub(super) use pausing::{Action, ChangeState};
pub use pausing::{Resumed, StateError};
pub(super) use state::{Source, UserLoop};
pub(super) use taking_over::TakeLead;
pub use taking_over::{TakeLeadError, TakenOver};
pub(super) use texts::copying_stopped;
pub(super) use turning::TurnOn;
pub use turning::{TurnOnError, TurnedOn};
