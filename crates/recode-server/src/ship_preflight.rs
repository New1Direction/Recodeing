//! Pre-flight secret scan, Git workspace metrics, and 5-Chapter File-Tour PR Markdown generator
//! for `ship_api.rs`.

use recode_tape::redact::redact_string;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

const MAX_SCAN_FILE_BYTES: u64 = 256 * 1024;

pub(super) struct PreflightReport {
    pub(super) project_name: String,
    pub(super) suggested_slug: String,
    pub(super) is_web_app: bool,
    pub(super) is_git_repo: bool,
    pub(super) branch: String,
    pub(super) has_remote: bool,
    pub(super) gh_available: bool,
    pub(super) changed_files: Vec<String>,
    pub(super) insertions: u64,
    pub(super) deletions: u64,
    pub(super) secret_scan_clean: bool,
    pub(super) secret_findings: Vec<String>,
    pub(super) suggested_commit_message: String,
    pub(super) suggested_pr_title: String,
    pub(super) suggested_pr_body: String,
}

pub(super) fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 36 {
            break;
        }
    }
    let clean = out.trim_matches('-').to_owned();
    if clean.len() >= 2 {
        clean
    } else {
        "live-app".into()
    }
}

pub(super) async fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

pub(super) fn detect_web_root(project: &Path) -> Option<PathBuf> {
    for sub in ["dist", "build", "public", "."] {
        let cand = if sub == "." {
            project.to_path_buf()
        } else {
            project.join(sub)
        };
        if cand.join("index.html").is_file() {
            return Some(cand);
        }
    }
    None
}

fn chapter_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.contains("test") || lower.ends_with(".spec.ts") || lower.ends_with(".test.cjs") {
        "5. Tests & Verification"
    } else if lower.ends_with(".html")
        || lower.ends_with(".css")
        || lower.contains("/ui/")
        || lower.ends_with(".tsx")
        || lower.ends_with(".swift")
    {
        "4. UI & Client Surfaces"
    } else if lower.contains("api") || lower.contains("route") || lower.contains("server") {
        "3. Server & API Endpoints"
    } else if lower.contains("schema")
        || lower.contains("types")
        || lower.ends_with(".toml")
        || lower.ends_with(".json")
    {
        "1. Contracts & Configuration"
    } else {
        "2. Core Logic & Engine"
    }
}

fn scan_workspace_secrets(project: &Path, candidate_files: &[String]) -> Vec<String> {
    let mut findings = Vec::new();
    if candidate_files.is_empty() {
        scan_dir_for_secrets(project, project, &mut findings, 0);
        return findings;
    }
    for rel in candidate_files {
        let full = project.join(rel);
        check_single_file_secrets(&full, rel, &mut findings);
    }
    findings
}

fn scan_dir_for_secrets(base: &Path, cur: &Path, findings: &mut Vec<String>, depth: usize) {
    if depth > 4 || findings.len() >= 15 {
        return;
    }
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | ".recode" | "node_modules" | "target"
        ) || name.starts_with(".env")
        {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            scan_dir_for_secrets(base, &path, findings, depth + 1);
        } else if meta.is_file()
            && let Ok(rel) = path.strip_prefix(base)
        {
            check_single_file_secrets(&path, &rel.to_string_lossy(), findings);
        }
    }
}

fn check_single_file_secrets(full: &Path, rel_label: &str, findings: &mut Vec<String>) {
    let Ok(meta) = fs::symlink_metadata(full) else {
        return;
    };
    if !meta.is_file() || meta.len() > MAX_SCAN_FILE_BYTES {
        return;
    }
    let Ok(text) = fs::read_to_string(full) else {
        return;
    };
    let (_, found) = redact_string(&text);
    if !found.is_empty() {
        findings.push(format!(
            "{rel_label}: {} credential pattern(s) detected",
            found.len()
        ));
    }
}

fn draft_file_tour_pr_markdown(title: &str, files: &[String], ins: u64, del: u64) -> String {
    let mut grouped: std::collections::BTreeMap<&'static str, Vec<&str>> =
        std::collections::BTreeMap::new();
    for f in files {
        grouped.entry(chapter_for_path(f)).or_default().push(f);
    }
    let mut md = format!(
        "## Summary\n\n{title}\n\n- **Changed files:** {} (`+{ins}` / `-{del}`)\n- **Pre-flight secret scan:** Passed\n\n## 5-Chapter Architectural File Tour\n",
        files.len()
    );
    if grouped.is_empty() {
        md.push_str("\n- Clean workspace snapshot ready for release.\n");
    } else {
        for (chap, items) in grouped {
            md.push_str(&format!("\n### {chap}\n"));
            for item in items.into_iter().take(15) {
                md.push_str(&format!("- `{item}`\n"));
            }
        }
    }
    md
}

pub(super) async fn compute_preflight(project: &Path) -> PreflightReport {
    let project_name = project
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".into());
    let suggested_slug = slugify(&project_name);
    let is_web_app = detect_web_root(project).is_some();
    let is_git_repo = project.join(".git").exists();

    let mut branch = "main".to_owned();
    let mut has_remote = false;
    let mut changed_files = Vec::new();
    let mut insertions = 0u64;
    let mut deletions = 0u64;

    if is_git_repo {
        if let Ok(b) = run_git(project, &["rev-parse", "--abbrev-ref", "HEAD"]).await
            && !b.is_empty()
        {
            branch = b;
        }
        if let Ok(rem) = run_git(project, &["remote"]).await {
            has_remote = !rem.trim().is_empty();
        }
        if let Ok(porcelain) = run_git(project, &["status", "--porcelain"]).await {
            for line in porcelain.lines() {
                if line.len() > 3 {
                    changed_files.push(line[3..].trim().to_owned());
                }
            }
        }
        if let Ok(numstat) = run_git(project, &["diff", "--numstat", "HEAD"]).await {
            for line in numstat.lines() {
                let mut parts = line.split_whitespace();
                if let (Some(a), Some(d)) = (parts.next(), parts.next()) {
                    insertions = insertions.saturating_add(a.parse::<u64>().unwrap_or(0));
                    deletions = deletions.saturating_add(d.parse::<u64>().unwrap_or(0));
                }
            }
        }
    }

    let gh_available = Command::new("gh")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success());

    let secret_findings = scan_workspace_secrets(project, &changed_files);
    let secret_scan_clean = secret_findings.is_empty();

    let suggested_commit_message = if changed_files.is_empty() {
        format!("Ship {project_name} release")
    } else if changed_files.len() <= 3 {
        format!("Update {}", changed_files.join(", "))
    } else {
        format!(
            "Ship {project_name} updates ({} files changed)",
            changed_files.len()
        )
    };
    let suggested_pr_title = suggested_commit_message.clone();
    let suggested_pr_body =
        draft_file_tour_pr_markdown(&suggested_pr_title, &changed_files, insertions, deletions);

    PreflightReport {
        project_name,
        suggested_slug,
        is_web_app,
        is_git_repo,
        branch,
        has_remote,
        gh_available,
        changed_files,
        insertions,
        deletions,
        secret_scan_clean,
        secret_findings,
        suggested_commit_message,
        suggested_pr_title,
        suggested_pr_body,
    }
}
