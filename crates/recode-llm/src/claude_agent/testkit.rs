//! Local fake `claude` CLI binary for deterministic unit and integration tests.
//!
//! Never touches the network or the real `~/.claude` directory.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct OwnedTempDir(PathBuf);

impl OwnedTempDir {
    fn new() -> Self {
        let id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("recode-fake-claude-{}-{}", std::process::id(), id));
        fs::create_dir_all(&dir).expect("create FakeClaude tempdir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for OwnedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Configurable scenario for the fake `claude` executable.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FakeScenario {
    pub version: String,
    pub logged_in: bool,
    pub email: Option<String>,
    pub subscription_type: Option<String>,
    /// Models advertised in the `initialize` response.
    pub models: Vec<Value>,
    /// Text returned on a plain text turn.
    pub reply_text: String,
    /// How long a text turn waits after `reply_text`, before its end.
    pub pause_secs: f64,
    /// Optional thinking text emitted before `reply_text`.
    pub thinking_text: Option<String>,
    /// Model id reported inside `message_start` / `assistant` messages.
    pub reported_model: String,
    /// Extra usage counters on each message_start, usually cache reads and writes.
    #[serde(default)]
    pub start_usage: Option<Value>,
    /// Optional tool sequence for the first assistant reply before answering with `reply_text`.
    /// Each item is `(wire_tool_name, tool_call_id, input_json)`.
    pub tool_calls: Vec<(String, String, Value)>,
    /// Optional unoffered tool call emitted before the real response (to verify ignoring it).
    pub unoffered_tool: Option<(String, String, Value)>,
    /// Optional error simulation: `"rate_limit"`, `"auth"`, `"server_500"`, and, after a partial
    /// reply has streamed, `"invalid_after_text"` (HTTP 400), `"overloaded_after_text"` (529) and
    /// `"plan_limit_after_text"` (a plan limit, 429), and `"refusal_after_text"` (the model's
    /// safeguards declined, reported as Claude Code reports it).
    ///
    /// The rest is what `claude` 2.1.358 said on 2027-01-01 when its connection dropped in the middle of a reply:
    /// `"cut_for_good"`, where it gives up after asking again, and `"cut_once"`, where asking again gets `reply_text`.
    /// With `"cut_after_text"`, `"cut_in_text"` and `"cut_in_a_call"` it had told one block whole (a text, a thought, a
    /// text), and asks the model to go on after it, which gets `reply_text`. With `"cut_again"` the connection drops once
    /// more before that.
    pub error_mode: Option<String>,
    /// A file removed before `initialize` is answered: what a person does who disconnects the plan
    /// while its program is being asked.
    pub removes: Option<PathBuf>,
}

/// What `claude` 2.1.358 named on 2026-12-30: value, the model behind it, and its name for people.
const MODELS_OF_DECEMBER: [(&str, &str, &str); 15] = [
    ("default", "claude-opus-5-6", "Default (recommended)"),
    ("opus", "claude-opus-5-6", "Opus 5.6"),
    ("fable", "claude-fable-5-2", "Fable 5.2"),
    ("sonnet", "claude-sonnet-5-6", "Sonnet 5.6"),
    ("haiku", "claude-haiku-5-5", "Haiku 5.5"),
    ("claude-opus-5-5", "claude-opus-5-5", "Opus 5.5"),
    ("claude-sonnet-5-5", "claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-fable-5-1", "claude-fable-5-1", "Fable 5.1"),
    (
        "claude-haiku-4-5-20251001",
        "claude-haiku-4-5-20251001",
        "Haiku 4.5",
    ),
    ("claude-sonnet-5", "claude-sonnet-5", "Sonnet 5"),
    ("claude-opus-5", "claude-opus-5", "Opus 5"),
    ("claude-fable-5", "claude-fable-5", "Fable 5"),
    ("claude-opus-4-8", "claude-opus-4-8", "Opus 4.8"),
    ("claude-opus-4-7", "claude-opus-4-7", "Opus 4.7"),
    ("claude-opus-4-6", "claude-opus-4-6", "Opus 4.6"),
];

impl FakeScenario {
    /// A program that was updated since: 2.1.358, with the models it named on 2026-12-30.
    pub fn updated() -> Self {
        let model = |(value, resolved, name): &(&str, &str, &str)| json!({ "value": value, "resolvedModel": resolved, "displayName": name });
        Self {
            version: "2.1.358".to_string(),
            models: MODELS_OF_DECEMBER.iter().map(model).collect(),
            ..Self::default()
        }
    }
}

impl Default for FakeScenario {
    fn default() -> Self {
        Self {
            version: "2.1.333".to_string(),
            logged_in: true,
            email: Some("person@example.com".to_string()),
            subscription_type: Some("Claude Max".to_string()),
            models: vec![
                json!({
                    "value": "default",
                    "resolvedModel": "claude-opus-5-5",
                    "displayName": "Default (recommended)",
                    "description": "Opus 5.5",
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                }),
                json!({
                    "value": "opus",
                    "resolvedModel": "claude-opus-5-5",
                    "displayName": "Opus 5.5",
                    "description": "Opus 5.5",
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                }),
                json!({
                    "value": "sonnet",
                    "resolvedModel": "claude-sonnet-5-5",
                    "displayName": "Sonnet 5.5",
                    "description": "Sonnet 5.5",
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                }),
                json!({
                    "value": "haiku",
                    "resolvedModel": "claude-haiku-5-5",
                    "displayName": "Haiku 5.5",
                    "description": "Haiku 5.5",
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                }),
            ],
            reply_text: "COPPER-OTTER".to_string(),
            pause_secs: 0.0,
            thinking_text: None,
            reported_model: "claude-sonnet-5-5".to_string(),
            start_usage: None,
            tool_calls: Vec::new(),
            unoffered_tool: None,
            error_mode: None,
            removes: None,
        }
    }
}

/// Recorded invocation written by the fake `claude` script.
#[derive(Clone, Debug, Deserialize)]
pub struct RecordedRun {
    pub args: Vec<String>,
    pub env: serde_json::Map<String, Value>,
    pub stdin_messages: Vec<Value>,
}

/// Manages a temporary executable fake `claude` binary and its scenario/recording files.
pub struct FakeClaude {
    _dir: OwnedTempDir,
    bin_path: PathBuf,
    config_path: PathBuf,
    records_dir: PathBuf,
}

impl FakeClaude {
    /// Create a new fake `claude` binary in a temporary directory with `scenario`.
    pub fn new(scenario: FakeScenario) -> Self {
        let dir = OwnedTempDir::new();
        let bin_path = dir.path().join("claude");
        let config_path = dir.path().join("scenario.json");
        let records_dir = dir.path().join("records");
        fs::create_dir_all(&records_dir).expect("create FakeClaude records dir");

        let script = format!(
            r#"#!/usr/bin/env python3
import json
import os
import sys
import time

CONFIG_PATH = {config_path:?}
RECORDS_DIR = {records_dir:?}

with open(CONFIG_PATH, "r", encoding="utf-8") as f:
    cfg = json.load(f)

recorded_msgs = []
record_file = os.path.join(RECORDS_DIR, f"run_{{os.getpid()}}.json")

def save_record():
    entry = {{
        "args": sys.argv[1:],
        "env": {{k: v for k, v in os.environ.items() if k.startswith("CLAUDE_") or k in ("DISABLE_AUTO_COMPACT", "ENABLE_TOOL_SEARCH", "MAX_MCP_OUTPUT_TOKENS", "MCP_TOOL_TIMEOUT")}},
        "stdin_messages": recorded_msgs,
    }}
    tmp = record_file + ".tmp"
    with open(tmp, "w", encoding="utf-8") as rf:
        json.dump(entry, rf)
    os.replace(tmp, record_file)

def emit(obj):
    event = obj.get("event", {{}})
    if event.get("type") == "message_start" and cfg.get("start_usage"):
        event["message"]["usage"].update(cfg["start_usage"])
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def read_msg():
    line = sys.stdin.readline()
    if not line:
        return None
    msg = json.loads(line)
    recorded_msgs.append(msg)
    save_record()
    return msg

def build_account():
    if not cfg.get("logged_in", True):
        return {{"tokenSource": "none", "apiKeySource": "none"}}
    acct = {{"apiProvider": "firstParty"}}
    if cfg.get("email"):
        acct["email"] = cfg["email"]
    if cfg.get("subscription_type"):
        acct["subscriptionType"] = cfg["subscription_type"]
    return acct

def send_text_turn(text, thinking, model):
    msg_id = "msg_fake_text"
    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_start", "message": {{"id": msg_id, "model": model, "usage": {{"input_tokens": 12, "output_tokens": 1}}}}}}}})
    idx = 0
    content = []
    if thinking:
        emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_start", "index": idx, "content_block": {{"type": "thinking", "thinking": ""}}}}}})
        emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_delta", "index": idx, "delta": {{"type": "thinking_delta", "thinking": thinking}}}}}})
        emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_stop", "index": idx}}}})
        content.append({{"type": "thinking", "thinking": thinking}})
        idx += 1
    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_start", "index": idx, "content_block": {{"type": "text", "text": ""}}}}}})
    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_delta", "index": idx, "delta": {{"type": "text_delta", "text": text}}}}}})
    time.sleep(cfg["pause_secs"])
    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_stop", "index": idx}}}})
    content.append({{"type": "text", "text": text}})
    emit({{"type": "assistant", "parent_tool_use_id": None, "message": {{"id": msg_id, "model": model, "role": "assistant", "content": content, "usage": {{"input_tokens": 12, "output_tokens": 7}}}}}})
    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_delta", "delta": {{"stop_reason": "end_turn"}}, "usage": {{"input_tokens": 12, "output_tokens": 7}}}}}})
    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_stop"}}}})
    emit({{"type": "result", "subtype": "success", "is_error": False, "stop_reason": "end_turn", "num_turns": 1, "result": text, "usage": {{"input_tokens": 12, "output_tokens": 7}}}})

def main():
    turn_count = 0
    while True:
        msg = read_msg()
        if msg is None:
            break
        save_record()
        if msg.get("type") == "control_request":
            req_id = msg.get("request_id")
            subtype = msg.get("request", {{}}).get("subtype")
            if subtype == "initialize":
                if cfg.get("removes"):
                    os.remove(cfg["removes"])
                emit({{
                    "type": "control_response",
                    "response": {{
                        "subtype": "success",
                        "request_id": req_id,
                        "response": {{
                            "claude_code_version": cfg["version"],
                            "account": build_account(),
                            "models": cfg.get("models", []),
                        }}
                    }}
                }})
            elif subtype == "interrupt":
                emit({{
                    "type": "control_response",
                    "response": {{"subtype": "success", "request_id": req_id, "response": {{}}}}
                }})
            continue

        if msg.get("type") == "user":
            turn_count += 1
            err_mode = cfg.get("error_mode")
            if err_mode == "rate_limit":
                emit({{"type": "rate_limit_event", "rate_limit_info": {{"status": "rejected", "rateLimitType": "five_hour", "resetsAt": 1800000000}}}})
                emit({{"type": "assistant", "parent_tool_use_id": None, "error": "rate_limit", "message": {{"id": "msg_err", "model": cfg["reported_model"], "content": []}}}})
                emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": 429, "result": "You've hit your limit"}})
                continue
            if err_mode == "auth":
                emit({{"type": "assistant", "parent_tool_use_id": None, "error": "authentication_failed", "message": {{"id": "msg_err", "model": cfg["reported_model"], "content": []}}}})
                emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": 401, "result": "Please run /login"}})
                continue
            if err_mode in ("invalid_after_text", "overloaded_after_text", "plan_limit_after_text", "refusal_after_text"):
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_start", "message": {{"id": "msg_p", "model": cfg["reported_model"], "usage": {{"input_tokens": 12, "output_tokens": 1}}}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_start", "index": 0, "content_block": {{"type": "text", "text": ""}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_delta", "index": 0, "delta": {{"type": "text_delta", "text": "PARTIAL-REPLY"}}}}}})
                if err_mode == "invalid_after_text":
                    emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": 400, "result": "prompt is too long"}})
                elif err_mode == "refusal_after_text":
                    emit({{"type": "assistant", "parent_tool_use_id": None, "error": "invalid_request", "message": {{"id": "msg_refused", "model": "<synthetic>", "role": "assistant", "stop_reason": "refusal", "stop_details": {{"type": "refusal", "category": "cyber", "explanation": "This request triggered restrictions on violative cyber content."}}, "content": [{{"type": "text", "text": "API Error: the safeguards flagged this session"}}]}}}})
                    emit({{"type": "result", "subtype": "success", "is_error": True, "result": "API Error: the safeguards flagged this session"}})
                elif err_mode == "overloaded_after_text":
                    emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": 529, "result": "Overloaded"}})
                else:
                    emit({{"type": "assistant", "parent_tool_use_id": None, "error": "rate_limit", "message": {{"id": "msg_err", "model": cfg["reported_model"], "content": []}}}})
                    emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": 429, "result": "You've hit your limit"}})
                continue
            stream = lambda event: emit({{"type": "stream_event", "parent_tool_use_id": None, "event": event}})
            if err_mode and err_mode.startswith("cut_"):
                stream({{"type": "message_start", "message": {{"id": "msg_p", "model": cfg["reported_model"], "usage": {{"input_tokens": 12, "output_tokens": 1}}}}}})
            if err_mode in ("cut_after_text", "cut_in_text", "cut_in_a_call", "cut_again"):
                kind = "thinking" if err_mode == "cut_in_text" else "text"
                stream({{"type": "content_block_start", "index": 0, "content_block": {{"type": kind, kind: ""}}}})
                stream({{"type": "content_block_delta", "index": 0, "delta": {{"type": kind + "_delta", kind: "Looking."}}}})
                emit({{"type": "assistant", "parent_tool_use_id": None, "message": {{"id": "msg_p", "model": cfg["reported_model"], "role": "assistant", "stop_reason": None, "content": [{{"type": kind, kind: "Looking."}}], "usage": {{"input_tokens": 12, "output_tokens": 1}}}}}})
                stream({{"type": "content_block_stop", "index": 0}})
                if err_mode == "cut_in_text":
                    stream({{"type": "content_block_start", "index": 1, "content_block": {{"type": "text", "text": ""}}}})
                    stream({{"type": "content_block_delta", "index": 1, "delta": {{"type": "text_delta", "text": "PARTIAL"}}}})
                if err_mode == "cut_in_a_call":
                    stream({{"type": "content_block_start", "index": 1, "content_block": {{"type": "tool_use", "id": "toolu_cut", "name": "mcp__recode__lookup", "input": {{}}}}}})
                    stream({{"type": "content_block_delta", "index": 1, "delta": {{"type": "input_json_delta", "partial_json": "{{}}"}}}})
                stream({{"type": "message_stop"}})
                emit({{"type": "user", "isSynthetic": True, "parent_tool_use_id": None, "message": {{"role": "user", "content": [{{"type": "text", "text": "Your response above was cut off mid-stream. Resume directly from where it stops."}}]}}}})
                if err_mode == "cut_again":
                    stream({{"type": "message_start", "message": {{"id": "msg_q", "model": cfg["reported_model"]}}}})
                    stream({{"type": "content_block_start", "index": 0, "content_block": {{"type": "text", "text": ""}}}})
                    stream({{"type": "content_block_delta", "index": 0, "delta": {{"type": "text_delta", "text": "PARTIAL"}}}})
                    stream({{"type": "message_stop"}})
                send_text_turn(cfg["reply_text"], cfg.get("thinking_text"), cfg["reported_model"])
                continue
            if err_mode in ("cut_for_good", "cut_once"):
                stream({{"type": "content_block_start", "index": 0, "content_block": {{"type": "text", "text": ""}}}})
                for piece in ("PARTIAL-", "REPLY"):
                    stream({{"type": "content_block_delta", "index": 0, "delta": {{"type": "text_delta", "text": piece}}}})
                stream({{"type": "content_block_stop", "index": 0}})
                stream({{"type": "message_stop"}})
                emit({{"type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 10, "retry_delay_ms": 1, "error_status": None, "error": "unknown"}})
                if err_mode == "cut_once":
                    send_text_turn(cfg["reply_text"], cfg.get("thinking_text"), cfg["reported_model"])
                    continue
                emit({{"type": "assistant", "parent_tool_use_id": None, "message": {{"id": "msg_cut_msg_p", "model": cfg["reported_model"], "role": "assistant", "stop_reason": None, "content": [{{"type": "text", "text": "PARTIAL-REPLY", "citations": None}}], "usage": {{"input_tokens": 12, "output_tokens": 1}}}}}})
                lost = "API Error: Connection dropped (ECONNRESET). Check your network, then try again."
                emit({{"type": "assistant", "parent_tool_use_id": None, "error": "server_error", "message": {{"id": "msg_lost", "model": "<synthetic>", "role": "assistant", "content": [{{"type": "text", "text": lost}}]}}}})
                emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": None, "api_error": "connection_failed", "num_turns": 1, "result": lost, "usage": {{"input_tokens": 12, "output_tokens": 1}}}})
                continue
            if err_mode == "server_500":
                emit({{"type": "result", "subtype": "success", "is_error": True, "api_error_status": 500, "result": "Internal server error"}})
                continue

            model = cfg["reported_model"]
            unoffered = cfg.get("unoffered_tool")
            if unoffered and turn_count == 1:
                u_name, u_id, u_input = unoffered
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_start", "message": {{"id": "msg_u", "model": model, "usage": {{"input_tokens": 5, "output_tokens": 2}}}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_start", "index": 0, "content_block": {{"type": "tool_use", "id": u_id, "name": u_name, "input": {{}}}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_delta", "index": 0, "delta": {{"type": "input_json_delta", "partial_json": json.dumps(u_input)}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_stop", "index": 0}}}})
                emit({{"type": "assistant", "parent_tool_use_id": None, "message": {{"id": "msg_u", "model": model, "role": "assistant", "content": [{{"type": "tool_use", "id": u_id, "name": u_name, "input": u_input}}]}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_delta", "delta": {{"stop_reason": "tool_use"}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_stop"}}}})
                send_text_turn(cfg["reply_text"], cfg.get("thinking_text"), model)
                continue

            tool_calls = cfg.get("tool_calls") or []
            if tool_calls and turn_count == 1:
                msg_id = "msg_tools_1"
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_start", "message": {{"id": msg_id, "model": model, "usage": {{"input_tokens": 10, "output_tokens": 4}}}}}}}})
                for idx, (wname, cid, cinp) in enumerate(tool_calls):
                    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_start", "index": idx, "content_block": {{"type": "tool_use", "id": cid, "name": wname, "input": {{}}}}}}}})
                    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_delta", "index": idx, "delta": {{"type": "input_json_delta", "partial_json": json.dumps(cinp)}}}}}})
                    tool_block = {{"type": "tool_use", "id": cid, "name": wname, "input": cinp}}
                    emit({{"type": "assistant", "parent_tool_use_id": None, "message": {{"id": msg_id, "model": model, "role": "assistant", "content": [tool_block], "usage": {{"input_tokens": 10, "output_tokens": 8}}}}}})
                    emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "content_block_stop", "index": idx}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_delta", "delta": {{"stop_reason": "tool_use"}}, "usage": {{"input_tokens": 10, "output_tokens": 8}}}}}})
                emit({{"type": "stream_event", "parent_tool_use_id": None, "event": {{"type": "message_stop"}}}})

