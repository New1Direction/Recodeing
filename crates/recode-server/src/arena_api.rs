//! Self-improving project rules (`/learn`) and isolated A/B model mix Arena comparisons.

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use recode_gate::programs::{self, RunError};
use recode_store::{ReelPage, ReelQuery, Store};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_RULES_APPLY: usize = 10;
const ARENA_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Debug, Serialize)]
struct RuleSuggestion {
    id: String,
    title: String,
    rationale: String,
    rule_markdown: String,
    source: &'static str,
}

#[derive(Debug, Deserialize)]
struct ApplyRulesRequest {
    rules: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct MixSpec {
    provider: String,
    model: String,
    #[serde(default)]
    subagent_provider: Option<String>,
    #[serde(default)]
    subagent_model: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ArenaRunRequest {
    task: String,
    #[serde(default)]
    verify_command: Option<String>,
    mix_a: MixSpec,
    mix_b: MixSpec,
}

fn valid_provider(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => Some("anthropic"),
        "claude-agent" => Some("claude-agent"),
        "chatgpt" => Some("chatgpt"),
        "openai" => Some("openai"),
        "openrouter" => Some("openrouter"),
        "gemini" => Some("gemini"),
        "gemini-agent" => Some("gemini-agent"),
        "local" => Some("local"),
        _ => None,
    }
}

fn valid_model_id(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 256 || t.starts_with('-') || t.chars().any(char::is_control) {
        None
    } else {
        Some(t.to_owned())
    }
}

pub(crate) async fn get_learn_suggestions(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }

    let project = state.current_project();
    let db_path = state.config.db_path.clone();

    let result = tokio::task::spawn_blocking(move || {
        let rules_path = project.join(".recode").join("rules.md");
        let existing_rules = std::fs::read_to_string(&rules_path).unwrap_or_default();
        let existing_lower = existing_rules.to_ascii_lowercase();

        let mut inspected_takes = 0usize;
        if let Some(db) = db_path
            && db.exists()
            && let Ok(store) = Store::open(&db)
            && let Ok(entries) = store.reel(&ReelQuery::default(), &ReelPage::first(15))
        {
            inspected_takes = entries.len();
        }

        let mut suggestions = Vec::new();
        let mut push_if_new = |id: &str, title: &str, rationale: &str, rule: &str, source: &'static str| {
            if !existing_lower.contains(&rule.to_ascii_lowercase()) {
                suggestions.push(RuleSuggestion {
                    id: id.to_string(),
                    title: title.to_string(),
                    rationale: rationale.to_string(),
                    rule_markdown: rule.to_string(),
                    source,
                });
            }
        };

        if project.join("Cargo.toml").exists() {
            push_if_new(
                "rust-clippy-check",
                "Enforce clean Cargo check & Clippy warnings",
                "Detected Cargo.toml in this workspace; failing fast on Clippy avoids multi-turn lint fixups.",
                "- Always run `cargo check --quiet` and fix Clippy warnings before proposing Rust edits as complete.",
                "workspace",
            );
        }
        if project.join("package.json").exists() {
            push_if_new(
                "node-check-scripts",
                "Run project test/typecheck script before finishing",
                "Detected package.json; verifying JS/TS syntax and tests inside snapshots catches regressions early.",
                "- Before concluding JS/TS edits, run `node --check` on modified scripts and execute the package test suite.",
                "workspace",
            );
        }
        if project.join("pyproject.toml").exists() || project.join("pytest.ini").exists() {
            push_if_new(
                "python-pytest-verify",
                "Run targeted pytest suite cleanly",
                "Detected Python test project configuration; bounded pytest verification prevents broken imports.",
                "- Run `pytest -q` on affected modules inside an isolated copy before finishing Python edits.",
                "workspace",
            );
        }

        push_if_new(
            "small-focused-diffs",
            "Keep edits minimal & preserve existing comments",
            "Learned harness discipline: smaller, scoped diffs apply faster and minimize merge/review conflicts.",
            "- Make minimal, surgical diffs in relevant modules only and preserve unrelated existing comments and docstrings.",
            "harness-optimizer",
        );
        push_if_new(
            "no-fake-checks",
            "Never report unverified checks or skipped tests as passing",
            "Prevents cascading agent hallucinations across delegated sub-agent handoffs.",
            "- Only claim builds or tests passed after running them after the final edit and observing zero failures.",
            "harness-optimizer",
        );

        let existing_excerpt: String = existing_rules.chars().take(1200).collect();
        (suggestions, existing_excerpt, inspected_takes)
    })
    .await;

    let Ok((suggestions, existing_excerpt, inspected_takes)) = result else {
        return json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "learn_failed", "message": "Could not inspect project rules." }),
        );
    };

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "rules_file": ".recode/rules.md",
            "inspected_takes": inspected_takes,
            "existing_rules_excerpt": redact_string(&existing_excerpt).0,
            "suggestions": suggestions,
        }),
    )
}

