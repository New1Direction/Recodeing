//! Deterministic per-turn error-loop detector and non-fatal circuit breaker.

use super::loop_recovery::{
    command_stem, extract_ci_call, is_git_push, is_mutating_tool, recovery_hint_for_command,
};
use crate::*;
use std::collections::{HashMap, HashSet, VecDeque};

const HINT_THRESHOLD: u32 = 3;
const TRIP_THRESHOLD: u32 = 5;
const CMD_HINT_THRESHOLD: u32 = 2;
const CMD_EXACT_TRIP_THRESHOLD: u32 = 3;
const CMD_STEM_TRIP_THRESHOLD: u32 = 4;
const CMD_WINDOW_MAX: usize = 16;
const CI_HINT_POLL: u32 = 2;
const CI_TRIP_POLL: u32 = 4;
const CIRCUIT_BREAKER_DATA_KEY: &str = "circuit_breaker";

#[derive(Clone, Debug, PartialEq, Eq)]
struct ErrorSignature {
    tool: String,
    target: Option<String>,
    summary: String,
}

#[derive(Clone, Debug)]
struct CmdFailRecord {
    epoch: u64,
    command: String,
    stem: String,
    summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CmdBlockKey {
    epoch: u64,
    stem: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BreakerAction {
    None,
    Hint(String),
    Tripped(String),
}

#[derive(Default, Debug)]
pub(crate) struct LoopBreaker {
    last: Option<(ErrorSignature, u32)>,
    tripped: Option<(String, Option<String>)>,
    state_epoch: u64,
    cmd_window: VecDeque<CmdFailRecord>,
    cmd_blocked: HashSet<CmdBlockKey>,
    ci_polls: HashMap<String, u32>,
    ci_blocked: HashSet<String>,
}

impl LoopBreaker {
    pub(crate) fn reset(&mut self) {
        self.last = None;
        self.tripped = None;
        self.state_epoch = self.state_epoch.saturating_add(1);
        self.cmd_window.clear();
        self.cmd_blocked.clear();
        self.ci_polls.clear();
        self.ci_blocked.clear();
    }
    pub(crate) fn check_blocked(&self, call: &ToolCall, root: &Path) -> Option<ToolOutput> {
        if let Some((ci_target, is_watch)) = extract_ci_call(call)
            && !is_watch
            && self.ci_blocked.contains(&ci_target)
        {
            let msg = format!(
                "[Recodeing ci-watch] Blocked repeated manual CI poll on `{ci_target}` after {CI_TRIP_POLL} pending checks; do other work first, push a new commit, or use a single `--watch` command."
            );
            let data =
                serde_json::json!({ CIRCUIT_BREAKER_DATA_KEY: true, "ci_poll_blocked": true });
            return Some(ToolOutput::error(msg).with_data(data));
        }
        if matches!(call.name.as_str(), "execute_command" | "vm_exec")
            && let Some(cmd) = call.input.get("command").and_then(Value::as_str)
        {
            let stem = command_stem(cmd);
            if self.cmd_blocked.contains(&CmdBlockKey {
                epoch: self.state_epoch,
                stem: stem.clone(),
            }) {
                let msg = format!(
                    "[Recodeing circuit-breaker] Blocked repeated failing `{stem}` with no intervening file changes; inspect state, run `{stem} --help`, or change approach."
                );
                let data = serde_json::json!({ CIRCUIT_BREAKER_DATA_KEY: true });
                return Some(ToolOutput::error(msg).with_data(data));
            }
        }
        let (tool, tgt) = self.tripped.as_ref()?;
        if *tool != call.name || *tgt != extract_target(call, root) {
            return None;
        }
        let who = safe_label(tool, tgt.as_deref());
        let msg = format!(
            "[Recodeing circuit-breaker] Blocked {who} after {TRIP_THRESHOLD} identical failures; pivot to another tool or target."
        );
        let data = serde_json::json!({ CIRCUIT_BREAKER_DATA_KEY: true });
        Some(ToolOutput::error(msg).with_data(data))
    }
    pub(crate) fn record(
        &mut self,
        call: &ToolCall,
        out: &ToolOutput,
        root: &Path,
    ) -> BreakerAction {
        if out.data[CIRCUIT_BREAKER_DATA_KEY] == true || out.data.get("duplicate_of").is_some() {
            return BreakerAction::None;
        }
        let shell_writes = out.data["shell_writes_detected"] == true;
        let exit_semantics = out.data.get("exit_semantics").and_then(Value::as_str);

        if (!out.is_error && is_mutating_tool(&call.name)) || shell_writes {
            self.state_epoch = self.state_epoch.saturating_add(1);
            self.cmd_window.clear();
            self.cmd_blocked.clear();
        }
        if call.name == "execute_command"
            && let Some(cmd) = call.input.get("command").and_then(Value::as_str)
            && is_git_push(cmd)
        {
            self.ci_polls.clear();
            self.ci_blocked.clear();
        }

        if let Some(action) = self.record_ci_poll(out, exit_semantics) {
            self.last = None;
            return action;
        }

        if matches!(exit_semantics, Some("no_match" | "ci_failing")) {
            self.last = None;
            return BreakerAction::None;
        }

        let is_masked_cmd_fail = matches!(call.name.as_str(), "execute_command" | "vm_exec")
            && exit_semantics == Some("masked_failure");
        if matches!(call.name.as_str(), "execute_command" | "vm_exec")
            && !shell_writes
            && (out.is_error || is_masked_cmd_fail)
            && let Some(action) = self.record_readonly_cmd_failure(call, out, exit_semantics)
        {
            return action;
        }

        if !out.is_error {
            self.last = None;
            self.tripped = None;
            return BreakerAction::None;
        }
        let sig = ErrorSignature {
            tool: call.name.clone(),
            target: extract_target(call, root),
            summary: normalize_error_summary(&call.name, &out.text()),
        };
        let n = match &mut self.last {
            Some((p, n)) if *p == sig => {
                *n = n.saturating_add(1);
                *n
            }
            slot => {
                self.tripped = None;
                *slot = Some((sig.clone(), 1));
                1
            }
        };
        let who = safe_label(&sig.tool, sig.target.as_deref());
        match n {
            HINT_THRESHOLD => BreakerAction::Hint(format!(
                "[Recodeing loop-breaker] {who} failed {HINT_THRESHOLD} times identically; inspect state or change approach."
            )),
            TRIP_THRESHOLD => {
                self.tripped = Some((sig.tool, sig.target));
                BreakerAction::Tripped(format!(
                    "[Recodeing circuit-breaker] {who} failed {TRIP_THRESHOLD} times identically; further calls will be blocked until you pivot."
                ))
            }
            _ => BreakerAction::None,
        }
    }

    fn record_ci_poll(
        &mut self,
        out: &ToolOutput,
        exit_semantics: Option<&str>,
    ) -> Option<BreakerAction> {
        let target = out.data.get("ci_target").and_then(Value::as_str)?;
        let is_watch = out.data["ci_watch"] == true;
        if exit_semantics != Some("ci_pending") {
            self.ci_polls.remove(target);
            self.ci_blocked.remove(target);
            return None;
        }
        if is_watch {
            return Some(BreakerAction::None);
        }
        let count = {
            let entry = self.ci_polls.entry(target.to_owned()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        let safe_target = redact_clip(target, 64);
        if count == CI_HINT_POLL {
            return Some(BreakerAction::Hint(format!(
                "[Recodeing ci-watch] CI checks for `{safe_target}` are still pending (poll #{count}); do other productive work first or use a single bounded `--watch` command instead of polling."
            )));
        }
        if count >= CI_TRIP_POLL {
            self.ci_blocked.insert(target.to_owned());
            return Some(BreakerAction::Tripped(format!(
                "[Recodeing ci-watch] CI checks for `{safe_target}` remained pending across {count} manual polls; further manual polls will be blocked until you push or use `--watch`."
            )));
        }
        Some(BreakerAction::None)
    }

    fn record_readonly_cmd_failure(
        &mut self,
        call: &ToolCall,
        out: &ToolOutput,
        exit_semantics: Option<&str>,
    ) -> Option<BreakerAction> {
        let raw_cmd = call
            .input
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if raw_cmd.is_empty() {
            return None;
        }
        let stem = command_stem(&raw_cmd);
        let text = out.text();
        let summary = normalize_error_summary(&call.name, &text);
        if self.cmd_window.len() >= CMD_WINDOW_MAX {
            self.cmd_window.pop_front();
        }
        self.cmd_window.push_back(CmdFailRecord {
            epoch: self.state_epoch,
            command: raw_cmd.clone(),
            stem: stem.clone(),
            summary: summary.clone(),
        });
        let exact_count = self
            .cmd_window
            .iter()
            .filter(|r| r.epoch == self.state_epoch && r.command == raw_cmd && r.summary == summary)
            .count() as u32;
        let stem_count = self
            .cmd_window
            .iter()
            .filter(|r| r.epoch == self.state_epoch && r.stem == stem && r.summary == summary)
            .count() as u32;
        let advice = recovery_hint_for_command(&stem, &text, exit_semantics);
        if exact_count >= CMD_EXACT_TRIP_THRESHOLD || stem_count >= CMD_STEM_TRIP_THRESHOLD {
            self.cmd_blocked.insert(CmdBlockKey {
                epoch: self.state_epoch,
                stem: stem.clone(),
            });
            return Some(BreakerAction::Tripped(format!(
                "[Recodeing circuit-breaker] {advice} Further identical retries will be blocked until files change or you pivot."
            )));
        }
        if exact_count == CMD_HINT_THRESHOLD || stem_count == CMD_HINT_THRESHOLD {
            return Some(BreakerAction::Hint(format!(
                "[Recodeing recovery-hint] {advice}"
            )));
        }
        None
    }
}

impl Agent {
    pub(crate) fn begin_loop_breaker(&self) {
        if let Ok(mut b) = self.loop_breaker.lock() {
            b.reset();
        }
    }
    pub(crate) fn loop_breaker_blocked(&self, call: &ToolCall) -> Option<ToolOutput> {
        self.loop_breaker
            .lock()
            .ok()?
            .check_blocked(call, &self.root)
    }
    pub(crate) fn record_loop_breaker(&self, call: &ToolCall, out: &ToolOutput) -> BreakerAction {
        self.loop_breaker
            .lock()
            .map_or(BreakerAction::None, |mut b| b.record(call, out, &self.root))
    }
}

fn redact_clip(raw: &str, max: usize) -> String {
    let s = recode_tape::redact::redact_string(raw)
        .0
        .replace(['\r', '\n'], " ");
    s[..s.floor_char_boundary(max)].to_owned()
}

fn safe_label(tool: &str, target: Option<&str>) -> String {
    let t = if recode_core::tool::valid_tool_name(tool) {
        tool
    } else {
        "unknown"
    };
    match target.filter(|s| !s.is_empty()) {
        Some(s) => format!("`{t}` on `{}`", redact_clip(s, 120)),
        None => format!("`{t}`"),
    }
}

fn extract_target(call: &ToolCall, root: &Path) -> Option<String> {
    let inp = call.input.is_object().then_some(&call.input)?;
    let mut paths = Vec::new();
    let mut add = |raw: Option<&str>| {
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            let lex = recode_gate::paths::normalize(Path::new(s), root).lexical;
            let rel = lex.strip_prefix(root).unwrap_or(&lex).to_string_lossy();
            paths.push(if rel.is_empty() {
                ".".into()
            } else {
                rel.into_owned()
            });
        }
    };
    for k in "path file_path from to source destination target".split(' ') {
        add(inp[k].as_str());
    }
    for k in ["edits", "paths", "files"] {
        for v in inp[k].as_array().into_iter().flatten() {
            add(v
                .as_str()
                .or_else(|| v["path"].as_str())
                .or_else(|| v["file_path"].as_str()));
        }
    }
    if !paths.is_empty() {
        paths.sort();
        paths.dedup();
        return Some(redact_clip(&paths.join(","), 120));
    }
    for k in "review_id command take query pattern glob name url".split(' ') {
        if let Some(s) = inp[k].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(redact_clip(s, 120));
        }
    }
    None
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(u8::is_ascii_digit)
}

fn raw_summary(tool: &str, text: &str) -> String {
    fn first(s: &str) -> Option<&str> {
        s.lines().map(str::trim).find(|l| !l.is_empty())
    }
    fn hit(s: &str) -> Option<&str> {
        const KWS: &str = "error|failed|fatal|panic|exception|denied|not found|cannot|no such";
        s.lines()
            .map(str::trim)
            .find(|l| KWS.split('|').any(|k| l.to_ascii_lowercase().contains(k)))
    }
    if matches!(tool, "execute_command" | "vm_exec")
        && let Some((pre, post)) = text.split_once("\n--- stdout ---\n")
    {
        let st = pre.trim().lines().next_back().unwrap_or("").trim();
        let (out, err) = post
            .split_once("\n--- stderr ---\n")
            .or_else(|| post.strip_prefix("--- stderr ---\n").map(|e| ("", e)))
            .unwrap_or((post, ""));
        let det = hit(err)
            .or_else(|| hit(out))
            .or_else(|| first(err))
            .or_else(|| first(out));
        return match (st, det) {
            ("", Some(d)) => d.into(),
            (s, Some(d)) => format!("{s}: {d}"),
            (s, None) => s.into(),
        };
    }
    let ln = first(text).unwrap_or("");
    if let Some((a, r)) = ln
        .strip_prefix("replacement ")
        .and_then(|s| s.split_once(" of "))
        && let Some((b, tail)) = r.split_once(": ")
        && digits(a)
        && digits(b)
    {
        return tail.into();
    }
    ln.into()
}

fn norm_colons(tok: &str) -> String {
    let (mut out, mut r) = (String::with_capacity(tok.len()), tok);
    while let Some(i) = r.find(':') {
        out.push_str(&r[..=i]);
        r = &r[i + 1..];
        let mut e = r.bytes().take_while(u8::is_ascii_digit).count();
        if e > 0 && r.as_bytes().get(e) == Some(&b':') {
            let d2 = r[e + 1..].bytes().take_while(u8::is_ascii_digit).count();
            e += if d2 > 0 { 1 + d2 } else { 0 };
        }
        if e > 0 && !r.as_bytes().get(e).is_some_and(u8::is_ascii_alphanumeric) {
            out.push('#');
            r = &r[e..];
        }
    }
    out + r
}

fn normalize_error_summary(tool: &str, text: &str) -> String {
    let lo = raw_summary(tool, text).to_ascii_lowercase();
    let (mut out, mut prev) = (Vec::<String>::new(), "");
    for tok in lo.split_whitespace() {
        let r = tok.trim_start_matches(|c: char| !c.is_alphanumeric());
        let core = r.trim_end_matches(|c: char| !c.is_alphanumeric());
        let (pre, suf) = (&tok[..tok.len() - r.len()], &r[core.len()..]);
        if core == "ms"
            && pre.is_empty()
            && let Some(last) = out.last_mut()
            && digits(last)
        {
            *last = format!("#{suf}");
            prev = "";
            continue;
        }
        let span = core
            .split_once(['-', ':'])
            .map_or_else(|| digits(core), |(a, b)| digits(a) && digits(b));
        let h = core.strip_prefix("0x").unwrap_or(core);
        let hex = h.as_bytes().iter().all(u8::is_ascii_hexdigit)
            && (h.len() >= 16
                || (h.len() >= 8 && h.as_bytes().iter().any(u8::is_ascii_alphabetic)));
        let item = match core {
            "lines" => format!("{pre}line{suf}"),
            "col" => format!("{pre}column{suf}"),
            _ if matches!(prev, "line" | "column") && span => format!("{pre}#{suf}"),
            _ if core.strip_suffix("ms").is_some_and(digits) => format!("{pre}#{suf}"),
            _ if hex => format!("{pre}<hex>{suf}"),
            _ => norm_colons(tok),
        };
        prev = match core {
            "line" | "lines" => "line",
            "column" | "col" => "column",
            _ => "",
        };
        out.push(item);
    }
    let s = out.join(" ");
    s[..s.floor_char_boundary(160)].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, input: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            name: name.into(),
            input,
        }
    }