                tool_outputs = []
                for idx, (wname, cid, cinp) in enumerate(tool_calls):
                    short = wname.replace("mcp__recode__", "", 1)
                    creq_id = f"mcp_req_{{idx}}"
                    emit({{
                        "type": "control_request",
                        "request_id": creq_id,
                        "request": {{
                            "subtype": "mcp_message",
                            "server_name": "recode",
                            "message": {{
                                "jsonrpc": "2.0",
                                "id": idx + 1,
                                "method": "tools/call",
                                "params": {{
                                    "name": short,
                                    "arguments": cinp,
                                    "_meta": {{"claudecode/toolUseId": cid}}
                                }}
                            }}
                        }}
                    }})
                    while True:
                        resp = read_msg()
                        if resp is None:
                            save_record()
                            return
                        if resp.get("type") == "control_response" and resp.get("response", {{}}).get("request_id") == creq_id:
                            mcp_res = resp["response"]["response"]["mcp_response"]["result"]
                            texts = [c.get("text", "") for c in mcp_res.get("content", []) if c.get("type") == "text"]
                            tool_outputs.append(" ".join(texts))
                            break
                final_text = f"{{cfg['reply_text']}} | tools={{','.join(tool_outputs)}}"
                send_text_turn(final_text, cfg.get("thinking_text"), model)
                continue

            send_text_turn(cfg["reply_text"], cfg.get("thinking_text"), model)

    save_record()

if __name__ == "__main__":
    try:
        main()
    except BrokenPipeError:
        save_record()
"#,
            config_path = config_path.display().to_string(),
            records_dir = records_dir.display().to_string(),
        );

        fs::write(&bin_path, script).expect("write FakeClaude script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755))
                .expect("chmod FakeClaude script");
        }

        let fake = Self {
            _dir: dir,
            bin_path,
            config_path,
            records_dir,
        };
        fake.set_scenario(scenario);
        fake
    }

    pub fn set_scenario(&self, scenario: FakeScenario) {
        let json = serde_json::to_string_pretty(&scenario).expect("serialize FakeScenario");
        fs::write(&self.config_path, json).expect("write FakeScenario");
    }

    pub fn path(&self) -> &Path {
        &self.bin_path
    }

    pub fn recorded_runs(&self) -> Vec<RecordedRun> {
        let Ok(entries) = fs::read_dir(&self.records_dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        paths.sort();
        paths
            .into_iter()
            .filter_map(|p| fs::read_to_string(p).ok())
            .filter_map(|text| serde_json::from_str::<RecordedRun>(&text).ok())
            .collect()
    }
}
