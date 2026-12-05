//! Plain translations between Recodeing's turn and ACP messages. Nothing here does I/O.

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, Diff, PermissionOption, PermissionOptionKind,
    RequestPermissionOutcome, RequestPermissionResponse, SessionUpdate, StopReason,
    ToolCall as AcpToolCall, ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind,
};
use recode_agent::{AgentError, TurnObservation};
use recode_core::{Answer, Coded, ToolCall, ToolOutput};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// The option id the client selects to let one call run.
pub(crate) const ALLOW_ONCE: &str = "allow_once";
/// The option id the client selects to refuse one call.
pub(crate) const REJECT_ONCE: &str = "reject_once";

/// Tool output past this many bytes is shortened before it is sent to the client.
pub(crate) const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;
/// A diff whose old and new text together pass this many bytes is not sent at all: a cut diff
/// would show a change that did not happen.
pub(crate) const MAX_DIFF_BYTES: usize = 64 * 1024;
/// Tool call titles are one line of at most this many characters.
const MAX_TITLE_CHARS: usize = 160;

/// The ACP kind of a Recodeing tool, which clients use to choose an icon.
pub(crate) fn tool_kind(name: &str) -> ToolKind {
    match name {
        "read_file" | "list_files" | "batch_read" | "list_riffs" | "load_riff" | "recall_read"
        | "playback_take" => ToolKind::Read,
        "search_code" | "find_files" | "list_symbols" | "code_graph" | "code_impact"
        | "find_takes" | "recall_search" | "search_subagent" => ToolKind::Search,
        "write_file" | "patch" => ToolKind::Edit,
        "delete_file" => ToolKind::Delete,
        "move_file" => ToolKind::Move,
        "execute_command" | "vm_exec" => ToolKind::Execute,
        other if other.contains("fetch") || other.contains("browser") => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

/// A one-line title: the tool's name, and what it acts on when the input says.
pub(crate) fn tool_title(name: &str, input: &Value) -> String {
    let subject = ["command", "path", "pattern", "query", "from"]
        .iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
        .or_else(|| {
            input
                .get("edits")
                .and_then(Value::as_array)
                .and_then(|edits| edits.first())
                .and_then(|edit| edit.get("path"))
                .and_then(Value::as_str)
        });
    let title = match subject {
        Some(subject) if !subject.trim().is_empty() => format!("{name} {}", subject.trim()),
        _ => name.to_owned(),
    };
    one_line(&title, MAX_TITLE_CHARS)
}

fn one_line(text: &str, limit: usize) -> String {
    let flat: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if flat.chars().count() <= limit {
        return flat;
    }
    let mut short: String = flat.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

fn absolute(root: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// The files a call names, so clients can follow along.
pub(crate) fn tool_locations(input: &Value, root: &Path) -> Vec<ToolCallLocation> {
    let mut paths: Vec<&str> = ["path", "from", "to"]
        .iter()
        .filter_map(|key| input.get(*key).and_then(Value::as_str))
        .collect();
    if let Some(edits) = input.get("edits").and_then(Value::as_array) {
        paths.extend(
            edits
                .iter()
                .filter_map(|edit| edit.get("path").and_then(Value::as_str)),
        );
    }
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| !path.is_empty() && seen.insert(*path))
        .map(|path| ToolCallLocation::new(absolute(root, path)))
        .collect()
}

/// Diffs for the edits in a `patch` input (`edits: [{path, old_text, new_text}, ...]`). An
/// edit without known text, or a set of edits past [`MAX_DIFF_BYTES`], gives none: a cut diff
/// would show a change that did not happen.
fn diffs_for(edits: &Value, root: &Path) -> Vec<Diff> {
    let mut diffs = Vec::new();
    for edit in edits.as_array().into_iter().flatten() {
        let Some(path) = edit.get("path").and_then(Value::as_str) else {
            continue;
        };
        let path = absolute(root, path);
        let text = |key: &str| edit.get(key).and_then(Value::as_str);
        match edit.get("op").and_then(Value::as_str).unwrap_or("update") {
            "create" => {
                if let Some(content) = text("content") {
                    diffs.push((path, None, content.to_owned()));
                }
            }
            "update" => {
                if let (Some(old), Some(new)) = (text("old_text"), text("new_text")) {
                    diffs.push((path.clone(), Some(old.to_owned()), new.to_owned()));
                }
                for replacement in edit
                    .get("replacements")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let old = replacement.get("old_text").and_then(Value::as_str);
                    let new = replacement.get("new_text").and_then(Value::as_str);
                    if let (Some(old), Some(new)) = (old, new) {
                        diffs.push((path.clone(), Some(old.to_owned()), new.to_owned()));
                    }
                }
            }
            _ => {}
        }
    }
    let size: usize = diffs
        .iter()
        .map(|(_, old, new)| old.as_ref().map_or(0, String::len) + new.len())
        .sum();
    if size > MAX_DIFF_BYTES {
        return Vec::new();
    }
    diffs
        .into_iter()
        .map(|(path, old, new)| Diff::new(path, new).old_text(old))
        .collect()
}

/// The text a tool returned, shortened to [`MAX_TOOL_OUTPUT_BYTES`] with a note saying so.
pub(crate) fn output_text(output: &ToolOutput) -> String {
    let text = output.text();
    if text.len() <= MAX_TOOL_OUTPUT_BYTES {
        return text;
    }
    let mut cut = MAX_TOOL_OUTPUT_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let hidden = text.len() - cut;
    format!(
        "{}\n[output shortened: {hidden} more bytes not shown]",
        &text[..cut]
    )
}

/// How many `patch` previews a session remembers, so an apply that names only its review id
/// can still show what it changed.
const MAX_REMEMBERED_PREVIEWS: usize = 32;

/// What a session has told the client about tool calls. A `tool_call_update` for an id the
/// client has never seen is sent as a `tool_call` instead.
#[derive(Default)]
pub(crate) struct ToolCalls {
    announced: HashSet<String>,
    /// The edits of recent `patch` previews, by review id.
    previews: VecDeque<(String, Value)>,
}

impl ToolCalls {
    /// The session updates for one observation. Observations with no ACP counterpart in slice 1
    /// (messages, request starts, meters, compaction) give none.
    pub(crate) fn updates(
        &mut self,
        observation: &TurnObservation<'_>,
        root: &Path,
    ) -> Vec<SessionUpdate> {
        match observation {
            TurnObservation::TextDelta(text) if !text.is_empty() => {
                vec![SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    ContentBlock::from(*text),
                ))]
            }
            TurnObservation::ThinkingDelta(text) if !text.is_empty() => {
                vec![SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                    ContentBlock::from(*text),
                ))]
            }
            TurnObservation::ToolCallDraft { call_id, name } => {
                if self.announced.insert((*call_id).to_owned()) {
                    vec![SessionUpdate::ToolCall(
                        AcpToolCall::new((*call_id).to_owned(), *name)
                            .name((*name).to_owned())
                            .kind(tool_kind(name))
                            .status(ToolCallStatus::Pending),
                    )]
                } else {
                    Vec::new()
                }
            }
            TurnObservation::ToolStarted { call, .. } => {
                let fields = ToolCallUpdateFields::new()
                    .status(ToolCallStatus::InProgress)
                    .title(tool_title(&call.name, &call.input))
                    .locations(tool_locations(&call.input, root))
                    .raw_input(call.input.clone());
                vec![self.update(call, fields)]
            }
            TurnObservation::ToolFinished { call, output, .. } => {
                let status = if output.is_error {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                };
                let mut content: Vec<ToolCallContent> = self
                    .patch_diffs(call, output, root)
                    .into_iter()
                    .map(ToolCallContent::from)
                    .collect();
                let text = output_text(output);
                if !text.is_empty() {
                    content.push(ToolCallContent::from(text));
                }
                let fields = ToolCallUpdateFields::new()
                    .status(status)
                    .title(tool_title(&call.name, &call.input))
                    .content(content);
                vec![self.update(call, fields)]
            }
            _ => Vec::new(),
        }
    }

    /// Diffs for a `patch` call that changed files. `patch` previews by default and writes only
    /// when called again with `dry_run: false` and the preview's review id, often without the
    /// edits; so a preview's edits are remembered, and shown when that review is applied. A
    /// preview itself, a failed call, or an apply whose edits are unknown gives no diff.
    fn patch_diffs(&mut self, call: &ToolCall, output: &ToolOutput, root: &Path) -> Vec<Diff> {
        if call.name != "patch" || output.is_error {
            return Vec::new();
        }
        let review_id = |value: &Value| {
            value
                .get("review_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let applying = call.input.get("dry_run").and_then(Value::as_bool) == Some(false);
        if !applying {
            if let (Some(id), Some(edits)) = (review_id(&output.data), call.input.get("edits")) {
                if self.previews.len() >= MAX_REMEMBERED_PREVIEWS {
                    self.previews.pop_front();
                }
                self.previews.push_back((id, edits.clone()));
            }
            return Vec::new();
        }
        let previewed = review_id(&call.input).and_then(|id| {
            let found = self.previews.iter().position(|(seen, _)| *seen == id)?;
            self.previews.remove(found).map(|(_, edits)| edits)
        });
        match call.input.get("edits").cloned().or(previewed) {
            Some(edits) => diffs_for(&edits, root),
            None => Vec::new(),
        }
    }

    fn update(&mut self, call: &ToolCall, fields: ToolCallUpdateFields) -> SessionUpdate {
        if self.announced.contains(&call.id) {
            return SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(call.id.clone(), fields));
        }
        self.announced.insert(call.id.clone());
        let mut announced = AcpToolCall::new(call.id.clone(), call.name.clone())
            .name(call.name.clone())
            .kind(tool_kind(&call.name));
        announced.update(fields);
        SessionUpdate::ToolCall(announced)
    }

    /// A `tool_call` to send before a permission request for a call the client has not seen,
    /// so the request always refers to a known call.
    pub(crate) fn announce(&mut self, call_id: &str, tool: &str) -> Option<SessionUpdate> {
        self.announced.insert(call_id.to_owned()).then(|| {
            SessionUpdate::ToolCall(
                AcpToolCall::new(call_id.to_owned(), tool.to_owned())
                    .name(tool.to_owned())
                    .kind(tool_kind(tool))
                    .status(ToolCallStatus::Pending),
            )
        })
    }
}