    #[test]
    fn normalizes_patch_and_command_errors_and_distinct_targets() {
        let root = Path::new("/repo");
        let p1 = call(
            "patch",
            json!({"path": "./src/lib.rs", "old_text": "foo", "new_text": "bar"}),
        );
        let p2 = call(
            "patch",
            json!({"path": "/repo/src/lib.rs", "old_text": "baz", "new_text": "qux"}),
        );
        assert_eq!(extract_target(&p1, root), Some("src/lib.rs".into()));
        assert_eq!(extract_target(&p1, root), extract_target(&p2, root));

        let s1 = normalize_error_summary(
            "patch",
            "replacement 1 of 2: old_text did not match src/lib.rs at line 12",
        );
        let s2 = normalize_error_summary("patch", "old_text did not match src/lib.rs at line 99");
        assert_eq!(s1, s2);

        let c1 = normalize_error_summary(
            "execute_command",
            "unconfined (booth is off)\nexit code 101\n--- stdout ---\n\n--- stderr ---\nerror[E0308]: mismatched types at src/a.rs:12:4\n",
        );
        let c2 = normalize_error_summary(
            "execute_command",
            "sandbox requested\nexit code 101\n--- stdout ---\n\n--- stderr ---\nerror[E0308]: mismatched types at src/a.rs:88:19\n",
        );
        let c3 = normalize_error_summary(
            "execute_command",
            "unconfined (booth is off)\nexit code 101\n--- stdout ---\n\n--- stderr ---\nerror[E0425]: cannot find value `x`\n",
        );
        assert_eq!(c1, c2);
        assert_ne!(c1, c3);

        let t1 = call("playback_take", json!({"take": "tk_1"}));
        let t2 = call("playback_take", json!({"take": "tk_2"}));
        assert_ne!(extract_target(&t1, root), extract_target(&t2, root));
    }

