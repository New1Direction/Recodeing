//! Helpers for running tool calls: parallel reads, the paths a call touched, and outcomes.

use crate::session::CallEnds;
use crate::*;

pub(crate) enum BuiltinPrepared {
    /// Ready to run against the root it was prepared for: the project, or the scratch folder.
    Run(
        Box<recode_tools::PreparedCall>,
        recode_tools::ExecutionOptions,
        PathBuf,
    ),
    Finish(ToolOutput),
}

pub(crate) enum ParallelItem {
    Ready {
        call: ToolCall,
        prepared: Box<recode_tools::PreparedCall>,
        options: recode_tools::ExecutionOptions,
        root: PathBuf,
    },
    Immediate {
        call: ToolCall,
        output: ToolOutput,
    },
}

pub(crate) fn is_parallel_readonly_call(call: &ToolCall, tools: &mcp::Snapshot) -> bool {
    // A call whose input is not an object goes the one-at-a-time way, where `call_tool` answers it.
    if tools.external.contains_key(&call.name) || !call.input.is_object() {
        return false;
    }
    if call.name == "patch" {
        return call.input.get("dry_run").and_then(Value::as_bool) != Some(false);
    }
    if !matches!(
        call.name.as_str(),
        "list_files"
            | "read_file"
            | "search_code"
            | "find_files"
            | "list_symbols"
            | "code_graph"
            | "code_impact"
    ) {
        return false;
    }
    tools
        .specs
        .iter()
        .find(|spec| spec.name == call.name)
        .is_some_and(|spec| spec.effect == Effect::ReadOnly)
}

/// How long a call took.
#[derive(Clone, Copy)]
pub(crate) struct Took {
    pub(crate) ms: u64,
    /// When it began and ended on the clock of the recording, for a call whose answer waits for others.
    pub(crate) times: Option<(u64, u64)>,
}

pub(crate) fn launch_parallel_item(
    slot_idx: usize,
    item: ParallelItem,
    clock: Option<recode_debugger::trace::Trace>,
    join_set: &mut tokio::task::JoinSet<(usize, ToolCall, ToolOutput, Took)>,
    on_update: &mut impl FnMut(Update<'_>),
    on_observation: &mut impl FnMut(TurnObservation<'_>),
) {
    match item {
        ParallelItem::Ready {
            call,
            prepared,
            options,
            root,
        } => {
            on_update(Update::ToolCall(&call));
            on_observation(TurnObservation::ToolStarted {
                call: &call,
                effect: Effect::ReadOnly,
            });
            join_set.spawn_blocking(move || {
                let started = Instant::now();
                let since = clock.as_ref().map(|clock| clock.now());
                let output = if options
                    .cancel
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
                {
                    ToolOutput::error("the tool was cancelled before it started")
                } else {
                    prepared.run_with(&root, &options)
                };
                let took = Took {
                    ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    times: since.zip(clock.map(|clock| clock.now())),
                };
                (slot_idx, call, output, took)
            });
        }
        ParallelItem::Immediate { call, output } => {
            on_update(Update::ToolCall(&call));
            on_observation(TurnObservation::ToolStarted {
                call: &call,
                effect: Effect::ReadOnly,
            });
            let now = clock.map(|clock| clock.now());
            let took = Took {
                ms: 0,
                times: now.zip(now),
            };
            join_set.spawn(async move { (slot_idx, call, output, took) });
        }
    }
}

pub(crate) fn observed_context_used(usage: &recode_core::Usage) -> Option<u64> {
    let mut observed = false;
    let mut total = 0u64;
    for value in [usage.input, usage.cache_read, usage.cache_write]
        .into_iter()
        .flatten()
    {
        observed = true;
        total = total.checked_add(value)?;
    }
    observed.then_some(total)
}

pub(crate) fn filter_safe_charts(
    charts: &[recode_ext::charts::Chart],
    root_real: &Path,
    warnings: &mut Vec<String>,
) -> Vec<recode_ext::charts::Chart> {
    charts
        .iter()
        .filter_map(|chart| {
            let Ok(metadata) = std::fs::symlink_metadata(&chart.path) else {
                warnings.push(format!(
                    "guidance file skipped because it could not be checked: {}",
                    chart.path.display()
                ));
                return None;
            };
            if !metadata.file_type().is_file() {
                warnings.push(format!(
                    "guidance file skipped because it is a symlink or not a regular file: {}",
                    chart.path.display()
                ));
                return None;
            }
            if matches!(
                chart.scope,
                recode_ext::charts::ChartScope::Subdirectory
                    | recode_ext::charts::ChartScope::Mention
            ) && !chart
                .path
                .canonicalize()
                .is_ok_and(|real| real.starts_with(root_real))
            {
                warnings.push(format!(
                    "guidance file skipped because it resolves outside the project root: {}",
                    chart.path.display()
                ));
                return None;
            }
            Some(chart.clone())
        })
        .collect()
}

fn resolve_tool_path(root: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    })
}

