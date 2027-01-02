//! Which tools the person leaves to the agent: `tools.disable` and `tools.enable` in the settings, and `--without-tools`
//! for one run.
//!
//! The list that a request offers is filtered here, and only a tool on that list is ever run. So a tool
//! that is switched off is neither shown to the model nor run when the model names it anyway, by itself,
//! through `use_mcp_tool` or through `use_riff_tool`. Helpers and swarm roles keep the same choice.
//!
//! # Limits
//!
//! - Every tool is switched by its own name. With `execute_command` off, `verify_ui` still starts a browser;
//!   with `read_file` off, `batch_read` still reads files.
//! - A helper that is another program (`cli_worker`) brings its own tools.
//! - What the person starts is not a tool: a check they asked for, a hook, a command they typed.

use crate::*;
use recode_core::ServerTool;
use recode_core::config::{Settings, ToolSettings};
use recode_gate::rules::wildcard;

/// The tools of a request that the person switched off or did not switch on.
#[derive(Clone, Default)]
pub(crate) struct ToolChoice {
    disable: Arc<[String]>,
    enable: Arc<[String]>,
}

impl ToolChoice {
    pub(crate) fn new(settings: &ToolSettings) -> Self {
        Self {
            disable: settings.disable.clone().into(),
            enable: settings.enable.clone().into(),
        }
    }

    /// Whether `tool` is offered. `disable` wins over `enable`.
    pub(crate) fn keeps(&self, tool: &str) -> bool {
        !named(&self.disable, tool) && (self.enable.is_empty() || named(&self.enable, tool))
    }

    /// Whether `tool` is offered when the model reaches it through `way`, such as `use_mcp_tool`. An
    /// `enable` that names the way keeps every tool behind it.
    pub(crate) fn keeps_behind(&self, way: &str, tool: &str) -> bool {
        self.keeps(tool) || (!named(&self.disable, tool) && named(&self.enable, way))
    }

    /// Whether the person switched `tool` off by its name.
    pub(crate) fn is_off(&self, tool: &str) -> bool {
        named(&self.disable, tool)
    }

    /// Whether `way` is offered: it is when one of the tools behind it is, unless `disable` names it.
    pub(crate) fn keeps_way(&self, way: &str, behind: &[&str]) -> bool {
        !named(&self.disable, way) && behind.iter().any(|tool| self.keeps_behind(way, tool))
    }

    /// The answer to a call of a tool that is switched off.
    pub(crate) fn refusal(tool: &str) -> String {
        format!(
            "The person switched `{tool}` off (`tools.disable`, `tools.enable` or `--without-tools`). Do the task \
             without it, or say that you need it."
        )
    }
}

fn named(patterns: &[String], tool: &str) -> bool {
    patterns.iter().any(|pattern| matches(pattern, tool))
}

/// `*` stands for any run of characters. `builtin:` leaves the tools of MCP servers out.
fn matches(pattern: &str, tool: &str) -> bool {
    match pattern.strip_prefix("builtin:") {
        Some(name) => !tool.starts_with("mcp__") && wildcard(name, tool),
        None => wildcard(pattern, tool),
    }
}

/// Every built-in tool, whether this agent offers it or not.
fn built_in_names() -> Vec<String> {
    let mut tools = recode_tools::specs();
    tools.extend([
        ask_choice::spec(),
        batch_read::spec(),
        checkpoint::spec(),
        delegate::spec(),
        delegate::batch_spec(),
        delegate::edit_spec(),
        delegate::edit_batch_spec(),
        history::spec(),
        history::read_spec(),
        librarian_subagent_spec(),
        mcp::find_mcp_tools_spec(),
        mcp::use_mcp_tool_spec(),
        notes_spec(),
        read_lessons_spec(),
        recall::read_spec(),
        recall::search_spec(),
        record_lesson_spec(),
        search_subagent_spec(),
        swarm_tool::spec(),
        verify_ui_spec(),
    ]);
    tools.extend(checklist::specs());
    tools.extend(pressings::specs());
    tools.extend(riff_engine::specs());
    tools.extend(skills::specs());
    let riff_tools = Agent::riff_tool_names().into_iter().map(str::to_owned);
    let mut names: Vec<_> = tools.into_iter().map(|tool| tool.name).collect();
    names.extend(riff_tools);
    let hosted = [
        ServerTool::WebSearch { max_uses: None },
        ServerTool::WebFetch { max_uses: None },
    ];
    names.extend(hosted.iter().map(|tool| hosted_name(tool).to_owned()));
    names
}

