//! What asking a plan's own program again (`claude`, `gemini`) led to. The asking is in
//! [`claude_agent::refresh`](crate::claude_agent::refresh) and
//! [`gemini_agent::refresh`](crate::gemini_agent::refresh).
//!
//! # Limits
//!
//! - The file is read again right before it is written, and not locked in between: a plan that is
//!   disconnected in those microseconds is connected again.
//! - `gemini` names no models. Its list is the plan's rows of [`OFFERS`](crate::offers::OFFERS), so it
//!   is as new as this program.

/// The outcome of asking a plan's program again. A failed ask is an error and changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refreshed {
    /// The plan is not connected, or was disconnected while its program was asked. Nothing was written.
    NotConnected,
    /// The program said what was saved already.
    Unchanged,
    /// What the program said is saved.
    Changed,
}
