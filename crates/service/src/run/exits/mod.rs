//! Exits: closing in each follower's account what its lead has closed.
//!
//! 1. `run_copies` takes the copies of a step. Per follower and position an
//!    exit waits for the exits before it, and an entry waits for them too.
//! 2. An exit first ends the entries before it, so that it is clear what is
//!    held. Then its units are worked out, once.
//! 3. It is sent, and sent again after a clear refusal, up to a limit. While it
//!    is not clear what became of a request, only the same request is repeated.
//! 4. When it ends, whatever is owed by then becomes the next exit. Units of an
//!    exit that nobody knows the end of are in doubt, and wait until it is known.
//!    One that the broker has rejected is followed by one more a little later.
//! 5. `follow_exits` picks up exits that nobody runs, and looks for the orders
//!    of those that nobody knows the end of, or that were taken for never placed.
//!    It cancels those that can still fill although their units are gone.
//!    Call it every second, for each account on its own.

mod after_all;
pub(super) mod again;
mod answer;
mod ask;
mod converted;
mod count;
mod elsewhere;
mod ending;
mod finish;
mod follow;
mod gone;
mod lanes;
pub(super) mod position;
mod prepare;
mod progress;
mod repeat;
mod resting;
mod run;
#[cfg(test)]
pub(super) mod samples;
mod save;
mod search;
mod send;
mod settle;
mod still_open;
mod texts;
mod told;
mod unseen;
mod watch;

pub(super) use answer::is_part_unknown;
pub(super) use count::count_order;
pub(super) use elsewhere::{behind, most_of};
pub use follow::follow_exits;
pub(super) use lanes::Lanes;
pub(super) use position::new_net;
pub use run::{run_copies, run_exit};
