//! Shared verification detection, diff hygiene auditing, candidate ranking,
//! and DPO/GRPO preference-pair JSONL persistence.

use crate::redact::{redact_string, scan};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Versioned schema identifier for exported RL preference pairs.
pub const PREFERENCE_SCHEMA: &str = "recode.preference_pair.v1";

const PREFERENCES_FILE: &str = "pairs.jsonl";
const MAX_DIFF_STORED_BYTES: usize = 32 * 1024;
const MAX_OUTPUT_STORED_BYTES: usize = 8 * 1024;
const MAX_PROMPT_STORED_BYTES: usize = 16 * 1024;
const MAX_FINDINGS: usize = 32;

/// One deterministic static-review or adversarial-review finding against a candidate diff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewFinding {
    /// `"security"`, `"bug"`, or `"warning"`.
    pub severity: String,
    pub path: String,
    #[serde(default)]
    pub line: Option<usize>,
    pub title: String,
    pub detail: String,
}

/// Execution, verification, and review record for one candidate trajectory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateTrace {
    pub label: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub diff_added: u64,
    #[serde(default)]
    pub diff_removed: u64,
    /// A check ran on it and passed. Records from before `verify_skipped` can also say so of an
    /// attempt that nothing checked.
    #[serde(default)]
    pub verify_ok: bool,
    /// Nothing checked it, so nobody knows whether it works.
    #[serde(default)]
    pub verify_skipped: bool,
    #[serde(default)]
    pub verify_exit_code: Option<i32>,
    #[serde(default)]
    pub verify_output: String,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub output_excerpt: String,
    #[serde(default)]
    pub review_findings: Vec<ReviewFinding>,
}

impl CandidateTrace {
    /// 0 if its check passed, 1 if nothing checked it, 2 if the check failed.
    fn standing(&self) -> u8 {
        match (self.verify_ok, self.verify_skipped) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        }
    }

    /// Whether checks say that this one works and the other does not. An attempt that nothing
    /// checked neither wins nor loses this way.
    pub fn is_proven_better_than(&self, other: &Self) -> bool {
        (self.standing(), other.standing()) == (0, 2)
    }

    /// Whether a check ran on it and it did not pass.
    pub fn failed_its_check(&self) -> bool {
        self.standing() == 2
    }

    /// Whether the two did equally well in their checks.
    pub fn stands_level_with(&self, other: &Self) -> bool {
        self.standing() == other.standing()
    }
}

/// Paired DPO / GRPO preference record linking a chosen verified trajectory against a rejected one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreferencePair {
    pub schema: String,
    pub id: String,
    pub created_ms: u64,
    /// `"cascade_escalation"`, `"best_of_n"`, or `"human_review"`.
    pub source: String,
    pub prompt: String,
    pub repo_fingerprint: String,
    pub verify_command: String,
    pub chosen: CandidateTrace,
    pub rejected: CandidateTrace,
    #[serde(default)]
    pub human_verdict: Option<String>,
}

/// Truncate `text` at a valid UTF-8 boundary so it never exceeds `max_bytes`.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[truncated]", &text[..end])
}

/// Generate a collision-resistant deterministic identifier for a preference pair.
pub fn make_pair_id(seed: &str, now_ms: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    hasher.update(b":");
    hasher.update(now_ms.to_le_bytes());
    let hex_digest = hex::encode(hasher.finalize());
    format!("pref-{}", &hex_digest[..12])
}

