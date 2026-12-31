//! Everything Recodeing reads from disk to make itself yours.
//!
//! | Module | What it does |
//! | --- | --- |
//! | [`jsonc`] | JSON with comments: parse it, report mistakes by line and column, change one value in place. |
//! | [`settings`] | Load the user file, the project file and flag overrides into [`recode_core::config::Settings`]; expand `${NAME}` references; write one setting back. |
//! | [`charts`] | Guidance files (`AGENTS.md`): find them, follow their `@` mentions, and say which become active as files are read. |
//! | [`riffs`] | Skills (`SKILL.md` directories): find them, list them, load one. |
//! | [`riff_book`] | The riffs on disk and the built-in ones together: sections, composition, and which riffs fit a request. |
//! | [`presets`] | Saved prompts: find them and fill in their arguments. |
//! | [`corrections`] | Mistakes the person reported about an agent's replies. |
//! | [`lessons`] | What was learned about a project and checked, recorded by the agent and in the dashboard. |
//! | [`sandboxes`] | Sandbox presets: built-in, yours and the project's, with what a project may not decide held back. |
//! | [`replace`] | Giving a place another file without losing what somebody saves meanwhile. |
//! | [`state_file`] | Recodeing's own JSON state files: a missing one is empty, a damaged one is an error and is never written over, and changes at once are all kept. |
//! | [`folder_files`] | The files of a folder without a repository, for a copy of it. |
//! | [`home_folder`] | Whether a project folder is the person's home folder, or holds it. |
//! | [`toolbox`] | A project's toolbox scripts: find them and read their bytes, for a trust check before a run. |
//!
//! Rack tools and pedals belong to this crate too and live in their own modules.
//!
//! # How this crate behaves
//!
//! - **Files only.** Every function takes its directories as arguments
//!   ([`recode_core::paths::Dirs`], a project root, a working directory) and reads files. Nothing
//!   here opens a socket, starts a process or reads the process environment.
//! - **Blocking.** There is no async code. File reads and directory walks block the calling
//!   thread, so an async caller runs these functions inside `tokio::task::spawn_blocking`.
//! - **Problems are reported, not hidden.** A file that cannot be used is skipped and described by
//!   a [`Warning`]: a stable `code`, a message, and the file, line and column when known. Errors
//!   that stop an operation are `thiserror` enums implementing [`recode_core::Coded`].
//! - **Untrusted input.** Settings files, charts, riffs and presets may come from a repository
//!   someone else wrote. They are parsed defensively (size caps, depth limits, no panics) and
//!   nothing in them is executed here. What a project is allowed to turn on is decided by the
//!   caller.

pub mod access;
pub mod allowed_outside;
pub mod builtin_riffs;
pub mod charts;
pub mod corrections;
pub mod folder_files;
pub mod folder_network;
pub mod home_folder;
pub mod jsonc;
pub mod lessons;
pub mod mcp_catalog;
pub mod own_servers;
pub mod presets;
pub mod replace;
pub mod riff_book;
pub mod riffs;
pub mod sandboxes;
pub mod secrets;
pub mod settings;
pub mod spelling;
pub mod state_file;
pub mod themes;
pub mod toolbox;
pub mod turn_undo;
pub mod watch_lock;

mod frontmatter;
mod fsutil;
mod guard;
mod riff_source;
mod warning;

pub use warning::Warning;
