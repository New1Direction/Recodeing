//! Tool classification and permissions.

use super::{Effect, Run, is_destructive, parse_effect};
use regex::Regex;
use serde_json::{Value, json};
use std::path::Path;

/// (class, problem). `problem` means the call is rejected with an error result.
pub fn classify(
    run: &Run,
    name: &str,
    args_s: &str,
    client_problem: Option<&str>,
) -> (String, Option<String>) {
    let args: Value = match serde_json::from_str(if args_s.is_empty() { "{}" } else { args_s }) {
        Ok(v) => v,
        Err(_) => {
            return (
                "invalid".into(),
                Some("arguments are not valid JSON".into()),
            );
        }
    };
    let s = |k: &str| args.get(k).and_then(|v| v.as_str());
    let req = |ks: &[&str]| {
        ks.iter()
            .find(|k| s(k).is_none())
            .map(|k| format!("missing or non-string argument: {k}"))
    };
    let problem = match name {
        "list_files" => args
            .get("path")
            .filter(|v| !v.is_string())
            .map(|_| "path must be a string".to_string()),
        "load_skill" => req(&["name"]).or_else(|| {
            args.get("resource")
                .filter(|v| !v.is_string())
                .map(|_| "resource must be a string".to_string())
        }),
        "read_file" => req(&["path"]),
        "edit_file" => req(&["path", "old_str", "new_str"]),
        "execute_command" => req(&["command"]),
        "list_runners" => None,
        "search_threads" => req(&["query"]),
        "read_thread" => req(&["thread_id"]),
        "find_related_changes" => req(&["target"]),
        "get_decision_history" => (s("query").is_none() && s("thread_id").is_none())
            .then(|| "need query or thread_id".to_string()),
        "service_status" => None,
        "propose_improvement" => req(&["kind", "path", "mode", "text", "rationale"]),
        "register_service" => req(&["name", "command"]).or_else(|| {
            args.get("port")
                .and_then(|v| v.as_u64())
                .is_none()
                .then(|| "port (number) required".to_string())
        }),
        "delegate_job" => req(&["operation"]).or_else(|| {
            let op = s("operation").unwrap_or("");
            let a = args.get("args").cloned().unwrap_or(json!({}));
            orbd_runner::ops::plan(op, &a, Path::new("/v"), Path::new("/o"))
                .err()
                .map(|e| format!("{e}"))
                .or_else(|| {
                    args.get("runner")
                        .filter(|v| !v.is_string())
                        .map(|_| "runner must be a string".into())
                })
        }),
        other => Some(format!("tool not found: {other}")),
    };
    if let Some(p) = problem.or(client_problem.map(str::to_string)) {
        return ("invalid".into(), Some(p));
    }
    let class = match name {
        "list_files" | "read_file" => "read",
        "load_skill"
        | "list_runners"
        | "search_threads"
        | "read_thread"
        | "find_related_changes"
        | "get_decision_history"
        | "service_status"
        | "register_service"
        | "propose_improvement" => "host",
        "delegate_job" => "delegate",
        "edit_file" => "mutate",
        _ => {
            let cmd = s("command").unwrap_or("");
            match parse_effect(cmd) {
                Some(Err(e)) => return ("invalid".into(), Some(e)),
                Some(Ok(_)) => "privileged",
                None if is_destructive(cmd) => "destructive",
                None => "exec",
            }
        }
    };
    if run.permissions == "read-only" && class != "read" && name != "load_skill" {
        return (
            class.into(),
            Some(format!(
                "permission denied: {name} is not allowed in a read-only run"
            )),
        );
    }
    if run.kind == "investigate" && matches!(class, "mutate" | "destructive" | "privileged") {
        return (
            class.into(),
            Some(format!(
                "permission denied: an investigation never changes code or the outside world ({name} is {class}); report a proposed fix instead"
            )),
        );
    }
    // Project restrictions (snapshot taken when the run was created).
    if let Some(r) = &run.restrictions {
        let cmd = s("command").unwrap_or("");
        if !cmd.is_empty() {
            for pat in r["forbidden_commands"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                let pat = pat.as_str().unwrap_or("");
                if Regex::new(pat).map(|re| re.is_match(cmd)).unwrap_or(true) {
                    return (
                        class.into(),
                        Some(format!(
                            "permission denied: project {} forbids commands matching {pat:?}",
                            r["project"].as_str().unwrap_or("")
                        )),
                    );
                }
            }
        }
        if class == "privileged" {
            match parse_effect(cmd) {
                Some(Ok(Effect::GitPush { .. })) if r["push"] != true => {
                    return (
                        class.into(),
                        Some(format!(
                            "permission denied: project {} does not allow pushes",
                            r["project"].as_str().unwrap_or("")
                        )),
                    );
                }
                Some(Ok(Effect::Connector { kind, .. }))
                    if !r["effects"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|k| k == kind.as_str())) =>
                {
                    return (
                        class.into(),
                        Some(format!(
                            "permission denied: project {} does not allow {kind} effects (no financial or production actions)",
                            r["project"].as_str().unwrap_or("")
                        )),
                    );
                }
                _ => {}
            }
        }
    }
    (class.into(), None)
}
