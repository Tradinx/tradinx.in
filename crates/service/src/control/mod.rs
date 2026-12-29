//! The commands and how they reach the running service: over a Unix socket, so
//! nothing of it is in the network. A command never opens the database. Only the
//! service changes something, in the task of the user, so that it never runs
//! beside an event.

pub mod client;
mod desk;
pub mod print;
mod refusals;
pub(crate) mod rows;
mod server;
pub mod setup_file;
mod socket;
pub mod wire;

pub use desk::{Desk, Reply};
pub use server::{serve, Limits};
pub use socket::{open, Socket, SocketError};
