//! Built-in read-only "Bitter-Lesson" memory tools (`recall_search` and `recall_read`).
//!
//! Lets the agent search deterministic secret-redacted `.md` transcripts using fast native
//! Rust regex and fetch exact verbatim turns by `take_id` + `seq` range from `recode.db`,
//! working cleanly inside the Seatbelt sandbox with zero LLM summarization loss.

use crate::{Agent, AgentError, clean_text};
use recode_core::{
    Block, CancellationToken, Effect, MessageKind, Part, Role, TakeId, ToolCall, ToolOutput,
    ToolSpec,
};
use recode_store::{QueryClock, ReelPage, ReelQuery, Store};
use recode_tape::memory::search_memory;
use recode_tape::redact::{redact, redact_string};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const MAX_QUERY_BYTES: usize = 512;
const DEFAULT_SEARCH_LIMIT: usize = 12;
const MAX_SEARCH_LIMIT: usize = 25;
const DEFAULT_READ_LIMIT: usize = 10;
const MAX_READ_LIMIT: usize = 20;
const MAX_READ_BYTES: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallSearchInput {
    query: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    regex: bool,
    #[serde(default = "default_search_limit")]
    limit: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallReadInput {
    take: String,
    #[serde(default = "default_start_seq")]
    start_seq: u64,
    #[serde(default)]
    end_seq: Option<u64>,
    #[serde(default = "default_read_limit")]
    limit: usize,
}

fn default_search_limit() -> usize {
    DEFAULT_SEARCH_LIMIT
}

fn default_start_seq() -> u64 {
    1
}

fn default_read_limit() -> usize {
    DEFAULT_READ_LIMIT
}

pub(crate) fn search_spec() -> ToolSpec {
    ToolSpec::builtin(
        "recall_search",
        "Fast regex/substring search over never-deleted local conversation transcripts (Bitter-Lesson memory). Returns secret-redacted snippets with exact `take_id` and `seq` pointers so you can call `recall_read` to inspect original details verbatim. Set `scope=\"all\"` to search across all workspaces, or leave default `\"project\"` for the current repo.",
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "minLength": 1, "maxLength": 512, "description": "Substring or regex pattern to match in past conversation logs" },
                "scope": { "type": "string", "enum": ["project", "all"], "description": "Search current workspace memory (`project`, default) or all workspaces (`all`)" },
                "regex": { "type": "boolean", "description": "Interpret `query` as a regex instead of literal substring (default false)" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 25 }
            },
            "required": ["query"],
            "additionalProperties": false
        }),
        Effect::ReadOnly,
    )
}

pub(crate) fn read_spec() -> ToolSpec {
    ToolSpec::builtin(
        "recall_read",
        "Read exact verbatim turns (secret-redacted) from a saved conversation in `recode.db` by `take` ID and message sequence range (`start_seq`..=`end_seq`). Use pointers returned by `recall_search` or a compaction chapter card to retrieve exact file paths, error messages, tool outputs, or prior decisions.",
        json!({
            "type": "object",
            "properties": {
                "take": { "type": "string", "minLength": 29, "maxLength": 29, "description": "Full 29-character take ID (e.g. tk_...)" },
                "start_seq": { "type": "integer", "minimum": 1, "maximum": i64::MAX, "description": "First message sequence number to read (default 1)" },
                "end_seq": { "type": "integer", "minimum": 1, "maximum": i64::MAX, "description": "Optional inclusive ending sequence number" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum turns to return (default 10, max 20)" }
            },
            "required": ["take"],
            "additionalProperties": false
        }),
        Effect::ReadOnly,
    )
}

fn run_search_sync(
    memory_dir: Option<&Path>,
    store: Option<&Store>,
    project_root: &str,
    input: &RecallSearchInput,
) -> Result<Value, String> {
    let scope_project = match input.scope.as_deref() {
        Some("all") => None,
        None | Some("project") => Some(project_root),
        Some(_) => return Err("`scope` must be `\"project\"` or `\"all\"`".into()),
    };
    let mut hits = if let Some(dir) = memory_dir {
        search_memory(dir, &input.query, scope_project, input.regex, input.limit)?
    } else {
        Vec::new()
    };

    // If memory directory has no hits yet (e.g. before backfill), fall back to FTS5 reel search cleanly.
    if hits.is_empty()
        && let Some(db) = store
        && let Ok(parsed) = ReelQuery::parse(&input.query, QueryClock::utc(0))
    {
        let page = ReelPage::first(u32::try_from(input.limit.min(10)).unwrap_or(10));
        if let Ok(entries) = db.reel(&parsed, &page) {
            for entry in entries {
                if let Some(proj) = scope_project
                    && entry.take.project_root != proj
                    && entry.take.cwd != proj
                {
                    continue;
                }
                let snippet = entry
                    .snippet
                    .as_ref()
                    .map(|s| s.text.as_str())
                    .or(entry.take.title.as_deref())
                    .map(|s| redact_string(s).0)
                    .unwrap_or_default();
                let snippet_seq = entry.snippet.as_ref().and_then(|s| s.seq);
                hits.push(recode_tape::memory::MemoryMatch {
                    file: "recode.db".to_string(),
                    line: 1,
                    take_id: Some(entry.take.id.to_string()),
                    seq: snippet_seq,
                    snippet,
                });
            }
        }
    }

    Ok(json!({
        "format": "recode-recall-search@v1",
        "scope": if scope_project.is_some() { "project" } else { "all" },
        "count": hits.len(),
        "matches": hits,
    }))
}

fn format_turn_value(seq: u64, msg: &recode_core::Message) -> Option<Value> {
    if matches!(msg.meta.kind, MessageKind::Harness) {
        return None;
    }
    let mut blocks = Vec::new();
    for block in &msg.blocks {
        match block {
            Block::Text { text } => {
                blocks.push(json!({ "type": "text", "text": redact_string(text).0 }));
            }
            Block::Thinking { text } if !text.is_empty() => {
                blocks.push(json!({ "type": "thinking", "text": redact_string(text).0 }));
            }
            Block::ToolCall { id, name, input } => {
                blocks.push(json!({
                    "type": "tool_call",
                    "id": redact_string(id).0,
                    "name": redact_string(name).0,
                    "input": redact(input).0,
                }));
            }
            Block::ToolResult {
                call_id,
                is_error,
                parts,
            } => {
                let mut texts = Vec::new();
                for part in parts {
                    match part {
                        Part::Text { text } => texts.push(redact_string(text).0),
                        Part::Image { .. } => texts.push("[image omitted]".to_string()),
                    }
                }
                blocks.push(json!({
                    "type": "tool_result",
                    "call_id": redact_string(call_id).0,
                    "is_error": is_error,
                    "text": texts.join("\n"),
                }));
            }
            _ => {}
        }
    }
    let role = match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::System => "system",
    };
    Some(json!({
        "seq": seq,
        "role": role,
        "kind": msg.meta.kind,
        "created_ms": msg.meta.created_ms,
        "blocks": blocks,
    }))
}

