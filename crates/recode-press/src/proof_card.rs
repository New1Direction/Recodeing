//! Verified Proof Cards published into Pressings on Walk Away run completion or halt.
//!
//! Every Proof Card is scrubbed of what has the shape of a secret, by the shared rules in
//! `recode_tape::redact`, and of the names of home folders before it is serialized to HTML, JSON, or PNG.
//!
//! Limit: a secret that has no known shape and stands beside no name such as `token` stays.

use crate::proof_png::render_proof_card_png_pre_redacted;
use crate::{Kind, NewFile, Press, PressError, PublishRequest, Published};
use recode_core::dollars::{Digits, dollars, dollars_change};
use recode_core::walkaway::{
    ClimbArmScore, ProofCardPayload, RaceComparisonPayload, WalkAwayRunState, tests_line,
};
use recode_tape::redact::redact_strict;
use std::borrow::Cow;

/// `input` without anything that has the shape of a secret ([`redact_strict`]) and with `~` for each home folder.
pub fn redact_proof_text(input: &str) -> String {
    redact_strict(&redact_user_paths_cow(Cow::Borrowed(input)))
}

/// Return a deep copy of `card` with every human-visible text field scrubbed of secrets and
/// absolute user home paths.
pub fn redact_proof_card(card: &ProofCardPayload) -> ProofCardPayload {
    let mut clean = card.clone();
    clean.title = redact_proof_text(&clean.title);
    clean.branch = redact_proof_text(&clean.branch);
    clean.provider = redact_proof_text(&clean.provider);
    clean.model = redact_proof_text(&clean.model);
    clean.diff_excerpt = redact_proof_text(&clean.diff_excerpt);
    clean.tests_status = redact_proof_text(&clean.tests_status);
    clean.changed_files = clean
        .changed_files
        .iter()
        .map(|f| redact_proof_text(f))
        .collect();
    if let Some(race) = clean.race.as_mut() {
        for arm in &mut race.arms {
            for text in [&mut arm.check_command, &mut arm.check_note] {
                *text = text.as_deref().map(redact_proof_text);
            }
            arm.provider = redact_proof_text(&arm.provider);
            arm.model = redact_proof_text(&arm.model);
            arm.branch = redact_proof_text(&arm.branch);
            arm.worktree_path = redact_proof_text(&arm.worktree_path);
        }
    }
    clean
}

/// Publish a redacted Proof Card (sandboxed HTML + JSON + retina PNG) as a new Pressing.
pub fn publish_proof_card(
    press: &Press,
    card: &ProofCardPayload,
) -> Result<(Published, Vec<u8>), PressError> {
    let clean = redact_proof_card(card);
    let html = render_proof_card_html_pre_redacted(&clean);
    let png = render_proof_card_png_pre_redacted(&clean);
    let json = serde_json::to_vec_pretty(&clean)
        .map_err(|e| PressError::Invalid(format!("failed to serialize proof card json: {e}")))?;

    let title_single_line = clean
        .title
        .replace(['\r', '\n', '\0'], " ")
        .trim()
        .chars()
        .take(100)
        .collect::<String>();
    let title = if title_single_line.is_empty() {
        format!("Proof Card {}", clean.run_id)
    } else {
        format!("Proof: {title_single_line}")
    };

    let published = press.publish(PublishRequest {
        id: None,
        base_version: None,
        title: Some(title),
        icon: Some("shield".to_string()),
        kind: Kind::Page,
        label: format!("walkaway-{}", clean.state.as_str().to_ascii_lowercase()),
        author: "recode-walkaway".to_string(),
        files: vec![
            NewFile {
                path: "index.html".to_string(),
                bytes: html.into_bytes(),
            },
            NewFile {
                path: "proof-card.json".to_string(),
                bytes: json,
            },
            NewFile {
                path: "proof-card.png".to_string(),
                bytes: png.clone(),
            },
        ],
        remove: Vec::new(),
    })?;
    Ok((published, png))
}

/// Render a dark, high-contrast, CSP-safe Pressings HTML document for a verified Proof Card.
pub fn render_proof_card_html(card: &ProofCardPayload) -> String {
    let clean = redact_proof_card(card);
    render_proof_card_html_pre_redacted(&clean)
}