/// The two answers offered for every permission request. Recodeing's asynchronous approvals
/// only allow once or deny, so there are no "always" options.
pub(crate) fn permission_options() -> Vec<PermissionOption> {
    vec![
        PermissionOption::new(ALLOW_ONCE, "Allow", PermissionOptionKind::AllowOnce),
        PermissionOption::new(REJECT_ONCE, "Deny", PermissionOptionKind::RejectOnce),
    ]
}

/// Recodeing's answer for the client's reply to a permission request. Only a selected
/// `allow_once` allows. A cancelled request counts as closed without an answer; an unknown
/// option or a failed request counts as nobody being able to answer. Each of those denies.
pub(crate) fn permission_answer<E>(reply: Result<RequestPermissionResponse, E>) -> Answer {
    match reply.map(|response| response.outcome) {
        Ok(RequestPermissionOutcome::Selected(selected)) => match &*selected.option_id.0 {
            ALLOW_ONCE => Answer::Chose {
                value: recode_gate::OPTION_ALLOW_ONCE.into(),
            },
            REJECT_ONCE => Answer::Chose {
                value: recode_gate::OPTION_DENY.into(),
            },
            _ => Answer::Unavailable,
        },
        Ok(RequestPermissionOutcome::Cancelled) => Answer::Dismissed,
        Ok(_) | Err(_) => Answer::Unavailable,
    }
}