/// The name of a tool that the provider runs.
fn hosted_name(tool: &ServerTool) -> &'static str {
    match tool {
        ServerTool::WebSearch { .. } => "web_search",
        ServerTool::WebFetch { .. } => "web_fetch",
        ServerTool::Clock { .. } => "clock",
    }
}

impl Agent {
    /// The provider's own tools for a request, without those that are switched off. The persistent mode cannot do
    /// without the clock, so that is no choice. A connection that passes none of them on in that mode gets none.
    pub(crate) fn offered_server_tools(&self) -> Vec<ServerTool> {
        if self.is_persistent() && self.has_no_server_tools_then() {
            return Vec::new();
        }
        let clock = ServerTool::Clock { max_uses: None };
        self.kept_server_tools()
            .cloned()
            .chain(self.is_persistent().then_some(clock))
            .collect()
    }

    fn kept_server_tools(&self) -> impl Iterator<Item = &ServerTool> {
        let tools = self.server_tools.iter();
        tools.filter(|tool| self.tool_choice.keeps(hosted_name(tool)))
    }

    fn has_no_server_tools_then(&self) -> bool {
        let caps = self.provider.caps(&self.model);
        caps.persistent_without_server_tools
    }

    /// Whether the persistent mode takes the web search away here.
    pub(super) fn searches_only_in_other_modes(&self) -> bool {
        let is_search = |tool: &ServerTool| matches!(tool, ServerTool::WebSearch { .. });
        self.has_no_server_tools_then() && self.kept_server_tools().any(is_search)
    }

    /// Keep what the settings say about any agent, whichever front end started it: the limits of a turn,
    /// the tools, and what is recorded of its turns for the debugger.
    pub fn keep_settings(&mut self, settings: &Settings) {
        self.set_limits(&settings.limits);
        self.set_tools(&settings.tools);
        self.set_recording(settings.debugger.record);
        self.room = Some(u64::from(settings.debugger.keep_gb) << 30);
    }

    /// Offer only the tools that these settings leave.
    pub fn set_tools(&mut self, settings: &ToolSettings) {
        self.tool_choice = ToolChoice::new(settings);
    }
}

/// A line for each name in `tools.disable` and `tools.enable` that no built-in tool has.
pub fn unknown_tool_names(settings: &ToolSettings) -> Vec<String> {
    let named = settings.disable.iter().chain(&settings.enable);
    let lines = unknown_tools(named).into_iter();
    lines
        .map(|line| format!("{line} (`tools.disable`, `tools.enable`)"))
        .collect()
}

/// A line for each of `names` that no built-in tool has. MCP tools are not known before their server has started, so a
/// name that begins like theirs is not judged.
pub fn unknown_tools<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let (of_servers, built_in): (Vec<_>, Vec<_>) = names
        .into_iter()
        .partition(|name| name.starts_with("mcp__"));
    let whole_servers = of_servers
        .into_iter()
        .filter(|name| !name.contains('*') && !name["mcp__".len()..].contains("__"))
        .map(|name| {
            format!("`{name}` names a server and no tool, so it does nothing: `{name}__*` is all of its tools")
        });
    if built_in.is_empty() {
        return whole_servers.collect();
    }
    let tools = built_in_names();
    let unknown = built_in
        .into_iter()
        .filter(|name| !tools.iter().any(|tool| matches(name, tool)))
        .map(|name| format!("no built-in tool is called `{name}`"));
    whole_servers.chain(unknown).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// A research helper has them under their own names, everyone else behind `use_riff_tool`.
    #[test]
    fn a_helper_keeps_the_web_tools_of_a_way_that_is_switched_on() {
        let left = |settings: ToolSettings| {
            let tool = |name| ToolSpec::builtin(name, "", json!({}), Effect::ReadOnly);
            let specs = ["fetch_page", "search_web", "read_file"].map(tool);
            let choice = ToolChoice::new(&settings);
            let kept = mcp::Snapshot::capture(specs.into(), None, &BTreeSet::new(), &choice);
            let kept = kept.unwrap_or_else(|error| panic!("{error}"));
            kept.specs
                .into_iter()
                .map(|spec| spec.name)
                .collect::<Vec<_>>()
        };
        let enable = |name: &str| vec![name.to_owned()];
        let only = ToolSettings {
            enable: enable("use_riff_tool"),
            ..ToolSettings::default()
        };
        assert_eq!(left(only.clone()), ["fetch_page", "search_web"]);
        let without_one = ToolSettings {
            disable: enable("fetch_page"),
            ..only
        };
        assert_eq!(left(without_one), ["search_web"]);
    }
}