/// Deterministic repository fingerprint combining workspace directory name hash and `HEAD` SHA.
pub fn repo_fingerprint_for(root: &Path) -> String {
    let head = std::process::Command::new("git")
        .args(["-C", &root.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "no-head".to_string());
    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace");
    let digest = hex::encode(Sha256::digest(format!("{name}:{head}").as_bytes()));
    format!("{}:{}", &digest[..12], &head[..head.len().min(12)])
}

/// Count `"security"` or `"bug"` findings on a slice of [`ReviewFinding`].
pub fn count_critical_findings(findings: &[ReviewFinding]) -> usize {
    findings
        .iter()
        .filter(|f| f.severity == "security" || f.severity == "bug")
        .count()
}

/// Auto-detect a deterministic test/verification command from project files and touched paths.
pub fn detect_repo_verify_command(root: &Path, changed_files: &[String]) -> Option<String> {
    let cargo_toml = root.join("Cargo.toml");
    if cargo_toml.is_file() {
        let is_workspace = fs::read_to_string(&cargo_toml)
            .map(|body| body.lines().any(|line| line.trim() == "[workspace]"))
            .unwrap_or(false);
        if is_workspace {
            let crates = detect_touched_cargo_crates(root, changed_files);
            if (1..=3).contains(&crates.len()) {
                let flags = crates
                    .iter()
                    .map(|pkg| format!("-p {pkg}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                return Some(format!("cargo test {flags} --quiet"));
            }
        }
        return Some("cargo test --quiet".to_string());
    }

    if root.join("go.mod").is_file() {
        return Some("go test ./...".to_string());
    }

    if root.join("pyproject.toml").is_file() || root.join("pytest.ini").is_file() {
        return Some("pytest -q".to_string());
    }

    let package_json = root.join("package.json");
    if package_json.is_file()
        && let Ok(raw) = fs::read_to_string(&package_json)
        && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
        && let Some(test_script) = parsed
            .get("scripts")
            .and_then(|s| s.get("test"))
            .and_then(Value::as_str)
    {
        let lower = test_script.trim().to_ascii_lowercase();
        if !lower.is_empty() && !lower.contains("no test specified") {
            return Some("npm test".to_string());
        }
    }

    None
}

fn detect_touched_cargo_crates(root: &Path, changed_files: &[String]) -> Vec<String> {
    let mut packages = BTreeSet::new();
    for raw_rel in changed_files {
        if !raw_rel.ends_with(".rs") {
            continue;
        }
        let abs = root.join(raw_rel);
        let mut cursor = abs.parent();
        while let Some(dir) = cursor {
            if dir == root {
                break;
            }
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file()
                && let Ok(content) = fs::read_to_string(&manifest)
                && let Some(pkg) = parse_cargo_package_name(&content)
            {
                packages.insert(pkg);
                break;
            }
            cursor = dir.parent();
        }
    }
    packages.into_iter().collect()
}

fn parse_cargo_package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for raw in manifest.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package
            && let Some((key, val)) = line.split_once('=')
            && key.trim() == "name"
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty()
                && cleaned
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn parse_hunk_new_start(header: &str) -> Option<usize> {
    let plus_pos = header.find('+')?;
    let after_plus = &header[plus_pos + 1..];
    let digits: String = after_plus
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<usize>().ok()
}

fn is_rust_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("/tests/")
        || lower.starts_with("tests/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("tests.rs")
}

fn is_web_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".js")
        || lower.ends_with(".mjs")
        || lower.ends_with(".cjs")
        || lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".html")
        || lower.ends_with(".htm")
}

fn push_finding(
    out: &mut Vec<ReviewFinding>,
    severity: &str,
    path: &str,
    line: Option<usize>,
    title: &str,
    detail: &str,
) {
    if out.len() >= MAX_FINDINGS {
        return;
    }
    let clean_detail = truncate_utf8_bytes(&redact_string(detail.trim()).0, 240);
    out.push(ReviewFinding {
        severity: severity.to_string(),
        path: if path.is_empty() {
            "(diff)".to_string()
        } else {
            path.to_string()
        },
        line,
        title: title.to_string(),
        detail: clean_detail,
    });
}

