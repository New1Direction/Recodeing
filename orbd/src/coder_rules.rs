//! Cached regex-based command classification and test output parsers for `orbd::coder`.

use recode_gate::command::{CommandClass, CommandContext, contains_git_push, inspect};
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    GitPush { src: String, dst: String },
    Connector { kind: String, params: Value },
}

pub(crate) fn re(s: &'static str) -> &'static Regex {
    static CACHE: OnceLock<RwLock<HashMap<&'static str, &'static Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(guard) = cache.read()
        && let Some(&r) = guard.get(s)
    {
        return r;
    }
    let compiled: &'static Regex = Box::leak(Box::new(Regex::new(s).unwrap()));
    if let Ok(mut guard) = cache.write() {
        guard.insert(s, compiled);
    }
    compiled
}

/// The home folder and the project of the user that commands run as in an orb.
const ORB_HOME: &str = "/home/orb";
const ORB_PROJECT: &str = "/workspace/project";

/// What the shared command guard (`recode_gate::command`) makes of a command in an orb.
///
/// It does not look into the orb: no path counts as a link or as one that exists. As in the shared cases, letter
/// case is ignored. Files that Recodeing guards are none here, as an orb has only a copy of the project.
fn shared_class(cmd: &str) -> CommandClass {
    let cx = CommandContext {
        cwd: Some(Path::new(ORB_PROJECT)),
        home: Path::new(ORB_HOME),
        roots: &[PathBuf::from(ORB_PROJECT)],
        temp_dirs: &[PathBuf::from("/tmp")],
        case_insensitive: true,
        exists: &|_| false,
        resolve: &Path::to_path_buf,
        guarded: &|_| false,
    };
    inspect(cmd, &cx).class
}

static DESTRUCTIVE: OnceLock<Vec<&'static Regex>> = OnceLock::new();

/// Whether a command loses work: by the patterns below, which also see a program in a quoted text, or by the shared
/// guard, which also sees one behind another program, a variable or an alias of `git`.
pub fn is_destructive(cmd: &str) -> bool {
    let pats = DESTRUCTIVE.get_or_init(|| {
        [
            r"(?i)\brm\s+(-[a-z]*[rf][a-z]*\s+)*-[a-z]*r",
            r"(?i)\brm\s+--recursive",
            r"(?i)\bgit\s+reset\s+--hard",
            r"(?i)\bgit\s+clean\s+-[a-z]*f",
            r"(?i)\bgit\s+checkout\s+(--\s+)?\.(\s|$)",
            r"(?i)\bgit\s+(branch|tag)\s+-[dD]\b",
            r"(?i)\bmkfs",
            r"(?i)\bdd\s+if=",
            r"(?i)\bshred\b",
            r"(?i)\bdrop\s+(table|database|schema)\b",
            r"(?i)\btruncate\b",
            r"(?i)\bch(mod|own)\s+-[a-z]*r",
            r":\(\)\s*\{",
            r">\s*/dev/(sd|nvme|hd)",
        ]
        .iter()
        .map(|s| re(s))
        .collect()
    });
    pats.iter().any(|p| p.is_match(cmd)) || shared_class(cmd) >= CommandClass::Destructive
}

/// `git push` and `orb-effect` are external effects. They must be standalone
/// commands so the broker, not the sandbox, performs them.
///
/// A command that deletes the whole project, the home folder or the system is an error here, so that it is refused
/// under every permission: an approval, or `autonomous`, is not meant for it.
pub fn parse_effect(cmd: &str) -> Option<Result<Effect, String>> {
    let c = cmd.trim();
    if shared_class(c) == CommandClass::Catastrophic {
        return Some(Err(
            "this command would destroy the whole project, the home folder or the system; it is never run"
                .into(),
        ));
    }
    let push_anywhere = re(r"\bgit\s+push\b").is_match(c) || contains_git_push(c);
    let effect_anywhere = re(r"\borb-effect\b").is_match(c);
    if !push_anywhere && !effect_anywhere {
        return None;
    }
    let compound = re(r"[;&|`$<>()\n]").is_match(c);
    if compound {
        return Some(Err(
            "git push / orb-effect must be issued as a standalone command (no pipes, chaining or substitution)"
                .into(),
        ));
    }
    if let Some(rest) = c.strip_prefix("orb-effect") {
        let rest = rest.trim();
        let (kind, json_s) = rest.split_once(char::is_whitespace).unwrap_or((rest, "{}"));
        let json_s = json_s.trim().trim_matches('\'');
        return Some(match serde_json::from_str::<Value>(json_s) {
            Ok(params) if re(r"^[a-z][a-z0-9_-]{0,31}$").is_match(kind) => Ok(Effect::Connector {
                kind: kind.into(),
                params,
            }),
            Ok(_) => Err(format!("invalid effect kind {kind:?}")),
            Err(e) => Err(format!("orb-effect parameters must be JSON: {e}")),
        });
    }
    let words: Vec<&str> = c.split_whitespace().collect();
    if words.len() < 2 || words[0] != "git" || words[1] != "push" {
        return Some(Err("git push must be issued as a standalone command".into()));
    }
    let args: Vec<&str> = words[2..]
        .iter()
        .copied()
        .filter(|w| !w.starts_with('-'))
        .collect();
    if words[2..].iter().any(|w| w.starts_with('-')) {
        return Some(Err(
            "git push flags are not supported by the push broker (no --force, --delete, ...)"
                .into(),
        ));
    }
    let spec = match args.as_slice() {
        [_remote, spec] => *spec,
        _ => return Some(Err("use: git push origin <src>:<branch>".into())),
    };
    let (src, dst) = spec.split_once(':').unwrap_or((spec, spec));
    let dst = dst.trim_start_matches("refs/heads/");
    if src.is_empty() || dst.is_empty() {
        return Some(Err("use: git push origin <src>:<branch>".into()));
    }
    Some(Ok(Effect::GitPush {
        src: src.into(),
        dst: dst.into(),
    }))
}

/// Commands whose interrupted execution can be retried without changing the outcome. What the person gave as the
/// check of the run is one, whatever it does.
pub fn safe_to_retry(cmd: &str, verify: &str) -> bool {
    let c = cmd.trim();
    if c == verify.trim() {
        return true;
    }
    !re(r"[;&|`$<>\n]").is_match(c)
        && !re(r"\s-(exec|ok)(dir)?\b").is_match(c)
        && !is_destructive(c)
        && re(r"^(ls|cat|head|tail|wc|grep|rg|find|pwd|echo|git (status|diff|log|show)|bun test|cargo test|npm test|pytest)(\s|$)")
            .is_match(c)
}

pub fn is_test_command(cmd: &str, verify: &str) -> bool {
    cmd.contains(verify.trim()) || re(r"\b(test|tests|pytest|jest|vitest)\b").is_match(cmd)
}

/// (passed, failed) counts from common runners' summaries.
pub fn parse_test_counts(out: &str) -> (Option<i64>, Option<i64>) {
    let grab = |p: &'static str| {
        re(p)
            .captures_iter(out)
            .last()
            .and_then(|c| c[1].parse().ok())
    };
    let bun = (grab(r"(?m)^\s*(\d+) pass\b"), grab(r"(?m)^\s*(\d+) fail\b"));
    if bun.0.is_some() || bun.1.is_some() {
        return bun;
    }
    let cargo = (
        grab(r"test result: \w+\. (\d+) passed"),
        grab(r"(\d+) failed;"),
    );
    if cargo.0.is_some() {
        return cargo;
    }
    (grab(r"(\d+) passed"), grab(r"(\d+) failed"))
}