    #[test]
    fn hints_at_three_trips_at_five_blocks_sixth_and_resets_on_pivot_or_success() {
        let root = Path::new("/repo");
        let mut lb = LoopBreaker::default();
        let c = call("patch", json!({"path": "a.txt", "old_text": "x"}));
        let err = ToolOutput::error("old_text did not match");

        assert_eq!(lb.record(&c, &err, root), BreakerAction::None);
        assert_eq!(lb.record(&c, &err, root), BreakerAction::None);
        assert!(matches!(lb.record(&c, &err, root), BreakerAction::Hint(_)));
        assert_eq!(lb.record(&c, &err, root), BreakerAction::None);
        assert!(matches!(
            lb.record(&c, &err, root),
            BreakerAction::Tripped(_)
        ));

        let blocked = lb
            .check_blocked(&c, root)
            .expect("6th call must be blocked");
        assert_eq!(blocked.data[CIRCUIT_BREAKER_DATA_KEY], true);
        assert_eq!(lb.record(&c, &blocked, root), BreakerAction::None);
        assert!(lb.check_blocked(&c, root).is_some());

        // Different target is not blocked and clears tripped lock.
        let other = call("patch", json!({"path": "b.txt", "old_text": "x"}));
        assert!(lb.check_blocked(&other, root).is_none());
        assert_eq!(
            lb.record(&other, &ToolOutput::ok("ok"), root),
            BreakerAction::None
        );
        assert!(lb.check_blocked(&c, root).is_none());
    }
}
