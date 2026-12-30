//! Local fake `gemini` CLI binary and fake `.gemini/` metadata home for deterministic unit
//! and integration tests. Never touches the network or the real `~/.gemini` directory.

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
            std::env::temp_dir().join(format!("recode-fake-gemini-{}-{}", std::process::id(), id));
        fs::create_dir_all(&dir).expect("create FakeGemini tempdir");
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

/// Configurable scenario for the fake `gemini` executable.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FakeScenario {
    pub version: String,
    pub logged_in: bool,
    pub email: Option<String>,
    pub auth_type: Option<String>,
    pub session_id: String,
    pub reported_model: String,
    pub reply_text: String,
    /// Optional tool calls for the first turn before replying: `(tool_name, arguments_json)`.
    pub tool_calls: Vec<(String, Value)>,
    /// Optional error simulation: `"rate_limit"`, `"auth"`, `"server_500"`, and, after a partial
    /// reply has streamed, `"quota_after_text"` (a 429 error event) and `"eof_quota_after_text"`
    /// (the process exits with a 429 on stderr).
    pub error_mode: Option<String>,
    /// A file removed before the program says its version: what a person does who disconnects the
    /// plan while its program is being asked.
    pub removes: Option<PathBuf>,
}

impl Default for FakeScenario {
    fn default() -> Self {
        Self {
            version: "0.22.0".to_string(),
            logged_in: true,
            email: Some("person@gmail.com".to_string()),
            auth_type: Some("oauth-personal".to_string()),
            session_id: "gem-sess-1".to_string(),
            reported_model: "gemini-4-neon".to_string(),
            reply_text: "COPPER-OTTER".to_string(),
            tool_calls: Vec::new(),
            error_mode: None,
            removes: None,
        }
    }
}

/// Recorded invocation written by the fake `gemini` script.
#[derive(Clone, Debug, Deserialize)]
pub struct RecordedRun {
    pub args: Vec<String>,
    pub env: serde_json::Map<String, Value>,
    pub stdin_text: String,
    pub system_settings: Option<Value>,
}

/// Manages a temporary executable fake `gemini` binary and fake `GEMINI_CLI_HOME`.
pub struct FakeGemini {
    _dir: OwnedTempDir,
    bin_path: PathBuf,
    gemini_home: PathBuf,
    config_path: PathBuf,
    records_dir: PathBuf,
}

