//! Deterministic per-turn error-loop detector and non-fatal circuit breaker.

use crate::*;

const HINT_THRESHOLD: u32 = 3;
const TRIP_THRESHOLD: u32 = 5;
const CIRCUIT_BREAKER_DATA_KEY: &str = "circuit_breaker";

#[derive(Clone, Debug, PartialEq, Eq)]
struct ErrorSignature {
    tool: String,
    target: Option<String>,
    summary: String,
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
}

impl LoopBreaker {
    pub(crate) fn reset(&mut self) {
        (self.last, self.tripped) = (None, None);
    }
    pub(crate) fn check_blocked(&self, call: &ToolCall, root: &Path) -> Option<ToolOutput> {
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
        if out.data[CIRCUIT_BREAKER_DATA_KEY] == true {
            return BreakerAction::None;
        }
        if !out.is_error {
            self.reset();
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
