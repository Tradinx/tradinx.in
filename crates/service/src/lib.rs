//! The TradinX service: settings, encryption, the database, the login and the
//! copying of orders.

pub mod alerts;
pub mod clock;
pub mod config;
pub mod control;
pub mod crypto;
pub mod days;
mod india;
pub mod login;
pub mod logs;
pub mod names;
mod open;
mod per_minute;
pub mod prices;
mod random;
pub mod record;
pub mod run;
#[cfg(test)]
mod samples;
pub mod serve;
mod site;
pub mod store;
pub mod tokens;
pub mod web;