impl FakeGemini {
    /// Create a new fake `gemini` binary and fake config home in a temp directory.
    pub fn new(scenario: FakeScenario) -> Self {
        let dir = OwnedTempDir::new();
        let bin_path = dir.path().join("gemini");
        let gemini_home = dir.path().join("gemini_home");
        let dot_gemini = gemini_home.join(".gemini");
        let config_path = dir.path().join("scenario.json");
        let records_dir = dir.path().join("records");
        fs::create_dir_all(&dot_gemini).expect("create FakeGemini .gemini dir");
        fs::create_dir_all(&records_dir).expect("create FakeGemini records dir");

        let script = format!(
            r#"#!/usr/bin/env python3
import json
import os
import sys
import time
import urllib.request

CONFIG_PATH = {config_path:?}
RECORDS_DIR = {records_dir:?}

with open(CONFIG_PATH, "r", encoding="utf-8") as f:
    cfg = json.load(f)

if "--version" in sys.argv[1:] or "-v" in sys.argv[1:]:
    if cfg.get("removes"):
        os.remove(cfg["removes"])
    sys.stdout.write(cfg["version"] + "\n")
    sys.stdout.flush()
    sys.exit(0)

stdin_text = sys.stdin.read()

sys_settings = None
sys_settings_path = os.environ.get("GEMINI_CLI_SYSTEM_SETTINGS_PATH")
if sys_settings_path and os.path.isfile(sys_settings_path):
    with open(sys_settings_path, "r", encoding="utf-8") as sf:
        sys_settings = json.load(sf)

record_file = os.path.join(RECORDS_DIR, f"run_{{os.getpid()}}_{{abs(hash(stdin_text)) % 10000}}.json")
entry = {{
    "args": sys.argv[1:],
    "env": {{
        k: v for k, v in os.environ.items()
        if k.startswith("GEMINI_") or k in ("GOOGLE_API_KEY", "NO_COLOR", "CI")
    }},
    "stdin_text": stdin_text,
    "system_settings": sys_settings,
}}
with open(record_file, "w", encoding="utf-8") as rf:
    json.dump(entry, rf)

def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def mcp_post(url, token, payload):
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=data,
        method="POST",
        headers={{
            "Content-Type": "application/json",
            "Authorization": f"Bearer {{token}}",
        }},
    )
    with urllib.request.urlopen(req, timeout=20) as resp:
        raw = resp.read().decode("utf-8")
        return json.loads(raw) if raw.strip() else {{}}

model = cfg["reported_model"]
sid = cfg["session_id"]
emit({{
    "type": "init",
    "session_id": sid,
    "model": model,
    "timestamp": "2026-12-07T18:00:00Z"
}})

err_mode = cfg.get("error_mode")
if err_mode == "rate_limit":
    emit({{
        "type": "error",
        "code": 429,
        "message": "API error: 429 - Resource exhausted",
        "timestamp": "2026-12-07T18:00:01Z"
    }})
    emit({{
        "type": "result",
        "status": "error",
        "code": 429,
        "message": "API error: 429 - Resource exhausted"
    }})
    sys.exit(1)

if err_mode == "auth":
    emit({{
        "type": "error",
        "code": 401,
        "message": "Authentication required: run `gemini` to Login with Google",
        "timestamp": "2026-12-07T18:00:01Z"
    }})
    sys.exit(1)

if err_mode in ("quota_after_text", "eof_quota_after_text"):
    emit({{
        "type": "message",
        "role": "assistant",
        "content": "PARTIAL-REPLY",
        "delta": True,
        "timestamp": "2026-12-07T18:00:01Z"
    }})
    if err_mode == "quota_after_text":
        emit({{
            "type": "error",
            "code": 429,
            "message": "API error: 429 - Resource exhausted",
            "timestamp": "2026-12-07T18:00:02Z"
        }})
    else:
        sys.stderr.write("API error: 429 - Resource exhausted\n")
        sys.stderr.flush()
        # Let the provider read stderr before stdout ends.
        time.sleep(0.3)
    sys.exit(1)

if err_mode == "server_500":
    emit({{
        "type": "error",
        "code": 500,
        "message": "Internal server error",
        "timestamp": "2026-12-07T18:00:01Z"
    }})
    sys.exit(1)

tool_calls = cfg.get("tool_calls") or []
is_resume = "--resume" in sys.argv[1:]
final_text = cfg["reply_text"]

if tool_calls and not is_resume:
    mcp_cfg = (sys_settings or {{}}).get("mcpServers", {{}}).get("recode", {{}})
    mcp_url = mcp_cfg.get("httpUrl")
    auth_hdr = (mcp_cfg.get("headers") or {{}}).get("Authorization", "")
    token = auth_hdr.replace("Bearer ", "", 1) if auth_hdr.startswith("Bearer ") else auth_hdr

    if not mcp_url:
        emit({{"type": "error", "code": 500, "message": "Missing mcpServers.recode.httpUrl"}})
        sys.exit(1)

    mcp_post(mcp_url, token, {{
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {{
            "protocolVersion": "2025-03-26",
            "capabilities": {{}},
            "clientInfo": {{"name": "fake-gemini", "version": cfg["version"]}}
        }}
    }})
    mcp_post(mcp_url, token, {{
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {{}}
    }})

    tool_outputs = []
    for idx, (tname, targs) in enumerate(tool_calls):
        tid = f"tool_{{idx}}"
        emit({{
            "type": "tool_use",
            "tool_name": f"mcp_recode_{{tname}}",
            "tool_id": tid,
            "parameters": targs,
            "timestamp": "2026-12-07T18:00:01Z"
        }})
        rpc_res = mcp_post(mcp_url, token, {{
            "jsonrpc": "2.0",
            "id": 10 + idx,
            "method": "tools/call",
            "params": {{
                "name": tname,
                "arguments": targs
            }}
        }})
        result = rpc_res.get("result") or {{}}
        texts = [c.get("text", "") for c in result.get("content", []) if c.get("type") == "text"]
        joined = " ".join(texts)
        tool_outputs.append(joined)
        emit({{
            "type": "tool_result",
            "tool_id": tid,
            "status": "error" if result.get("isError") else "success",
            "output": joined,
            "timestamp": "2026-12-07T18:00:02Z"
        }})
    final_text = f"{{final_text}} | tools={{','.join(tool_outputs)}}"

emit({{
    "type": "message",
    "role": "assistant",
    "content": final_text,
    "delta": True,
    "timestamp": "2026-12-07T18:00:03Z"
}})
emit({{
    "type": "result",
    "status": "success",
    "session_id": sid,
    "stats": {{
        "input_tokens": 18,
        "output_tokens": 9,
        "cached": 4
    }},
    "timestamp": "2026-12-07T18:00:04Z"
}})
"#,
            config_path = config_path.display().to_string(),
            records_dir = records_dir.display().to_string(),
        );

        fs::write(&bin_path, script).expect("write FakeGemini script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755))
                .expect("chmod FakeGemini script");
        }

        let fake = Self {
            _dir: dir,
            bin_path,
            gemini_home,
            config_path,
            records_dir,
        };
        fake.set_scenario(scenario);
        fake
    }

    /// Update scenario JSON and regenerate non-secret `.gemini/{google_accounts.json,settings.json}`.
    pub fn set_scenario(&self, scenario: FakeScenario) {
        let json = serde_json::to_string_pretty(&scenario).expect("serialize FakeScenario");
        fs::write(&self.config_path, json).expect("write FakeScenario");

        let dot_gemini = self.gemini_home.join(".gemini");
        let accounts_path = dot_gemini.join("google_accounts.json");
        let settings_path = dot_gemini.join("settings.json");

        if scenario.logged_in {
            if let Some(email) = &scenario.email {
                fs::write(
                    &accounts_path,
                    serde_json::to_string_pretty(&json!({ "active": email })).unwrap(),
                )
                .unwrap();
            } else {
                let _ = fs::remove_file(&accounts_path);
            }
            if let Some(auth_type) = &scenario.auth_type {
                fs::write(
                    &settings_path,
                    serde_json::to_string_pretty(&json!({
                        "security": { "auth": { "selectedType": auth_type } }
                    }))
                    .unwrap(),
                )
                .unwrap();
            } else {
                let _ = fs::remove_file(&settings_path);
            }
        } else {
            let _ = fs::remove_file(&accounts_path);
            if let Some(auth_type) = &scenario.auth_type {
                fs::write(
                    &settings_path,
                    serde_json::to_string_pretty(&json!({
                        "security": { "auth": { "selectedType": auth_type } }
                    }))
                    .unwrap(),
                )
                .unwrap();
            } else {
                let _ = fs::remove_file(&settings_path);
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.bin_path
    }

    /// Temp `GEMINI_CLI_HOME` parent directory containing `.gemini/`.
    pub fn gemini_home(&self) -> &Path {
        &self.gemini_home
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