fn push_paths_for_call(call: &ToolCall, root: &Path, out: &mut Vec<PathBuf>) {
    match call.name.as_str() {
        "read_file" | "write_file" => {
            if let Some(raw) = call.input.get("path").and_then(Value::as_str)
                && let Some(path) = resolve_tool_path(root, raw)
            {
                out.push(path);
            }
        }
        "move_file" => {
            for field in ["from", "to"] {
                if let Some(raw) = call.input.get(field).and_then(Value::as_str)
                    && let Some(path) = resolve_tool_path(root, raw)
                {
                    out.push(path);
                }
            }
        }
        "patch" => {
            if let Some(edits) = call.input.get("edits").and_then(Value::as_array) {
                for edit in edits {
                    if let Some(raw) = edit.get("path").and_then(Value::as_str)
                        && let Some(path) = resolve_tool_path(root, raw)
                    {
                        out.push(path);
                    }
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn push_seen_paths_for_call(call: &ToolCall, root: &Path, out: &mut Vec<PathBuf>) {
    match call.name.as_str() {
        "read_file" | "write_file" => {
            if let Some(raw) = call.input.get("path").and_then(Value::as_str)
                && let Some(path) = resolve_tool_path(root, raw)
            {
                out.push(path);
            }
        }
        "patch" if call.input.get("dry_run").and_then(Value::as_bool) == Some(false) => {
            if let Some(edits) = call.input.get("edits").and_then(Value::as_array) {
                for edit in edits {
                    let op = edit.get("op").and_then(Value::as_str);
                    let is_create =
                        op == Some("create") || (op.is_none() && edit.get("content").is_some());
                    if is_create
                        && let Some(raw) = edit.get("path").and_then(Value::as_str)
                        && let Some(path) = resolve_tool_path(root, raw)
                    {
                        out.push(path);
                    }
                }
            }
        }
        _ => {}
    }
}

/// The files a saved conversation read or wrote whole that are still what it saw. One changed after
/// the last such call ended is left out, so it must be read again before it is replaced. `ends` says
/// when the calls ended; the messages only say when their step was saved, which can be much later.
///
/// Limits: this goes by the file's times, not its content, so a touch counts as a change. So does
/// an edit the conversation itself made with `patch` after its last read of the file.
pub(crate) fn extract_successful_read_paths(
    messages: &[Message],
    ends: &CallEnds,
    root: &Path,
) -> Vec<PathBuf> {
    let mut calls_by_id: HashMap<String, ToolCall> = HashMap::new();
    let mut last_seen: HashMap<PathBuf, u64> = HashMap::new();
    for message in messages {
        for call in message.tool_calls() {
            calls_by_id.insert(call.id.clone(), call);
        }
        for block in &message.blocks {
            if let Block::ToolResult {
                call_id,
                is_error: false,
                ..
            } = block
                && let Some(call) = calls_by_id.get(call_id.as_str())
            {
                // Of the calls with this id, the one this message answers is the last to end
                // before the message was saved. Without one, the file counts as not seen here.
                let Some(ended_ms) = ends.get(call_id.as_str()).and_then(|ends| {
                    ends.iter()
                        .filter(|end| **end <= message.meta.created_ms)
                        .max()
                }) else {
                    continue;
                };
                let mut seen = Vec::new();
                push_seen_paths_for_call(call, root, &mut seen);
                for path in seen {
                    last_seen.insert(path, *ended_ms);
                }
            }
        }
    }
    last_seen
        .into_iter()
        .filter(|(path, seen_ms)| !changed_after(path, *seen_ms))
        .map(|(path, _)| path)
        .collect()
}

/// Whether a file changed after `seen_ms`, in milliseconds since the Unix epoch. A file whose times
/// cannot be read counts as changed. On Unix the change time counts too: moving an older file into
/// place, or restoring one with its old times, leaves the modification time in the past.
fn changed_after(path: &Path, seen_ms: u64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return true;
    };
    let Some(modified_ms) = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_millis())
    else {
        return true;
    };
    #[cfg(unix)]
    let latest_ms = {
        use std::os::unix::fs::MetadataExt;
        let changed_ms =
            i128::from(meta.ctime()) * 1000 + i128::from(meta.ctime_nsec()) / 1_000_000;
        modified_ms.max(u128::try_from(changed_ms).unwrap_or(0))
    };
    #[cfg(not(unix))]
    let latest_ms = modified_ms;
    latest_ms > u128::from(seen_ms)
}

pub(crate) fn collect_tool_call_paths(
    calls: &[ToolCall],
    results: &[Block],
    root: &Path,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (call, block) in calls.iter().zip(results.iter()) {
        if matches!(
            block,
            Block::ToolResult {
                is_error: false,
                ..
            }
        ) {
            push_paths_for_call(call, root, &mut out);
        }
    }
    out
}

pub(crate) fn extract_successful_tool_paths(messages: &[Message], root: &Path) -> Vec<PathBuf> {
    let mut calls_by_id: HashMap<String, ToolCall> = HashMap::new();
    let mut out = Vec::new();
    for message in messages {
        for call in message.tool_calls() {
            calls_by_id.insert(call.id.clone(), call);
        }
        for block in &message.blocks {
            if let Block::ToolResult {
                call_id,
                is_error: false,
                ..
            } = block
                && let Some(call) = calls_by_id.get(call_id.as_str())
            {
                push_paths_for_call(call, root, &mut out);
            }
        }
    }
    out
}

/// The answer to a call whose input is not one JSON object, or None when it is. Nothing runs; the
/// text says what was wrong, with the parser's position when the input did not parse, so the
/// model can send the call again.
pub(crate) fn invalid_input_output(call: &ToolCall) -> Option<ToolOutput> {
    let problem = match &call.input {
        Value::Object(_) => return None,
        Value::String(raw) => match serde_json::from_str::<Value>(raw) {
            Err(error) => format!("was not valid JSON ({error})"),
            Ok(_) => "must be a JSON object".to_string(),
        },
        _ => "must be a JSON object".to_string(),
    };
    let message = format!(
        "the `{}` call's input {problem}, so nothing ran; send the call again with its input as one JSON object",
        call.name
    );
    Some(ToolOutput::error(message).with_data(serde_json::json!({"code": "invalid_tool_input"})))
}

pub(crate) fn gate_blocked(code: &str, message: &str, by: &str) -> ToolOutput {
    ToolOutput::error(message).with_data(serde_json::json!({
        "_recode_gate_denial_v1": {"code": code, "message": message, "by": by}
    }))
}

pub(crate) fn context_warning(
    usage: &recode_core::Usage,
    window: Option<u64>,
    saved: bool,
) -> Option<String> {
    let window = window.filter(|window| *window > 0)?;
    let mut observed = false;
    let mut lower_bound = 0u64;
    for value in [usage.input, usage.cache_read, usage.cache_write]
        .into_iter()
        .flatten()
    {
        observed = true;
        lower_bound = lower_bound.checked_add(value)?;
    }
    if !observed || lower_bound < window - window / 10 {
        return None;
    }
    let next = if saved {
        "After the turn finishes, use `recode compact` to review a summary, then reopen the conversation."
    } else {
        "This conversation is not saved; consider starting a new one with a summary."
    };
    Some(format!(
        "the last request used at least {lower_bound} input tokens; this build lists a {window}-token context window. Nothing shortens the conversation by itself, since `bounce.enabled` is turned off. {next}"
    ))
}

pub(crate) fn unknown_tool_outcome(tool: &str, code: Option<&str>) -> AgentError {
    // Tool names can originate with a model or external server. Only write a valid public name;
    // never include free-form server error text in this diagnostic.
    let tool = if recode_core::tool::valid_tool_name(tool) {
        tool
    } else {
        "unknown"
    };
    let cause = match code {
        Some("mcp_protocol_error") => " (mcp_protocol_error: the server reported a protocol error)",
        Some("mcp_transport_error") => " (mcp_transport_error: the server connection failed)",
        Some("mcp_timeout") => " (mcp_timeout: the call timed out)",
        Some("mcp_cancelled") => " (mcp_cancelled: the call was interrupted)",
        Some("mcp_needs_login") => " (mcp_needs_login: the server needs authentication)",
        Some("mcp_io") => " (mcp_io: an input or output operation failed)",
        Some("mcp_unsupported") => " (mcp_unsupported: the response could not be used)",
        Some("mcp_sensitive_result") => {
            " (mcp_sensitive_result: the result was withheld because it contained a protected value)"
        }
        Some("patch_outcome_unknown") => {
            " (patch_outcome_unknown: some files may already have changed)"
        }
        _ => "",
    };
    AgentError::Session(format!(
        "the tool `{tool}` outcome is unknown{cause}; review the project before you go on"
    ))
}

pub(crate) fn require_known_tool_outcome(
    output: ToolOutput,
    tool: &str,
) -> Result<ToolOutput, AgentError> {
    if output.data.get("outcome_unknown").and_then(Value::as_bool) == Some(true) {
        return Err(unknown_tool_outcome(
            tool,
            output.data.get("error").and_then(Value::as_str),
        ));
    }
    Ok(output)
}

pub(crate) async fn run_tool_worker(
    tool: &str,
    operation: impl FnOnce() -> ToolOutput + Send + 'static,
) -> Result<ToolOutput, AgentError> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| unknown_tool_outcome(tool, None))
}

pub(crate) fn require_clean(value: &Value) -> Result<(), AgentError> {
    if recode_tape::redact::is_clean(value) {
        Ok(())
    } else {
        Err(AgentError::Redaction)
    }
}