/// Inspect a unified diff for secrets, unsafe sinks, non-test panics, unsafe Rust, and debug leftovers.
pub fn audit_diff_hygiene(diff: &str, _changed_files: &[String]) -> Vec<ReviewFinding> {
    let mut findings = Vec::new();
    let mut current_path = String::new();
    let mut next_new_line: Option<usize> = None;
    let mut seen_cfg_test_in_file = false;

    for raw_line in diff.lines() {
        if findings.len() >= MAX_FINDINGS {
            break;
        }
        if let Some(target) = raw_line.strip_prefix("+++ b/") {
            current_path = target.trim().to_string();
            next_new_line = None;
            seen_cfg_test_in_file = false;
            continue;
        }
        if raw_line.starts_with("--- ") || raw_line.starts_with("diff --git ") {
            if raw_line.starts_with("diff --git ") {
                seen_cfg_test_in_file = false;
                next_new_line = None;
            }
            continue;
        }
        if raw_line.starts_with("@@ ") {
            next_new_line = parse_hunk_new_start(raw_line);
            continue;
        }
        if raw_line.starts_with('-') {
            continue;
        }
        if let Some(context) = raw_line.strip_prefix(' ') {
            if context.contains("#[cfg(test)]") {
                seen_cfg_test_in_file = true;
            }
            if let Some(ln) = next_new_line.as_mut() {
                *ln += 1;
            }
            continue;
        }
        let Some(added) = raw_line.strip_prefix('+') else {
            continue;
        };
        let line_no = next_new_line;
        if let Some(ln) = next_new_line.as_mut() {
            *ln += 1;
        }
        if added.contains("#[cfg(test)]") {
            seen_cfg_test_in_file = true;
        }

        if !scan(&Value::String(added.to_string())).is_empty() {
            push_finding(
                &mut findings,
                "security",
                &current_path,
                line_no,
                "Potential secret in added diff",
                added,
            );
        }

        if is_web_path(&current_path)
            && (added.contains("innerHTML")
                || added.contains("outerHTML")
                || added.contains("document.write(")
                || added.contains("eval("))
        {
            push_finding(
                &mut findings,
                "security",
                &current_path,
                line_no,
                "Unsafe DOM / eval sink",
                added,
            );
        }

        if current_path.ends_with(".rs") {
            if (added.contains(".unwrap()") || added.contains(".expect("))
                && !is_rust_test_path(&current_path)
                && !seen_cfg_test_in_file
            {
                push_finding(
                    &mut findings,
                    "bug",
                    &current_path,
                    line_no,
                    "Panic-prone unwrap/expect in non-test Rust",
                    added,
                );
            }
            let trimmed = added.trim();
            if (trimmed.contains("unsafe {")
                || trimmed.starts_with("unsafe fn ")
                || trimmed.contains(" unsafe fn "))
                && !trimmed.starts_with("//")
            {
                push_finding(
                    &mut findings,
                    "security",
                    &current_path,
                    line_no,
                    "Unsafe Rust block added",
                    added,
                );
            }
        }

        let trimmed = added.trim();
        let is_comment = trimmed.starts_with("//") || trimmed.starts_with('#');
        if (!is_comment && (added.contains("dbg!(") || added.contains("console.log(")))
            || trimmed.contains("TODO")
            || trimmed.contains("FIXME")
        {
            push_finding(
                &mut findings,
                "warning",
                &current_path,
                line_no,
                "Debug trace or leftover marker",
                added,
            );
        }
    }

    findings
}

/// Rank candidate trajectories best-first and return their original slice indices.
///
/// Order:
/// 1. A check that passed, before no check, before a check that failed
/// 2. Critical findings (`"security"` / `"bug"`) ascending
/// 3. Non-empty diff before empty no-op diff
/// 4. Total findings ascending
/// 5. Diff churn (`diff_added + diff_removed`) ascending (parsimony)
/// 6. `elapsed_ms` ascending
/// 7. Original index ascending (deterministic tie-break)
pub fn rank_candidates(candidates: &[CandidateTrace]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..candidates.len()).collect();
    indices.sort_by_key(|&idx| {
        let c = &candidates[idx];
        let critical = count_critical_findings(&c.review_findings);
        let non_empty_diff = !c.changed_files.is_empty() || !c.diff.trim().is_empty();
        let warnings = c.review_findings.len().saturating_sub(critical);
        let churn = c.diff_added.saturating_add(c.diff_removed);
        (
            c.standing(),
            critical,
            !non_empty_diff,
            warnings,
            churn,
            c.elapsed_ms,
            idx,
        )
    });
    indices
}

