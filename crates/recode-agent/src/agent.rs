//! `Agent`'s methods, one file for each job. The struct and its types are in the crate root.

mod admit;
mod ask_first;
mod calls;
mod compact;
mod finish;
mod guidance;
mod hooks;
mod limits;
mod loop_breaker;
pub(crate) use admit::Channels;
pub(crate) use ask_first::AskFirst;
pub(crate) use hooks::CallNotes;
pub(crate) use limits::{NO_HELPERS, TurnLimits};
pub(crate) use loop_breaker::LoopBreaker;
mod refusal;
pub(crate) use refusal::DIFFERENT_MODEL;
mod reply;
mod request;
pub(crate) use request::parts_of;
mod results;
mod run_turn;
mod search_room;
mod setup;
mod steering;
mod stopped;
pub(crate) use stopped::NOT_RUN;
mod tool_call;
mod tool_choice;
mod tool_finish;
mod turns;
mod withheld;
pub(crate) use tool_choice::ToolChoice;
pub use tool_choice::{unknown_tool_names, unknown_tools};

pub use refusal::OnRefusal;
pub use reply::STARTS_OVER;