fn run_read_sync(store: &Store, input: &RecallReadInput) -> Result<Value, String> {
    let take_id = TakeId::parse(&input.take)
        .map_err(|_| "invalid take ID; provide a full 29-character take ID".to_string())?;
    let all = store
        .messages(&take_id)
        .map_err(|err| format!("could not load take `{take_id}`: {err}"))?;

    let mut turns = Vec::new();
    let mut total_bytes = 0usize;
    let mut last_returned_seq = None;
    let mut truncated_by_bytes = false;

    for stored in all {
        if stored.seq < input.start_seq {
            continue;
        }
        if let Some(end) = input.end_seq
            && stored.seq > end
        {
            break;
        }
        let Some(turn) = format_turn_value(stored.seq, &stored.message) else {
            continue;
        };
        let encoded_len = turn.to_string().len();
        if !turns.is_empty() && total_bytes + encoded_len > MAX_READ_BYTES {
            truncated_by_bytes = true;
            break;
        }
        total_bytes += encoded_len;
        last_returned_seq = Some(stored.seq);
        turns.push(turn);
        if turns.len() >= input.limit {
            break;
        }
    }

    Ok(json!({
        "format": "recode-recall-read@v1",
        "take": take_id.to_string(),
        "returned": turns.len(),
        "last_seq": last_returned_seq,
        "truncated_by_bytes": truncated_by_bytes,
        "turns": turns,
    }))
}

impl Agent {
    pub(crate) async fn handle_recall_tool(
        &self,
        call: &ToolCall,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(AgentError::Stop("recall cancelled".into()));
        }
        let store: Option<Arc<Store>> = self
            .session
            .as_ref()
            .map(|s| s.store.clone())
            .or_else(|| self.history_store.clone());

        match call.name.as_str() {
            "recall_search" => {
                let Ok(input) = serde_json::from_value::<RecallSearchInput>(call.input.clone())
                else {
                    return Ok(ToolOutput::error("invalid recall_search arguments"));
                };
                if input.query.trim().is_empty()
                    || input.query.len() > MAX_QUERY_BYTES
                    || !(1..=MAX_SEARCH_LIMIT).contains(&input.limit)
                {
                    return Ok(ToolOutput::error(
                        "recall_search requires a non-empty query (<=512 bytes) and limit 1..=25",
                    ));
                }
                let mem_dir = self.memory_dir.clone();
                let root = self.root.to_string_lossy().into_owned();
                let res = tokio::task::spawn_blocking(move || {
                    run_search_sync(mem_dir.as_deref(), store.as_deref(), &root, &input)
                })
                .await
                .map_err(|_| AgentError::Session("recall_search worker panicked".into()))?;
                match res {
                    Ok(val) => Ok(ToolOutput::ok(clean_text(&val.to_string())?)),
                    Err(msg) => Ok(ToolOutput::error(msg)),
                }
            }
            "recall_read" => {
                let Ok(input) = serde_json::from_value::<RecallReadInput>(call.input.clone())
                else {
                    return Ok(ToolOutput::error("invalid recall_read arguments"));
                };
                if input.take.len() != 29
                    || input.start_seq == 0
                    || !(1..=MAX_READ_LIMIT).contains(&input.limit)
                {
                    return Ok(ToolOutput::error(
                        "recall_read requires a 29-char take ID, start_seq >= 1, and limit 1..=20",
                    ));
                }
                let Some(db) = store else {
                    return Ok(ToolOutput::error(
                        "no persistent store is attached to this session for recall_read",
                    ));
                };
                let res = tokio::task::spawn_blocking(move || run_read_sync(&db, &input))
                    .await
                    .map_err(|_| AgentError::Session("recall_read worker panicked".into()))?;
                match res {
                    Ok(val) => Ok(ToolOutput::ok(clean_text(&val.to_string())?)),
                    Err(msg) => Ok(ToolOutput::error(msg)),
                }
            }
            _ => Ok(ToolOutput::error("unknown recall tool")),
        }
    }
}
