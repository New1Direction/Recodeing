//! The tools riffs bring. The model calls them through `use_riff_tool`, so adding a riff never
//! changes the list of tools a request sends, and a tool nobody uses costs nothing.
//!
//! Each one is checked by the gate under its own name, with the paths it reads and writes, so a
//! rule about `make_chart` or `run_trial` works like a rule about any other tool. Files are
//! written the way `write_file` writes them: inside the project, not through links, not over a
//! file the model has not read. Commands go through `execute_command`, with its sandbox.
//!
//! What the tools do is a part of the program that a build can leave out, the feature `riff-tools`: it is
//! all that needs `recode-studio`. Their names stay, and `missing.rs` answers for them.
//!
//! # Limits
//!
//! - A person's approval shows a call of up to 16 KiB. A longer one is refused in `ask` mode, as
//!   with every other tool.
//! - `check_page` runs a browser outside the command sandbox, as `verify_ui` does. A page can load
//!   files only from the project, but it can load anything from the network.

#[cfg(feature = "riff-tools")]
mod calls;
#[cfg(not(feature = "riff-tools"))]
#[path = "riff_tools/missing.rs"]
mod calls;

pub(crate) use calls::Scope;

use crate::*;

/// The channels a tool call may use to ask the person.
pub(crate) use crate::agent::Channels;

pub(crate) struct RiffTool {
    pub(crate) name: &'static str,
    #[cfg(feature = "riff-tools")]
    effect: Effect,
    /// How to call it, in Markdown.
    #[cfg(feature = "riff-tools")]
    doc: &'static str,
}

#[cfg(feature = "riff-tools")]
const fn tool(name: &'static str, effect: Effect, doc: &'static str) -> RiffTool {
    RiffTool { name, effect, doc }
}

/// Without the tools their names are enough: a riff that names one is answered.
#[cfg(not(feature = "riff-tools"))]
const fn tool(name: &'static str, _: Effect, _: &'static str) -> RiffTool {
    RiffTool { name }
}

use Effect::{IdempotentEffect, NonIdempotentEffect, ReadOnly};

pub(crate) const TOOLS: &[RiffTool] = &[
    tool(
        "make_chart",
        IdempotentEffect,
        include_str!("riff_tools/docs/make_chart.md"),
    ),
    tool(
        "make_diagram",
        IdempotentEffect,
        include_str!("riff_tools/docs/make_diagram.md"),
    ),
    tool(
        "make_scene",
        IdempotentEffect,
        include_str!("riff_tools/docs/make_scene.md"),
    ),
    tool(
        "make_image",
        NonIdempotentEffect,
        include_str!("riff_tools/docs/make_image.md"),
    ),
    tool(
        "check_page",
        NonIdempotentEffect,
        include_str!("riff_tools/docs/check_page.md"),
    ),
    tool(
        "check_sources",
        ReadOnly,
        include_str!("riff_tools/docs/check_sources.md"),
    ),
    tool(
        "research_parallel",
        ReadOnly,
        include_str!("riff_tools/docs/research_parallel.md"),
    ),
    tool(
        "read_corrections",
        ReadOnly,
        include_str!("riff_tools/docs/read_corrections.md"),
    ),
    tool(
        "run_trial",
        NonIdempotentEffect,
        include_str!("riff_tools/docs/run_trial.md"),
    ),
    tool(
        "search_web",
        IdempotentEffect,
        include_str!("riff_tools/docs/search_web.md"),
    ),
    tool(
        "fetch_page",
        IdempotentEffect,
        include_str!("riff_tools/docs/fetch_page.md"),
    ),
];

pub(crate) fn find(name: &str) -> Option<&'static RiffTool> {
    TOOLS.iter().find(|tool| tool.name == name)
}
