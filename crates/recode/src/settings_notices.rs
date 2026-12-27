//! What to tell the person about their settings before a session starts.

use recode_ext::settings::{AppliedSettings, LoadedSettings};

/// More unknown settings than this are counted, not named: a project's file may have any number.
const MAX_UNKNOWN_NAMED: usize = 5;

/// Keys that a project may never set, what waits for trust, what has no effect, settings that nothing knows, and
/// names of tools that no tool has. Each is one sentence built from key names and counts, never other text of a
/// file, except for the last, which repeats the name.
pub(crate) fn lines(applied: &AppliedSettings, loaded: &LoadedSettings) -> Vec<String> {
    let notices = [
        applied.user_only_notice(),
        applied.trust_notice(),
        applied.without_effect_notice(),
    ];
    let unknown_tools = recode_agent::unknown_tool_names(&applied.settings.tools);
    let mut unknown: Vec<String> = loaded.unknown_settings().collect();
    let more = unknown.len().saturating_sub(MAX_UNKNOWN_NAMED);
    unknown.truncate(MAX_UNKNOWN_NAMED);
    let more = (more > 0).then(|| format!("{more} more unknown settings are ignored"));
    let notices = notices.into_iter().flatten().chain(unknown).chain(more);
    notices.chain(unknown_tools).collect()
}
