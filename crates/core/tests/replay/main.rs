//! Plays order histories of a lead account through the rules: made-up ones in
//! `made_up`, and recorded ones from a folder.
//!
//! `TRADINX_RECORDINGS` names a folder with files of JSON lines, see `recording`.
//! Without it the recorded histories are left out. Use `--release` for many:
//! each update reads through the whole book, which takes three times as long
//! without it.

mod chance;
mod checks;
#[path = "../common/mod.rs"]
mod common;
mod expected;
mod history;
mod lead;
mod made_up;
mod measures;
mod player;
mod positions;
mod recorded;
mod recording;
mod shrink;
mod ways;