/// Resolve the local preference store root (`RECODE_PREFERENCES_DIR` override or `<data_dir>/preferences`).
pub fn resolve_preferences_dir(data_dir: &Path) -> PathBuf {
    if let Some(custom) = std::env::var_os("RECODE_PREFERENCES_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return custom;
    }
    data_dir.join("preferences")
}

/// Scrub secrets and bound oversized fields inside one [`CandidateTrace`].
pub fn sanitize_candidate_trace(candidate: &CandidateTrace) -> CandidateTrace {
    let mut findings = Vec::with_capacity(candidate.review_findings.len().min(MAX_FINDINGS));
    for f in candidate.review_findings.iter().take(MAX_FINDINGS) {
        findings.push(ReviewFinding {
            severity: f.severity.clone(),
            path: redact_string(&f.path).0,
            line: f.line,
            title: redact_string(&f.title).0,
            detail: truncate_utf8_bytes(&redact_string(&f.detail).0, 240),
        });
    }
    CandidateTrace {
        label: redact_string(&candidate.label).0,
        provider: candidate.provider.as_ref().map(|p| redact_string(p).0),
        model: candidate.model.as_ref().map(|m| redact_string(m).0),
        diff: truncate_utf8_bytes(&redact_string(&candidate.diff).0, MAX_DIFF_STORED_BYTES),
        changed_files: candidate
            .changed_files
            .iter()
            .map(|p| redact_string(p).0)
            .collect(),
        diff_added: candidate.diff_added,
        diff_removed: candidate.diff_removed,
        verify_ok: candidate.verify_ok,
        verify_skipped: candidate.verify_skipped,
        verify_exit_code: candidate.verify_exit_code,
        verify_output: truncate_utf8_bytes(
            &redact_string(&candidate.verify_output).0,
            MAX_OUTPUT_STORED_BYTES,
        ),
        elapsed_ms: candidate.elapsed_ms,
        output_excerpt: truncate_utf8_bytes(
            &redact_string(&candidate.output_excerpt).0,
            MAX_OUTPUT_STORED_BYTES,
        ),
        review_findings: findings,
    }
}

/// Sanitize and append one [`PreferencePair`] as a JSON line in `<pref_dir>/pairs.jsonl`.
pub fn append_preference_pair(pref_dir: &Path, pair: &PreferencePair) -> Result<PathBuf, String> {
    fs::create_dir_all(pref_dir)
        .map_err(|err| format!("Failed creating preferences directory: {err}"))?;
    let clean = PreferencePair {
        schema: PREFERENCE_SCHEMA.to_string(),
        id: pair.id.clone(),
        created_ms: pair.created_ms,
        source: pair.source.clone(),
        prompt: truncate_utf8_bytes(&redact_string(&pair.prompt).0, MAX_PROMPT_STORED_BYTES),
        repo_fingerprint: redact_string(&pair.repo_fingerprint).0,
        verify_command: truncate_utf8_bytes(&redact_string(&pair.verify_command).0, 1024),
        chosen: sanitize_candidate_trace(&pair.chosen),
        rejected: sanitize_candidate_trace(&pair.rejected),
        human_verdict: pair.human_verdict.as_ref().map(|v| redact_string(v).0),
    };
    let line = serde_json::to_string(&clean)
        .map_err(|err| format!("Failed serializing preference pair: {err}"))?;
    let path = pref_dir.join(PREFERENCES_FILE);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|err| format!("Failed opening preference store: {err}"))?;
    writeln!(file, "{line}").map_err(|err| format!("Failed writing preference pair: {err}"))?;
    Ok(path)
}

