//! The TradinX service: settings, encryption, the database, the login and the
//! copying of orders.

pub mod alerts;
pub mod clock;
pub mod config;
pub mod crypto;
pub mod days;
mod india;
pub mod login;
mod open;
pub mod prices;
mod random;
pub mod run;
#[cfg(test)]
mod samples;
pub mod store;
pub mod tokens;