fn render_proof_card_html_pre_redacted(clean: &ProofCardPayload) -> String {
    let state_class = match clean.state {
        WalkAwayRunState::Completed => "ok",
        WalkAwayRunState::FuseBlown => "warn",
        WalkAwayRunState::Failed | WalkAwayRunState::Cancelled => "bad",
        WalkAwayRunState::Running | WalkAwayRunState::Resumed => "info",
    };
    let spend_text = spend_of_cap(clean, "unknown");
    let duration_text = format_duration_ms(clean.duration_ms);
    let tests_text = tests_line(&clean.tests_status, clean.tests_passed, clean.tests_failed);
    let egress_text = format!(
        "{} allowed · {} blocked{}",
        clean.egress_allowed,
        clean.egress_blocked,
        if clean.gate_blocked > 0 {
            format!(" · {} gated", clean.gate_blocked)
        } else {
            String::new()
        }
    );

    let race_section = clean
        .race
        .as_ref()
        .map(render_race_html)
        .unwrap_or_default();

    let files_html = if clean.changed_files.is_empty() {
        "<li class=\"muted\">No modified files recorded</li>".to_string()
    } else {
        clean
            .changed_files
            .iter()
            .take(16)
            .map(|f| format!("<li><code>{}</code></li>", escape_html(f)))
            .collect::<Vec<_>>()
            .join("")
    };

    let diff_lines_html = if clean.diff_excerpt.trim().is_empty() {
        "<div class=\"muted\">No diff excerpt available.</div>".to_string()
    } else {
        clean
            .diff_excerpt
            .lines()
            .take(40)
            .map(|line| {
                let cls = if line.starts_with('+') && !line.starts_with("+++") {
                    "diff-add"
                } else if line.starts_with('-') && !line.starts_with("---") {
                    "diff-del"
                } else if line.starts_with("@@") {
                    "diff-hunk"
                } else {
                    "diff-ctx"
                };
                format!("<div class=\"{cls}\">{}</div>", escape_html(line))
            })
            .collect::<Vec<_>>()
            .join("")
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="dark">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>Proof Card · {title}</title>
<style>
:root {{
  color-scheme: dark;
  --bg: #0b0f17; --card: #121926; --panel: #172030; --border: #26344a;
  --fg: #f8fafc; --muted: #94a3b8; --ok: #10b981; --warn: #f59e0b; --bad: #ef4444; --info: #38bdf8;
}}
* {{ box-sizing: border-box; }}
body {{
  margin: 0; padding: 24px; background: var(--bg); color: var(--fg);
  font: 14px/1.5 -apple-system, BlinkMacSystemFont, "SF Pro Text", system-ui, sans-serif;
}}
.card {{
  max-width: 960px; margin: 0 auto; background: var(--card); border: 1px solid var(--border);
  border-radius: 16px; overflow: hidden; box-shadow: 0 24px 64px rgba(0,0,0,0.45);
}}
.header {{
  padding: 22px 26px; display: flex; justify-content: space-between; align-items: flex-start;
  gap: 16px; border-bottom: 1px solid var(--border); background: linear-gradient(135deg,#131d2e,#0e1522);
}}
.kicker {{ font-size: 11px; letter-spacing: 0.12em; text-transform: uppercase; color: var(--info); font-weight: 700; }}
h1 {{ margin: 6px 0 4px; font-size: 20px; line-height: 1.25; }}
.meta {{ color: var(--muted); font-size: 12px; display: flex; flex-wrap: wrap; gap: 12px; }}
.badge {{
  padding: 5px 12px; border-radius: 999px; font-size: 11px; font-weight: 700; letter-spacing: 0.08em;
  border: 1px solid currentColor; white-space: nowrap;
}}
.badge.ok {{ color: var(--ok); background: rgba(16,185,129,0.12); }}
.badge.warn {{ color: var(--warn); background: rgba(245,158,11,0.12); }}
.badge.bad {{ color: var(--bad); background: rgba(239,68,68,0.12); }}
.badge.info {{ color: var(--info); background: rgba(56,189,248,0.12); }}
.receipt {{
  display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px;
  padding: 16px 26px; background: var(--panel); border-bottom: 1px solid var(--border);
}}
.metric {{ background: rgba(11,15,23,0.65); border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px; }}
.metric-label {{ font-size: 11px; color: var(--muted); text-transform: uppercase; letter-spacing: 0.06em; }}
.metric-val {{ font-size: 15px; font-weight: 700; margin-top: 3px; font-variant-numeric: tabular-nums; }}
.body {{ padding: 20px 26px; display: grid; gap: 18px; }}
.section-title {{ font-size: 12px; text-transform: uppercase; letter-spacing: 0.08em; color: var(--muted); margin: 0 0 8px; }}
.files {{ list-style: none; padding: 0; margin: 0; display: flex; flex-wrap: wrap; gap: 8px; }}
.files li code {{ background: var(--panel); border: 1px solid var(--border); padding: 3px 8px; border-radius: 6px; font-size: 12px; }}
.diff {{
  background: #090d14; border: 1px solid var(--border); border-radius: 10px; padding: 12px;
  font: 12px/1.45 ui-monospace, SFMono-Regular, Menlo, monospace; overflow-x: auto;
}}
.diff-add {{ color: #34d399; background: rgba(16,185,129,0.08); }}
.diff-del {{ color: #f87171; background: rgba(239,68,68,0.08); }}
.diff-hunk {{ color: #38bdf8; }}
.diff-ctx {{ color: #cbd5e1; }}
.race-grid {{ display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }}
.arm {{ background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 12px; }}
.arm.winner {{ border-color: var(--ok); box-shadow: inset 0 0 0 1px rgba(16,185,129,0.35); }}
.muted {{ color: var(--muted); }}
.footer {{
  padding: 12px 26px; border-top: 1px solid var(--border); font-size: 11px; color: var(--muted);
  display: flex; justify-content: space-between; align-items: center;
}}
@media (max-width: 720px) {{ .receipt, .race-grid {{ grid-template-columns: 1fr; }} }}
</style>
</head>
<body>
<article class="card">
  <header class="header">
    <div>
      <div class="kicker">RECODEING · VERIFIED WALK AWAY PROOF CARD</div>
      <h1>{title}</h1>
      <div class="meta">
        <span>Run <code>{run_id}</code></span>
        <span>Branch <code>{branch}</code></span>
        <span>Provider <code>{provider}/{model}</code></span>
        <span>Diff <code>+{diff_added} / -{diff_removed}</code></span>
      </div>
    </div>
    <span class="badge {state_class}">{state_label}</span>
  </header>
  <section class="receipt" aria-label="Verified Receipt">
    <div class="metric"><div class="metric-label">Spend (Kernel Cap)</div><div class="metric-val">{spend_text}</div></div>
    <div class="metric"><div class="metric-label">Duration</div><div class="metric-val">{duration_text}</div></div>
    <div class="metric"><div class="metric-label">Tests</div><div class="metric-val">{tests_text}</div></div>
    <div class="metric"><div class="metric-label">Egress (orbd)</div><div class="metric-val">{egress_text}</div></div>
  </section>
  <main class="body">
    {race_section}
    <section>
      <h2 class="section-title">Changed Files ({file_count})</h2>
      <ul class="files">{files_html}</ul>
    </section>
    <section>
      <h2 class="section-title">Structured Diff Preview</h2>
      <div class="diff">{diff_lines_html}</div>
    </section>
  </main>
  <footer class="footer">
    <span>Contract: {contract} · Secret-Scrubbed Receipt</span>
    <span><a href="proof-card.png" target="_blank" style="color:#38bdf8;text-decoration:none">Open Retina PNG</a></span>
  </footer>
</article>
</body>
</html>
"#,
        title = escape_html(&clean.title),
        run_id = escape_html(&clean.run_id),
        branch = escape_html(&clean.branch),
        provider = escape_html(&clean.provider),
        model = escape_html(&clean.model),
        diff_added = clean.diff_added,
        diff_removed = clean.diff_removed,
        state_class = state_class,
        state_label = clean.state.as_str(),
        spend_text = escape_html(&spend_text),
        duration_text = escape_html(&duration_text),
        tests_text = escape_html(&tests_text),
        egress_text = escape_html(&egress_text),
        race_section = race_section,
        file_count = clean.changed_files.len(),
        files_html = files_html,
        diff_lines_html = diff_lines_html,
        contract = escape_html(&clean.contract),
    )
}

fn render_race_html(race: &RaceComparisonPayload) -> String {
    let cards = race
        .arms
        .iter()
        .map(render_arm_html)
        .collect::<Vec<_>>()
        .join("");
    let delta = format!(
        "Cost delta: {} · Latency delta: {}",
        race.cost_delta_micro_usd
            .map(|delta| dollars_change(delta, Digits::Cents))
            .unwrap_or_else(|| "n/a".to_string()),
        race.latency_delta_ms
            .map(|d| format!("{d:+}ms"))
            .unwrap_or_else(|| "n/a".to_string())
    );
    format!(
        "<section><h2 class=\"section-title\">Climb Race Mode Comparison ({})</h2><div class=\"race-grid\">{}</div></section>",
        escape_html(&delta),
        cards
    )
}

fn render_arm_html(arm: &ClimbArmScore) -> String {
    let score = arm
        .climb_score
        .map(|s| format!("{s:.1}/100"))
        .unwrap_or_else(|| "unscored".to_string());
    let spend = arm
        .spent_micro_usd
        .map(|spent| dollars(spent, Digits::Cents))
        .unwrap_or_else(|| "unknown".to_string());
    let cls = if arm.winner { "arm winner" } else { "arm" };
    let crown = match arm.crown() {
        "" => String::new(),
        crown => format!(" · {crown}"),
    };
    format!(
        "<div class=\"{cls}\"><strong>{}/{}</strong><span class=\"muted\">{crown}</span>\
         <div class=\"meta\" style=\"margin-top:6px\"><span>Climb: <strong>{score}</strong></span>\
         <span>Spend: {}</span><span>Time: {}</span>\
         <span>Tests: {}</span><span>Diff: +{}/-{}</span></div></div>",
        escape_html(&arm.provider),
        escape_html(&arm.model),
        escape_html(&spend),
        escape_html(&format_duration_ms(arm.duration_ms)),
        escape_html(&arm.tests_line()),
        arm.diff_added,
        arm.diff_removed,
    )
}

pub(crate) fn format_duration_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", (ms as f64) / 1000.0)
    } else {
        let secs = ms / 1_000;
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

/// What a run spent and its cap: `$1.84 / $5.00`. `unknown` is the word for a cost nobody knows.
pub(crate) fn spend_of_cap(card: &ProofCardPayload, unknown: &str) -> String {
    let spent = card.spent_micro_usd.map_or_else(
        || unknown.to_string(),
        |spent| dollars(spent, Digits::Cents),
    );
    format!("{spent} / {}", dollars(card.cap_micro_usd, Digits::Exact))
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn redact_user_paths_cow(mut cur: Cow<'_, str>) -> Cow<'_, str> {
    if cur.contains("/Users/") {
        cur = Cow::Owned(replace_path_prefix(&cur, "/Users/", "~/"));
    }
    if cur.contains("/home/") {
        cur = Cow::Owned(replace_path_prefix(&cur, "/home/", "~/"));
    }
    if cur.contains("C:\\Users\\") {
        cur = Cow::Owned(replace_windows_user_path(&cur));
    }
    cur
}

fn replace_path_prefix(input: &str, prefix: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + prefix.len()..];
        let seg_len = after
            .bytes()
            .take_while(|b| {
                !matches!(
                    b,
                    b'/' | b'\\'
                        | b' '
                        | b'\t'
                        | b'\n'
                        | b'\r'
                        | b'"'
                        | b'\''
                        | b':'
                        | b';'
                        | b')'
                        | b']'
                )
            })
            .count();
        if seg_len > 0 {
            let after_seg = &after[seg_len..];
            if let Some(stripped) = after_seg.strip_prefix('/') {
                out.push_str(replacement);
                rest = stripped;
            } else {
                out.push_str(replacement.trim_end_matches('/'));
                rest = after_seg;
            }
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn replace_windows_user_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let prefix = "C:\\Users\\";
    while let Some(idx) = rest.find(prefix) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + prefix.len()..];
        let seg_len = after
            .bytes()
            .take_while(|b| {
                !matches!(
                    b,
                    b'\\' | b'/' | b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\''
                )
            })
            .count();
        if seg_len > 0 {
            let after_seg = &after[seg_len..];
            if let Some(stripped) = after_seg.strip_prefix('\\') {
                out.push_str("~\\");
                rest = stripped;
            } else {
                out.push('~');
                rest = after_seg;
            }
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::walkaway::PROOF_CARD_CONTRACT;

    #[test]
    fn redacts_api_keys_auth_headers_and_local_home_paths() {
        let raw = "ANTHROPIC_API_KEY=sk-ant-api03-secretvalue1234567890 \
                   Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig \
                   AWS=AKIAIOSFODNN7EXAMPLE \
                   path=/Users/alice/dev/Recodeing/src/main.rs \
                   linux=/home/bob/work/app.rs";
        let scrubbed = redact_proof_text(raw);
        assert!(!scrubbed.contains("sk-ant-api03"));
        assert!(!scrubbed.contains("eyJhbGciOi"));
        assert!(!scrubbed.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(!scrubbed.contains("/Users/alice"));
        assert!(!scrubbed.contains("/home/bob"));
        assert!(scrubbed.contains("~/dev/Recodeing/src/main.rs"));
        assert!(scrubbed.contains("~/work/app.rs"));
    }

    #[test]
    fn hides_what_every_shared_case_says() {
        let cases = include_str!("../../recode-tape/tests/recode-redact-v1.json");
        let cases: serde_json::Value = serde_json::from_str(cases).unwrap();
        for case in cases["strict_cases"].as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            let expected = case["output"].as_str().unwrap_or(input);
            assert_eq!(redact_proof_text(input), expected, "{}", case["name"]);
        }
    }

    #[test]
    fn hides_keys_of_other_services_and_a_password_beside_its_name() {
        for (before, secret) in [
            ("password=", "hunter2"),
            ("", "sk_live_0123456789abcdef"),
            ("", "glpat-0123456789abcdef"),
            ("", "npm_0123456789abcdefghij"),
            ("", "hf_0123456789abcdefghij"),
            ("postgres://", "app:hunter2@db.invalid/app"),
        ] {
            let shown = redact_proof_text(&format!("see {before}{secret} here"));
            let hidden = secret.split('@').next().unwrap();
            assert!(!shown.contains(hidden), "{shown}");
            assert!(
                shown.starts_with(&format!("see {before}[REDACTED:")),
                "{shown}"
            );
            assert!(shown.ends_with(" here"), "{shown}");
        }
    }

    #[test]
    fn hides_a_secret_that_has_a_home_folder_in_or_beside_it() {
        for (input, shown) in [
            ("token=/home/bob/a1b2c3", "token=[REDACTED:named_secret]"),
            (
                "/Users/bob/x?token=a1b2c3",
                "~/x?token=[REDACTED:named_secret]",
            ),
            (
                "C:\\Users\\bob\\.env: npm_0123456789abcdefghij",
                "~\\.env: [REDACTED:service_token]",
            ),
        ] {
            assert_eq!(redact_proof_text(input), shown);
        }
    }

    #[test]
    fn publish_proof_card_creates_valid_pressing_with_png_and_no_leaks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let press = Press::open(dir.path()).expect("open press");
        let card = ProofCardPayload {
            contract: PROOF_CARD_CONTRACT.to_string(),
            run_id: "wa-test-1".to_string(),
            title: "Fix auth token handling for /Users/secretuser/repo".to_string(),
            branch: "recode/fix-auth-wa1".to_string(),
            provider: "claude".to_string(),
            model: "sonnet-4".to_string(),
            state: WalkAwayRunState::Completed,
            preview_kind: "diff_summary".to_string(),
            pressing_id: None,
            pressing_url: None,
            changed_files: vec!["src/auth.rs".to_string()],
            diff_added: 18,
            diff_removed: 4,
            diff_excerpt: "+const DEMO: &str = \"sk-ant-1234567890abcdef\";\n".to_string(),
            spent_micro_usd: Some(1_840_000),
            cap_micro_usd: 5_000_000,
            duration_ms: 14_200,
            tests_passed: 12,
            tests_failed: 0,
            tests_status: "passed".to_string(),
            egress_allowed: 2,
            egress_blocked: 1,
            gate_blocked: 0,
            race: None,
            generated_ms: 1_700_000_000_000,
        };
        let (published, png) = publish_proof_card(&press, &card).expect("publish");
        assert_eq!(published.version, 1);
        assert_eq!(published.files, 3);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        let html_part = press
            .read_text(&published.id, Some(1), "index.html", 1, 500)
            .expect("read index.html");
        assert!(!html_part.text.contains("sk-ant-1234567890abcdef"));
        assert!(!html_part.text.contains("/Users/secretuser"));
        assert!(html_part.text.contains("$1.84 / $5.00"));
        assert!(html_part.text.contains("2 allowed"));

        // A small cost is not shown as nothing, and a cap is shown as it is.
        let race = serde_json::json!({
            "race_id": "race-1", "cost_delta_micro_usd": -9_000, "latency_delta_ms": null,
            "winner_run_id": null, "discarded_run_ids": [],
            "arms": [{
                "run_id": "wa-a", "provider": "claude", "model": "sonnet-4", "branch": "recode/a",
                "worktree_path": "wt-a", "tests_passed": 0, "tests_failed": 0, "duration_ms": 0,
                "spent_micro_usd": 50, "diff_files": 0, "diff_added": 0, "diff_removed": 0,
                "egress_allowed": 0, "egress_blocked": 0, "winner": false,
            }],
        });
        let small = ProofCardPayload {
            spent_micro_usd: Some(9_000),
            cap_micro_usd: 2_005_000,
            race: Some(serde_json::from_value(race).unwrap()),
            ..card.clone()
        };
        let html = render_proof_card_html(&small);
        assert!(html.contains("$0.0090 / $2.005"), "{html}");
        assert!(html.contains("Spend: &lt;$0.0001<"), "{html}");
        assert!(html.contains("Cost delta: -$0.0090 "), "{html}");
        let unknown = ProofCardPayload {
            spent_micro_usd: None,
            ..card
        };
        assert!(render_proof_card_html(&unknown).contains("unknown / $5.00"));
    }
}