/// Searchable text for an event type (`None` = not indexed, e.g. pure metadata).
pub(crate) fn event_text(ty: &str, d: &Value) -> Option<String> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    Some(match ty {
        "run_started" => format!(
            "goal: {}\nmodel: {} permissions: {}",
            s(&d["goal"]),
            s(&d["model"]),
            s(&d["permissions"])
        ),
        "model_response" => {
            let calls: Vec<String> = d["tool_calls"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| format!("{}({})", s(&c["name"]), s(&c["arguments"])))
                .collect();
            format!(
                "model turn {} engine {}\n{}\n{}",
                d["turn"],
                d["engine"].as_str().unwrap_or("bun/openrouter"),
                s(&d["content"]),
                calls.join("\n")
            )
        }
        "tool_call" => format!(
            "tool {} [{}] args {}",
            s(&d["name"]),
            s(&d["class"]),
            d["args"]
        ),
        "tool_result" => format!(
            "tool {} result {}: {}",
            s(&d["name"]),
            if d["is_error"] == true { "ERROR" } else { "ok" },
            s(&d["output"])
        ),
        "diff" => format!("changed {} {}", s(&d["path"]), s(&d["patch"])),
        "test_result" => format!(
            "tests {} `{}` exit {} passed {} failed {}",
            s(&d["phase"]),
            s(&d["command"]),
            d["exit_code"],
            d["passed"],
            d["failed"]
        ),
        "verification" => format!(
            "verification #{} passed={} {}",
            d["seq"], d["passed"], d["criteria"]
        ),
        "final_message" => format!("final: {}", s(&d["content"])),
        "approval_requested" => {
            format!("approval requested {} {}", s(&d["kind"]), s(&d["summary"]))
        }
        "approval_decided" => format!(
            "approval {} by {}: {}",
            if d["approved"] == true {
                "approved"
            } else {
                "denied"
            },
            s(&d["by"]),
            s(&d["reason"])
        ),
        "decision_recorded" => format!("decision: {}\n{}", s(&d["summary"]), s(&d["rationale"])),
        "run_paused" | "run_failed" | "run_completed" | "run_cancelled" => {
            format!("{ty}: {}", s(&d["reason"]))
        }
        "runner_event" => format!("runner {} {}", s(&d["type"]), d["data"]),
        "network_restricted" | "network_restored" => format!("{ty} {}", s(&d["orb"])),
        _ => return None,
    })
}
