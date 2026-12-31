//! The Thread Debugger: what a conversation did, written down as it happens, and read back.
//!
//! The journal in `recode-store` is the record of a conversation: its messages, its model requests and its tool calls.
//! This crate adds what the journal has no place for and what it takes to look at all of it as one timeline:
//!
//! | Part | What it does |
//! | --- | --- |
//! | [`trace`] | The file an agent writes while it works, one line for each event |
//! | [`bodies`] | Texts that a recording needs and that are saved nowhere else |
//! | [`contents`] | What was in the project's files, version after version |
//! | [`checkout`] | What a Git checkout says about itself, without running Git |
//! | [`workspace`] | The project's files as a turn begins, and what each call changes |
//! | [`event`] | One event as the timeline has it |
//! | [`sort`] | What a message in a request is |
//! | [`index`] | All events of a conversation, from its recording and its journal, ready to be looked at |
//! | [`room`] | How much room all recordings take, and which go when it is too much |
//!
//! Nothing here runs a tool, sends a request or writes into a project.
//!
//! # Limits
//!
//! - A conversation that is not saved is not recorded.
//! - What another program does inside, such as a coding agent that Recodeing starts, is one event.

pub mod bodies;
pub mod checkout;
pub mod contents;
pub mod event;
pub mod index;
pub mod label;
pub mod room;
pub mod sort;
pub mod trace;
pub mod workspace;

use recode_core::TakeId;
use recode_store::Store;
use std::path::PathBuf;

/// Where the recording of `take` is and everything that belongs to it: beside the database that has the conversation.
/// `None` when that is only in memory.
pub fn folder(db: &Store, take: &TakeId) -> Option<PathBuf> {
    let beside = db.path()?.parent()?;
    Some(beside.join("takes").join(take.as_str()))
}
