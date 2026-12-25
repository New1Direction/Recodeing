//! `Agent`'s methods, one file for each job. The struct and its types are in the crate root.

mod compact;
mod finish;
mod guidance;
mod hooks;
pub(crate) use hooks::CallNotes;
mod refusal;
mod reply;
mod run_turn;
mod setup;
mod steering;
mod tool_call;
mod tool_finish;
mod turns;
mod withheld;

pub use refusal::OnRefusal;