pub(crate) async fn apply_learn_rules(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<ApplyRulesRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Missing rules array." }),
        );
    };

    if req.rules.is_empty() || req.rules.len() > MAX_RULES_APPLY {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Provide 1 to 10 non-empty rules." }),
        );
    }

    let mut clean_rules = Vec::with_capacity(req.rules.len());
    for raw in &req.rules {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > 512
            || trimmed
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": "bad_request", "message": "Rule text contains invalid characters or length." }),
            );
        }
        clean_rules.push(redact_string(trimmed).0);
    }

    let project = state.current_project();
    let res = tokio::task::spawn_blocking(move || -> Result<(usize, String), String> {
        let dir = project.join(".recode");
        if let Ok(meta) = std::fs::symlink_metadata(&dir)
            && meta.file_type().is_symlink()
        {
            return Err("Refusing symlink .recode directory.".into());
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create .recode directory: {e}"))?;

        let rules_path = dir.join("rules.md");
        if let Ok(meta) = std::fs::symlink_metadata(&rules_path)
            && meta.file_type().is_symlink()
        {
            return Err("Refusing symlink .recode/rules.md file.".into());
        }

        let mut content = std::fs::read_to_string(&rules_path).unwrap_or_default();
        if content.trim().is_empty() {
            content.push_str("# Project Coding Rules\n");
        }
        let mut applied = 0usize;
        for rule in clean_rules {
            if !content.contains(&rule) {
                if !content.ends_with('\n') {
                    content.push('\n');
                }
                content.push_str(&rule);
                content.push('\n');
                applied += 1;
            }
        }
        std::fs::write(&rules_path, &content)
            .map_err(|e| format!("Could not write .recode/rules.md: {e}"))?;
        let excerpt: String = content.chars().take(1200).collect();
        Ok((applied, excerpt))
    })
    .await;

    match res {
        Ok(Ok((applied, excerpt))) => json_response(
            &state,
            StatusCode::OK,
            json!({
                "applied": applied,
                "rules_file": ".recode/rules.md",
                "content_excerpt": redact_string(&excerpt).0,
            }),
        ),
        Ok(Err(msg)) => json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "apply_failed", "message": msg }),
        ),
        Err(_) => json_response(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "apply_failed", "message": "Could not update .recode/rules.md." }),
        ),
    }
}

async fn run_arena_arm(
    state: &Shared,
    project: &std::path::Path,
    task: &str,
    verify_cmd: Option<&str>,
    mix: &MixSpec,
) -> serde_json::Value {
    // `run_arena` refuses such a request before it gets here. Never another model in its place.
    let (Some(lead_p), Some(lead_m)) = (valid_provider(&mix.provider), valid_model_id(&mix.model))
    else {
        return json!({
            "label": format!("{}/{}", mix.provider, mix.model),
            "ok": false,
            "elapsed_ms": Value::Null,
            "excerpt": "This mix names no valid provider and model. Nothing was run.",
        });
    };
    let sub_p = mix.subagent_provider.as_deref().and_then(valid_provider);
    let sub_m = mix.subagent_model.as_deref().and_then(valid_model_id);

    let label = match sub_m.as_deref() {
        Some(sm) => format!("{lead_p}/{lead_m} + helpers:{sm}"),
        None => format!("{lead_p}/{lead_m}"),
    };

    let (mut cmd, _held) = match state.agent_in(project) {
        Ok(agent) => agent,
        Err(error) => {
            let excerpt = format!("Nothing was run: {error}");
            return json!({ "label": label, "ok": false, "elapsed_ms": Value::Null, "excerpt": excerpt });
        }
    };
    cmd.arg("--provider")
        .arg(lead_p)
        .arg("--model")
        .arg(&lead_m)
        .arg("--no-save")
        .arg("--gate")
        .arg("ask")
        .arg("-x")
        .arg(task);

    if let (Some(sp), Some(sm)) = (sub_p, sub_m.as_deref()) {
        cmd.env("RECODE_SUBAGENT_PROVIDER", sp)
            .env("RECODE_SUBAGENT_MODEL", sm);
    }
    if let Some(vc) = verify_cmd {
        cmd.env("RECODE_VERIFY_CMD", vc);
    }

    let started = Instant::now();
    match programs::output_within(&mut cmd, ARENA_TIMEOUT).await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let raw = if stdout.trim().is_empty() {
                stderr.as_ref()
            } else {
                stdout.as_ref()
            };
            let cleaned = redact_string(raw).0;
            let excerpt: String = cleaned.chars().take(1200).collect();
            json!({
                "label": label,
                "ok": out.status.success(),
                "exit_code": out.status.code(),
                "elapsed_ms": started.elapsed().as_millis() as u64,
                "excerpt": excerpt,
            })
        }
        Err(error) => json!({
            "label": label,
            "ok": false,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "excerpt": match error {
                RunError::Timeout { .. } => "Timed out after 90s.".to_owned(),
                RunError::Spawn { .. } => "Failed to spawn recode worker process.".to_owned(),
                RunError::Io { reason, .. } => format!("Execution error: {reason}"),
            },
        }),
    }
}

