//! The gate: one pipeline every tool call crosses before it runs.
//!
//! The model proposes a tool call. Before anything happens, the agent hands the call, the tool's
//! spec and the facts the tool reported about the call to [`Gate::check`]. The answer is one of
//! four things: run it, run it with changed input, ask the person first (a ready-made
//! [`recode_core::Question`] comes with it), or do not run it (with a stable code and a message
//! written for the model). Alongside the answer come records of which stage decided, for the
//! tape.
//!
//! ```text
//! call -> 1 workspace guard -> 2 guarded files -> 3 command guard -> 4 mode -> 5 rules -> 6 hooks
//!                                  block               block                    reject     block
//!         then: remembered approvals -> ask the person, or block when nobody can be asked
//! ```
//!
//! | Module | What it holds |
//! | --- | --- |
//! | [`gate`] | The pipeline, its inputs and outputs, the posture report |
//! | [`paths`] | Path normalization and containment |
//! | [`guarded`] | The guarded-file list |
//! | [`home_folder`] | What stays as it is when the project is the home folder |
//! | [`shell`] | A reader for shell command lines |
//! | [`command`] | The command guard: classes and findings |
//! | [`rules`] | Rules from settings |
//! | [`hooks`] | The hook protocol |
//! | [`runner`] | How hooks and delegates are started, behind a trait |
//! | [`programs`] | Starting any other program so that all of it can be stopped |
//! | [`work_folder()`] | A folder for what such a program runs or reads, which no command can change |
//! | [`end_signals`] | Hearing that this program is asked to end |
//! | [`approvals`] | Approvals remembered for the rest of a take |
//! | [`outside_sandbox`] | Commands that ask to leave the sandbox, and what "always" covers |
//! | [`record`] | Records for the tape |
//! | [`error`] | Library errors and block codes |
//!
//! The gate is decision logic. It reads settings and a few file names, and the only programs it
//! starts are the hooks and delegates the person configured, through [`ProgramRunner`]. It does
//! not run tools, write the tape, or talk to the person: the caller does those with what the
//! gate returns.
//!
//! # Limits
//!
//! - The gate is a floor against accidents, not a sandbox. It rules on what a call says it will
//!   do. A program can do anything once it runs; confinement is the booth's job.
//! - It trusts [`recode_core::CallFacts`]. A tool that under-reports what it writes is not
//!   caught here. Tools from outside (MCP, rack, pedals) report nothing, so only the mode and
//!   the rules apply to them.
//! - Only writes are guarded. Reading a secret file is not stopped by the gate.
//! - The command guard reads command lines; see [`command`] for what it cannot see.
//! - Rules match tool input as text; see [`rules`].
//! - Remembered approvals live in memory and end with the take.
//! - Settings decide everything here, including what is unguarded. Whether a project's own
//!   settings file should be trusted is decided where settings are loaded, not in this crate.

#![warn(missing_docs)]

pub mod approvals;
pub mod command;
pub mod dump_guard;
pub mod end_signals;
pub mod error;
pub mod gate;
pub mod guarded;
pub mod home_folder;
pub mod hooks;
pub mod outside_sandbox;
pub mod paths;
pub mod programs;
mod question;
pub mod record;
pub mod rules;
pub mod runner;
pub mod shell;
#[cfg(feature = "labs")]
pub mod telemetry;
mod work_folder;

pub use approvals::{Approvals, CommandKey};
pub use command::{
    CommandClass, CommandContext, CommandReport, Finding, contains_git_push, is_safe_dev_command,
};
pub use error::{BlockCode, GateError, RunError};
pub use gate::{
    AskReason, AskTicket, DELEGATE_TIMEOUT, Decision, Gate, GateBuilder, GateEnv, GateOutcome,
    GateRequest, OPTION_ALLOW_COMMAND, OPTION_ALLOW_ONCE, OPTION_DENY, Posture, Resolution,
    RuleVerdict, mode_name, option_allow_tool,
};
pub use guarded::{GuardDirs, GuardHit, GuardedSet};
pub use hooks::{HookBlock, HookEvent, HookOutcome, HookReply, HookRun, HookScene, HookSet};
pub use outside_sandbox::{
    OPTION_ALLOW_NETWORK, option_allow_outside_sandbox, outside_sandbox_option_program,
};
pub use paths::NormalPath;
pub use question::AskKind;
pub use record::{GateRecord, RecordOutcome};
pub use rules::{Caller, RuleMatch, RuleSet};
pub use runner::{Invocation, ProgramRunner, RunOutput, RunRequest, TokioRunner};
pub use work_folder::work_folder;