/// Read up to `limit` valid [`PreferencePair`] entries from `<pref_dir>/pairs.jsonl`.
pub fn read_preference_pairs(pref_dir: &Path, limit: usize) -> Result<Vec<PreferencePair>, String> {
    let path = pref_dir.join(PREFERENCES_FILE);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| format!("Failed reading preference store: {err}"))?;
    let mut pairs = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(pair) = serde_json::from_str::<PreferencePair>(trimmed) {
            pairs.push(pair);
            if limit > 0 && pairs.len() >= limit {
                break;
            }
        }
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_candidate(
        label: &str,
        verify_ok: bool,
        churn: u64,
        elapsed_ms: u64,
        findings: Vec<ReviewFinding>,
    ) -> CandidateTrace {
        CandidateTrace {
            label: label.to_string(),
            diff: "+fn ok() {}\n".to_string(),
            changed_files: vec!["src/lib.rs".to_string()],
            diff_added: churn,
            diff_removed: 0,
            verify_ok,
            elapsed_ms,
            review_findings: findings,
            ..CandidateTrace::default()
        }
    }

    /// The smaller change nobody checked used to win over the larger one that passed.
    #[test]
    fn no_check_ranks_between_a_passed_and_a_failed_one() {
        let failed = make_candidate("failed", false, 1, 1, vec![]);
        let mut unchecked = make_candidate("unchecked", false, 2, 2, vec![]);
        unchecked.verify_skipped = true;
        let passed = make_candidate("passed", true, 900, 9000, vec![]);
        let all = [failed.clone(), unchecked.clone(), passed.clone()];
        assert_eq!(rank_candidates(&all), [2, 1, 0]);

        assert!(passed.is_proven_better_than(&failed));
        assert!(!passed.is_proven_better_than(&unchecked));
        assert!(!unchecked.is_proven_better_than(&failed));
        assert!(failed.failed_its_check() && !unchecked.failed_its_check());
        assert!(sanitize_candidate_trace(&unchecked).verify_skipped);
        // A record from before the field existed still loads.
        let old: CandidateTrace =
            serde_json::from_str(r#"{"label":"old","verify_ok":true}"#).unwrap();
        assert!(old.verify_ok && !old.verify_skipped);
    }

    #[test]
    fn rank_candidates_prefers_verified_clean_parsimonious_candidate() {
        let sec = ReviewFinding {
            severity: "security".to_string(),
            path: "src/lib.rs".to_string(),
            line: Some(1),
            title: "unsafe".to_string(),
            detail: "unsafe".to_string(),
        };
        let warn = ReviewFinding {
            severity: "warning".to_string(),
            path: "src/lib.rs".to_string(),
            line: Some(2),
            title: "todo".to_string(),
            detail: "TODO".to_string(),
        };
        let candidates = vec![
            make_candidate("failed-fast", false, 2, 100, vec![]),
            make_candidate("verified-huge", true, 50, 200, vec![]),
            make_candidate("verified-security", true, 3, 50, vec![sec]),
            make_candidate("verified-warn", true, 4, 80, vec![warn]),
            make_candidate("verified-clean-small", true, 8, 300, vec![]),
        ];

        let order = rank_candidates(&candidates);
        assert_eq!(candidates[order[0]].label, "verified-clean-small");
        assert_eq!(candidates[order[1]].label, "verified-huge");
        assert_eq!(candidates[order[2]].label, "verified-warn");
        assert_eq!(candidates[order[3]].label, "verified-security");
        assert_eq!(candidates[order[4]].label, "failed-fast");
    }

    #[test]
    fn audit_diff_hygiene_flags_secrets_unsafe_sinks_and_non_test_unwrap() {
        let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,0 +11,4 @@
+let val = maybe.unwrap();
+let token = \"sk-ant-api03-1234567890abcdefghijklmnopqrstuvwxyzABCD\";
+unsafe { std::ptr::null::<u8>().read(); }
diff --git a/crates/app/tests/basic.rs b/crates/app/tests/basic.rs
--- a/crates/app/tests/basic.rs
+++ b/crates/app/tests/basic.rs
@@ -1,0 +2,1 @@
+let ok = parse().unwrap();
diff --git a/ui/app.js b/ui/app.js
--- a/ui/app.js
+++ b/ui/app.js
@@ -5,0 +6,2 @@
+node.innerHTML = userInput;
+console.log('debug');
";
        let findings = audit_diff_hygiene(diff, &[]);
        assert!(findings.iter().any(
            |f| f.title == "Panic-prone unwrap/expect in non-test Rust" && f.severity == "bug"
        ));
        assert!(
            !findings
                .iter()
                .any(|f| f.path == "crates/app/tests/basic.rs")
        );
        assert!(
            findings
                .iter()
                .any(|f| f.title == "Potential secret in added diff"
                    && f.severity == "security"
                    && !f.detail.contains("sk-ant-api03-1234567890"))
        );
        assert!(
            findings
                .iter()
                .any(|f| f.title == "Unsafe Rust block added" && f.severity == "security")
        );
        assert!(
            findings
                .iter()
                .any(|f| f.title == "Unsafe DOM / eval sink" && f.severity == "security")
        );
        assert!(findings.iter().any(|f| f.severity == "warning"));
    }

    #[test]
    fn detect_repo_verify_command_handles_rust_python_go_node() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("rust_ws");
        fs::create_dir_all(ws.join("crates/core/src")).unwrap();
        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/core\"]\n",
        )
        .unwrap();
        fs::write(
            ws.join("crates/core/Cargo.toml"),
            "[package]\nname = \"demo-core\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert_eq!(
            detect_repo_verify_command(&ws, &["crates/core/src/lib.rs".to_string()]),
            Some("cargo test -p demo-core --quiet".to_string())
        );

        let py = dir.path().join("py_repo");
        fs::create_dir_all(&py).unwrap();
        fs::write(py.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
        assert_eq!(
            detect_repo_verify_command(&py, &[]),
            Some("pytest -q".to_string())
        );

        let go = dir.path().join("go_repo");
        fs::create_dir_all(&go).unwrap();
        fs::write(go.join("go.mod"), "module example.com/demo\n").unwrap();
        assert_eq!(
            detect_repo_verify_command(&go, &[]),
            Some("go test ./...".to_string())
        );

        let js = dir.path().join("js_repo");
        fs::create_dir_all(&js).unwrap();
        fs::write(
            js.join("package.json"),
            r#"{"scripts":{"test":"node --test"}}"#,
        )
        .unwrap();
        assert_eq!(
            detect_repo_verify_command(&js, &[]),
            Some("npm test".to_string())
        );
    }

    #[test]
    fn append_and_read_preference_pairs_redacts_secrets() {
        let dir = tempdir().unwrap();
        let secret_key = "sk-ant-api03-secretvalue1234567890abcdefghijklmnop";
        let pair = PreferencePair {
            schema: PREFERENCE_SCHEMA.to_string(),
            id: make_pair_id("seed-1", 1_700_000_000_000),
            created_ms: 1_700_000_000_000,
            source: "cascade_escalation".to_string(),
            prompt: format!("Fix auth with key {secret_key}"),
            repo_fingerprint: "repo123".to_string(),
            verify_command: "cargo test --quiet".to_string(),
            chosen: CandidateTrace {
                label: "strong".to_string(),
                verify_ok: true,
                diff: "+pub fn fixed() {}\n".to_string(),
                changed_files: vec!["src/lib.rs".to_string()],
                diff_added: 1,
                ..CandidateTrace::default()
            },
            rejected: CandidateTrace {
                label: "fast".to_string(),
                verify_ok: false,
                verify_output: format!("Failed using {secret_key}"),
                ..CandidateTrace::default()
            },
            human_verdict: None,
        };

        let written = append_preference_pair(dir.path(), &pair).unwrap();
        assert!(written.is_file());
        let raw = fs::read_to_string(&written).unwrap();
        assert!(!raw.contains(secret_key));

        let loaded = read_preference_pairs(dir.path(), 50).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, pair.id);
        assert!(loaded[0].chosen.verify_ok);
        assert!(!loaded[0].rejected.verify_output.contains(secret_key));
    }
}
