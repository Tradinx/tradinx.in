//! Copying: what is done with the live feed.

mod again;
mod calendar;
mod ctx;
pub mod entries;
pub mod exits;
mod failures;
mod gate;
pub mod hours;
pub mod ids;
mod known;
mod login;
mod market;
pub mod orders;
mod quotes;
mod removed;
mod runner;
mod special;
mod term;
mod texts;
mod unclear;
mod user;

pub use ctx::{Ctx, Notice, Parts, Timings};
pub use gate::{Gate, Permit};
pub use login::UserTokens;
pub use runner::{Health, Runner, RunnerParts};
pub use special::{DayKind, MarketCalendar, MarketDay};
pub use user::{
    DeleteError, Deleted, Done, DoneError, ExitAsked, ExitNowError, InDoubt, NotReady, Says, Seen,
    TakeLeadError, TakenOver, TurnOnError, TurnedOn, Unfit,
};