/// A turn that did not end with a stop reason: the client gets a JSON-RPC error carrying
/// Recodeing's error code.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TurnFailure {
    pub code: &'static str,
    pub message: String,
}

/// The ACP stop reason for how a turn ended, or the failure to report instead.
///
/// A cancel requested by the client is `cancelled` however the turn ended, as the protocol
/// requires. The run's request limit is `max_turn_requests`. The model's output limit and
/// refusals come from [`recode_agent::Agent::model_stop`].
pub(crate) fn stop_reason(
    result: &Result<(), AgentError>,
    cancelled: bool,
    model_stop: Option<&recode_core::StopReason>,
) -> Result<StopReason, TurnFailure> {
    if cancelled {
        return Ok(StopReason::Cancelled);
    }
    match result {
        Ok(()) => Ok(StopReason::EndTurn),
        Err(AgentError::Limit(_)) => Ok(StopReason::MaxTurnRequests),
        Err(AgentError::Stop(_)) if model_stop == Some(&recode_core::StopReason::MaxTokens) => {
            Ok(StopReason::MaxTokens)
        }
        Err(AgentError::Stop(_))
            if matches!(model_stop, Some(recode_core::StopReason::Refusal { .. })) =>
        {
            Ok(StopReason::Refusal)
        }
        Err(error) => Err(TurnFailure {
            code: error.code(),
            message: recode_tape::redact::redact_string(&error.to_string()).0,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::SelectedPermissionOutcome;
    use recode_core::Effect;
    use serde_json::json;

    fn call(name: &str, input: Value) -> ToolCall {
        ToolCall {
            id: "call_1".into(),
            name: name.into(),
            input,
        }
    }

    fn selected(option: &str) -> Result<RequestPermissionResponse, ()> {
        Ok(RequestPermissionResponse::new(
            RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.to_owned())),
        ))
    }

    #[test]
    fn tools_get_the_kind_their_effect_suggests() {
        assert_eq!(tool_kind("read_file"), ToolKind::Read);
        assert_eq!(tool_kind("list_files"), ToolKind::Read);
        assert_eq!(tool_kind("search_code"), ToolKind::Search);
        assert_eq!(tool_kind("find_files"), ToolKind::Search);
        assert_eq!(tool_kind("write_file"), ToolKind::Edit);
        assert_eq!(tool_kind("patch"), ToolKind::Edit);
        assert_eq!(tool_kind("delete_file"), ToolKind::Delete);
        assert_eq!(tool_kind("move_file"), ToolKind::Move);
        assert_eq!(tool_kind("execute_command"), ToolKind::Execute);
        assert_eq!(tool_kind("mcp__web__fetch_page"), ToolKind::Fetch);
        assert_eq!(tool_kind("mcp__browser__click"), ToolKind::Fetch);
        assert_eq!(tool_kind("notes"), ToolKind::Other);
        assert_eq!(tool_kind("something_new"), ToolKind::Other);
    }

    #[test]
    fn a_title_names_what_the_call_acts_on_in_one_short_line() {
        assert_eq!(
            tool_title("read_file", &json!({"path":"src/main.rs"})),
            "read_file src/main.rs"
        );
        assert_eq!(
            tool_title("execute_command", &json!({"command":"cargo test\n--all"})),
            "execute_command cargo test --all"
        );
        assert_eq!(
            tool_title("patch", &json!({"edits":[{"path":"a.rs"}]})),
            "patch a.rs"
        );
        assert_eq!(tool_title("notes", &json!({})), "notes");
        let long = tool_title("execute_command", &json!({"command":"x".repeat(500)}));
        assert_eq!(long.chars().count(), MAX_TITLE_CHARS);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn locations_are_absolute_and_listed_once() {
        let root = Path::new("/project");
        let locations = tool_locations(
            &json!({"edits":[{"path":"a.rs"},{"path":"a.rs"},{"path":"/elsewhere/b.rs"}]}),
            root,
        );
        let paths: Vec<_> = locations.iter().map(|l| l.path.clone()).collect();
        assert_eq!(
            paths,
            [
                PathBuf::from("/project/a.rs"),
                PathBuf::from("/elsewhere/b.rs")
            ]
        );
    }

    #[test]
    fn text_and_thinking_deltas_become_message_and_thought_chunks() {
        let mut calls = ToolCalls::default();
        let root = Path::new("/project");
        let text = calls.updates(&TurnObservation::TextDelta("Hello"), root);
        assert!(matches!(
            &text[..],
            [SessionUpdate::AgentMessageChunk(ContentChunk { content: ContentBlock::Text(t), .. })]
                if t.text == "Hello"
        ));
        let thought = calls.updates(&TurnObservation::ThinkingDelta("Hmm"), root);
        assert!(matches!(
            &thought[..],
            [SessionUpdate::AgentThoughtChunk(ContentChunk { content: ContentBlock::Text(t), .. })]
                if t.text == "Hmm"
        ));
        assert!(
            calls
                .updates(&TurnObservation::TextDelta(""), root)
                .is_empty()
        );
        assert!(
            calls
                .updates(&TurnObservation::RequestStarted { step: 1 }, root)
                .is_empty()
        );
    }

    #[test]
    fn a_draft_is_a_pending_tool_call_then_start_and_finish_update_it() {
        let mut calls = ToolCalls::default();
        let root = Path::new("/project");
        let draft = calls.updates(
            &TurnObservation::ToolCallDraft {
                call_id: "call_1",
                name: "read_file",
            },
            root,
        );
        let [SessionUpdate::ToolCall(pending)] = &draft[..] else {
            panic!("expected a tool call, got {draft:?}");
        };
        assert_eq!(&*pending.tool_call_id.0, "call_1");
        assert_eq!(pending.kind, ToolKind::Read);
        assert_eq!(pending.status, ToolCallStatus::Pending);

        let read = call("read_file", json!({"path":"a.txt"}));
        let started = calls.updates(
            &TurnObservation::ToolStarted {
                call: &read,
                effect: Effect::ReadOnly,
            },
            root,
        );
        let [SessionUpdate::ToolCallUpdate(update)] = &started[..] else {
            panic!("expected an update, got {started:?}");
        };
        assert_eq!(update.fields.status, Some(ToolCallStatus::InProgress));
        assert_eq!(update.fields.title.as_deref(), Some("read_file a.txt"));

        let output = ToolOutput::ok("1 | hello");
        let finished = calls.updates(
            &TurnObservation::ToolFinished {
                call: &read,
                output: &output,
                duration_ms: 3,
            },
            root,
        );
        let [SessionUpdate::ToolCallUpdate(update)] = &finished[..] else {
            panic!("expected an update, got {finished:?}");
        };
        assert_eq!(update.fields.status, Some(ToolCallStatus::Completed));
        let content = update.fields.content.clone().unwrap_or_default();
        assert!(matches!(
            &content[..],
            [ToolCallContent::Content(c)] if matches!(&c.content, ContentBlock::Text(t) if t.text == "1 | hello")
        ));
    }

    #[test]
    fn a_call_the_client_never_saw_is_announced_not_updated() {
        let mut calls = ToolCalls::default();
        let run = call("execute_command", json!({"command":"ls"}));
        let started = calls.updates(
            &TurnObservation::ToolStarted {
                call: &run,
                effect: Effect::NonIdempotentEffect,
            },
            Path::new("/project"),
        );
        let [SessionUpdate::ToolCall(announced)] = &started[..] else {
            panic!("expected a tool call, got {started:?}");
        };
        assert_eq!(announced.status, ToolCallStatus::InProgress);
        assert_eq!(announced.kind, ToolKind::Execute);
        assert_eq!(announced.title, "execute_command ls");
        assert!(calls.announce("call_1", "execute_command").is_none());
        assert!(calls.announce("call_2", "write_file").is_some());
    }

    #[test]
    fn a_failed_call_is_failed_with_its_error_text() {
        let mut calls = ToolCalls::default();
        let write = call("write_file", json!({"path":"a.txt","content":"x"}));
        let output = ToolOutput::error("The person was asked and said no.");
        let finished = calls.updates(
            &TurnObservation::ToolFinished {
                call: &write,
                output: &output,
                duration_ms: 1,
            },
            Path::new("/project"),
        );
        let [SessionUpdate::ToolCall(update)] = &finished[..] else {
            panic!("expected a tool call, got {finished:?}");
        };
        assert_eq!(update.status, ToolCallStatus::Failed);
    }

    #[test]
    fn long_output_is_shortened_and_says_so() {
        let output = ToolOutput::ok("é".repeat(MAX_TOOL_OUTPUT_BYTES));
        let text = output_text(&output);
        assert!(text.len() < MAX_TOOL_OUTPUT_BYTES + 100);
        assert!(text.ends_with("more bytes not shown]"));
        assert_eq!(output_text(&ToolOutput::ok("short")), "short");
    }

    const REVIEW: &str = "e3bfb67c0bb30a82290ff52440505e404950f375fba1e9cccdd5ebd500762bdd";

    fn finished_diffs(calls: &mut ToolCalls, call: &ToolCall, output: &ToolOutput) -> Vec<Diff> {
        let updates = calls.updates(
            &TurnObservation::ToolFinished {
                call,
                output,
                duration_ms: 1,
            },
            Path::new("/project"),
        );
        let content = match &updates[..] {
            [SessionUpdate::ToolCall(call)] => call.content.clone(),
            [SessionUpdate::ToolCallUpdate(update)] => {
                update.fields.content.clone().unwrap_or_default()
            }
            other => panic!("expected one tool call update, got {other:?}"),
        };
        content
            .into_iter()
            .filter_map(|content| match content {
                ToolCallContent::Diff(diff) => Some(diff),
                _ => None,
            })
            .collect()
    }

    fn preview_output() -> ToolOutput {
        ToolOutput::ok("No file contents were written.").with_data(json!({"review_id": REVIEW}))
    }

    #[test]
    fn a_preview_shows_no_diff_and_its_apply_shows_the_previewed_edits() {
        let mut calls = ToolCalls::default();
        let preview = call(
            "patch",
            json!({"edits":[
                {"path":"a.rs","old_text":"one","new_text":"two"},
                {"path":"b.rs","op":"create","content":"new file"},
                {"path":"c.rs","replacements":[{"old_text":"x","new_text":"y"}]},
                {"path":"d.rs","op":"delete"}
            ]}),
        );
        assert!(finished_diffs(&mut calls, &preview, &preview_output()).is_empty());

        let apply = call("patch", json!({"dry_run": false, "review_id": REVIEW}));
        let applied = ToolOutput::ok("Applied 4 edit(s)").with_data(json!({"files_updated": 4}));
        let diffs = finished_diffs(&mut calls, &apply, &applied);
        assert_eq!(diffs.len(), 3);
        assert_eq!(diffs[0].path, PathBuf::from("/project/a.rs"));
        assert_eq!(diffs[0].old_text.as_deref(), Some("one"));
        assert_eq!(diffs[0].new_text, "two");
        assert_eq!(diffs[1].old_text, None);
        assert_eq!(diffs[1].new_text, "new file");
        assert_eq!(diffs[2].old_text.as_deref(), Some("x"));
        // A review is applied once; a second apply of it has nothing remembered.
        assert!(finished_diffs(&mut calls, &apply, &applied).is_empty());
    }

    #[test]
    fn an_apply_that_repeats_its_edits_shows_them() {
        let mut calls = ToolCalls::default();
        let apply = call(
            "patch",
            json!({"dry_run": false, "review_id": REVIEW,
                   "edits":[{"path":"a.rs","old_text":"one","new_text":"two"}]}),
        );
        let diffs = finished_diffs(&mut calls, &apply, &ToolOutput::ok("Applied"));
        assert_eq!(diffs.len(), 1);
    }

    #[test]
    fn failures_unknown_reviews_other_tools_and_large_edits_carry_no_diff() {
        let mut calls = ToolCalls::default();
        let edits = json!([{"path":"a.rs","old_text":"one","new_text":"two"}]);
        let ok = ToolOutput::ok("done");
        let failed = call(
            "patch",
            json!({"dry_run": false, "review_id": REVIEW, "edits": edits}),
        );
        assert!(finished_diffs(&mut calls, &failed, &ToolOutput::error("no match")).is_empty());
        let unknown = call("patch", json!({"dry_run": false, "review_id": REVIEW}));
        assert!(finished_diffs(&mut calls, &unknown, &ok).is_empty());
        let write = call(
            "write_file",
            json!({"path":"a.rs","content":"x", "dry_run": false}),
        );
        assert!(finished_diffs(&mut calls, &write, &ok).is_empty());
        let big = call(
            "patch",
            json!({"dry_run": false, "review_id": REVIEW,
                   "edits":[{"path":"a.rs","old_text":"a","new_text":"b".repeat(MAX_DIFF_BYTES)}]}),
        );
        assert!(finished_diffs(&mut calls, &big, &ok).is_empty());
    }

    #[test]
    fn only_recent_previews_are_remembered() {
        let mut calls = ToolCalls::default();
        let edits = json!([{"path":"a.rs","old_text":"one","new_text":"two"}]);
        for n in 0..=MAX_REMEMBERED_PREVIEWS {
            let output = ToolOutput::ok("preview").with_data(json!({"review_id": format!("r{n}")}));
            finished_diffs(&mut calls, &call("patch", json!({"edits": edits})), &output);
        }
        assert_eq!(calls.previews.len(), MAX_REMEMBERED_PREVIEWS);
        let oldest = call("patch", json!({"dry_run": false, "review_id": "r0"}));
        assert!(finished_diffs(&mut calls, &oldest, &ToolOutput::ok("Applied")).is_empty());
        let newest = call(
            "patch",
            json!({"dry_run": false, "review_id": format!("r{MAX_REMEMBERED_PREVIEWS}")}),
        );
        assert_eq!(
            finished_diffs(&mut calls, &newest, &ToolOutput::ok("Applied")).len(),
            1
        );
    }

    #[test]
    fn only_a_selected_allow_once_allows() {
        assert_eq!(
            permission_answer(selected(ALLOW_ONCE)),
            Answer::Chose {
                value: recode_gate::OPTION_ALLOW_ONCE.into()
            }
        );
        assert_eq!(
            permission_answer(selected(REJECT_ONCE)),
            Answer::Chose {
                value: recode_gate::OPTION_DENY.into()
            }
        );
    }

    #[test]
    fn unknown_cancelled_and_failed_permission_answers_deny() {
        assert_eq!(
            permission_answer(selected("allow_always")),
            Answer::Unavailable
        );
        assert_eq!(
            permission_answer(selected("Allow once")),
            Answer::Unavailable
        );
        assert_eq!(
            permission_answer::<()>(Ok(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled
            ))),
            Answer::Dismissed
        );
        assert_eq!(
            permission_answer::<&str>(Err("connection closed")),
            Answer::Unavailable
        );
    }

    #[test]
    fn the_options_are_allow_once_and_deny_only() {
        let options = permission_options();
        let ids: Vec<_> = options.iter().map(|o| o.option_id.0.to_string()).collect();
        assert_eq!(ids, [ALLOW_ONCE, REJECT_ONCE]);
        assert_eq!(options[0].kind, PermissionOptionKind::AllowOnce);
        assert_eq!(options[1].kind, PermissionOptionKind::RejectOnce);
    }

    #[test]
    fn each_ending_has_its_stop_reason() {
        assert_eq!(stop_reason(&Ok(()), false, None), Ok(StopReason::EndTurn));
        assert_eq!(
            stop_reason(&Err(AgentError::Limit(20)), false, None),
            Ok(StopReason::MaxTurnRequests)
        );
        let stopped = || Err(AgentError::Stop("MaxTokens".into()));
        assert_eq!(
            stop_reason(&stopped(), false, Some(&recode_core::StopReason::MaxTokens)),
            Ok(StopReason::MaxTokens)
        );
        let refusal = recode_core::StopReason::Refusal {
            category: None,
            explanation: None,
        };
        assert_eq!(
            stop_reason(&stopped(), false, Some(&refusal)),
            Ok(StopReason::Refusal)
        );
    }

    #[test]
    fn a_cancel_is_cancelled_whatever_the_turn_returned() {
        assert_eq!(stop_reason(&Ok(()), true, None), Ok(StopReason::Cancelled));
        assert_eq!(
            stop_reason(&Err(AgentError::Stop("interrupted".into())), true, None),
            Ok(StopReason::Cancelled)
        );
    }

    #[test]
    fn any_other_failure_carries_recodeings_code() {
        let failure = stop_reason(
            &Err(AgentError::Stop("the previous turn failed".into())),
            false,
            None,
        )
        .unwrap_err();
        assert_eq!(failure.code, "turn_incomplete");
        assert!(failure.message.contains("the previous turn failed"));
        let other = recode_core::StopReason::Other {
            name: "strange".into(),
        };
        assert!(stop_reason(&Err(AgentError::Stop("x".into())), false, Some(&other)).is_err());
        assert_eq!(
            stop_reason(&Err(AgentError::Redaction), false, None)
                .unwrap_err()
                .code,
            "redaction_blocked"
        );
    }
}