pub(crate) async fn run_arena(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body too large." }),
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Request body must be UTF-8 JSON." }),
        );
    };
    let Ok(val) = recode_line::parse_unique_json(text) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Malformed JSON request." }),
        );
    };
    let Ok(req) = serde_json::from_value::<ArenaRunRequest>(val) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Invalid Arena comparison request." }),
        );
    };

    let task = req.task.trim().to_string();
    if task.is_empty() || task.len() > 2048 || task.chars().any(char::is_control) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Task prompt must be 1..=2048 clean characters." }),
        );
    }
    if valid_provider(&req.mix_a.provider).is_none()
        || valid_model_id(&req.mix_a.model).is_none()
        || valid_provider(&req.mix_b.provider).is_none()
        || valid_model_id(&req.mix_b.model).is_none()
    {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_request", "message": "Both Mix A and Mix B require a valid provider and model." }),
        );
    }

    let verify_cmd = req
        .verify_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .map(str::to_owned);

    if state.config.intro.mode != "live" || !state.config.executable.exists() {
        let preview = |mix: &MixSpec| -> Value {
            let sub = mix
                .subagent_model
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|m| format!(" (helpers: {m})"))
                .unwrap_or_default();
            json!({
                "label": format!("{}/{}{}", mix.provider, mix.model, sub),
                "ok": serde_json::Value::Null,
                "elapsed_ms": serde_json::Value::Null,
                "excerpt": format!(
                    "Preview command: recode --provider {} --model {} --no-save -x {:?}",
                    mix.provider, mix.model, task
                ),
            })
        };
        return json_response(
            &state,
            StatusCode::OK,
            json!({
                "mode": "preview",
                "note": "Offline demo/mock mode: launch `recode dashboard` in live mode with connected providers to run live side-by-side comparisons.",
                "verify_command": verify_cmd,
                "arm_a": preview(&req.mix_a),
                "arm_b": preview(&req.mix_b),
            }),
        );
    }

    let Ok(_permit) = state.agent_run_semaphore.clone().try_acquire_owned() else {
        return json_response(
            &state,
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "error": "busy", "message": "Maximum concurrent background agent runs reached; try again once an active run completes." }),
        );
    };

    let project = state.current_project();
    let (arm_a, arm_b) = tokio::join!(
        run_arena_arm(&state, &project, &task, verify_cmd.as_deref(), &req.mix_a),
        run_arena_arm(&state, &project, &task, verify_cmd.as_deref(), &req.mix_b)
    );

    json_response(
        &state,
        StatusCode::OK,
        json!({
            "mode": "live",
            "verify_command": verify_cmd,
            "arm_a": arm_a,
            "arm_b": arm_b,
        }),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::theirs::{MOVED, Theirs, checkout_at, program};

    /// A project can lie in a folder that the commands of an agent somewhere else may write.
    #[tokio::test]
    async fn no_mix_is_run_behind_a_link_in_the_place_of_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = checkout_at(&dir.path().canonicalize().unwrap().join("project"));
        let agent = dir.path().join("agent");
        program(&agent, "echo work > page.txt");
        let state = crate::tests::test_state("live", None);
        let mut state = Arc::try_unwrap(state).ok().expect("the only owner");
        state.config.executable = agent;
        let mix = json!({ "provider": "anthropic", "model": "claude-sonnet-5-5" });
        let mix: MixSpec = serde_json::from_value(mix).unwrap();
        let ran = run_arena_arm(&state, &project, "a task", None, &mix).await;
        assert_eq!(ran["ok"], true, "{ran}");
        let theirs = Theirs::like(&project, "main");
        theirs.take_place(&project);

        let ran = run_arena_arm(&state, &project, "a task", None, &mix).await;

        assert!(ran["excerpt"].as_str().unwrap().contains(MOVED), "{ran}");
        theirs.assert_untouched();
    }
}
