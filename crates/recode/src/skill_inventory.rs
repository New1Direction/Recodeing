//! Bounded, read-only discovery of project skill paths without following links.

use anyhow::{Context, Result};
use serde_json::Value;
use std::path::PathBuf;

pub(super) const FORMAT: &str = "recode-skill-inventory@v1";

pub(super) async fn list(root: PathBuf) -> Result<Value> {
    tokio::task::spawn_blocking(move || list_blocking(root))
        .await
        .context("the skill inventory task stopped unexpectedly")?
}

/// Select every candidate only after a complete bounded scan. The agent reopens and validates
/// the files as a single snapshot selection; this report alone does not validate file contents.
pub(super) async fn selected_paths(root: PathBuf) -> Result<Vec<PathBuf>> {
    let report = list(root).await?;
    if report.get("format").and_then(Value::as_str) != Some(FORMAT) {
        anyhow::bail!("the project skill inventory has an unrecognized format");
    }
    if report.get("complete").and_then(Value::as_bool) != Some(true) {
        anyhow::bail!(
            "project skill discovery is incomplete; run 'recode skills list' for details or select paths explicitly with --skill"
        );
    }
    let skills = report
        .get("skills")
        .and_then(Value::as_array)
        .context("the project skill inventory has no candidate list")?;
    skills
        .iter()
        .map(|skill| {
            skill
                .get("path")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .context("the project skill inventory contains an invalid candidate path")
        })
        .collect()
}

#[cfg(not(unix))]
fn list_blocking(_root: PathBuf) -> Result<Value> {
    anyhow::bail!("project skill inventory is supported only on Unix")
}

#[cfg(unix)]
fn list_blocking(root: PathBuf) -> Result<Value> {
    use anyhow::bail;
    use recode_ffi::{
        DirectoryEntryKind, NativeError, list_directory, open_child_directory, open_directory,
    };
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::ffi::OsStr;
    use std::fs::File;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const MAX_ENTRIES: usize = 2048;
    const MAX_NAME_BYTES: usize = 512 * 1024;
    const MAX_SKILLS: usize = 128;
    const MAX_DEPTH: usize = 5;
    const ROOTS: [(&str, &[&str]); 3] = [
        (".recode/riffs", &[".recode", "riffs"]),
        (".agents/skills", &[".agents", "skills"]),
        (".claude/skills", &[".claude", "skills"]),
    ];

    fn safe_label(text: &str) -> bool {
        !text.is_empty()
            && !text.chars().any(|ch| {
                ch.is_control()
                    || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            && recode_tape::redact::redact_string(text).0 == text
            && recode_tape::redact::scan(&Value::String(text.to_owned())).is_empty()
    }

    fn missing(error: &NativeError) -> bool {
        matches!(error, NativeError::Native { status: -3, os_error, .. }
            if std::io::Error::from_raw_os_error(*os_error).kind() == std::io::ErrorKind::NotFound)
    }

    fn limit(error: &NativeError) -> bool {
        matches!(error, NativeError::Native { status: -8, .. })
    }

    struct Scan {
        remaining_entries: usize,
        remaining_bytes: usize,
        skills: Vec<String>,
    }

    impl Scan {
        fn directory(
            &mut self,
            dir: &File,
            relative: &Path,
            depth: usize,
            issues: &mut BTreeSet<&'static str>,
        ) {
            if self.remaining_entries == 0 || self.remaining_bytes == 0 {
                issues.insert("entry_limit_or_byte_limit");
                return;
            }
            let max_entries = u32::try_from(self.remaining_entries).unwrap_or(u32::MAX);
            let mut entries = match list_directory(dir, max_entries, self.remaining_bytes) {
                Ok(entries) => entries,
                Err(error) if limit(&error) => {
                    self.remaining_entries = 0;
                    self.remaining_bytes = 0;
                    issues.insert("entry_limit_or_byte_limit");
                    return;
                }
                Err(_) => {
                    issues.insert("directory_unavailable");
                    return;
                }
            };
            self.remaining_entries = self.remaining_entries.saturating_sub(entries.len());
            let bytes = entries
                .iter()
                .map(|entry| entry.name.as_bytes().len() + 2)
                .sum::<usize>();
            self.remaining_bytes = self.remaining_bytes.saturating_sub(bytes);
            entries.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));

            if let Some(entry) = entries.iter().find(|entry| entry.name == "SKILL.md") {
                match entry.kind {
                    DirectoryEntryKind::Regular => {
                        let path = relative.join("SKILL.md");
                        if let Some(path) = path
                            .to_str()
                            .filter(|path| path.len() <= 4096 && safe_label(path))
                        {
                            if self.skills.len() < MAX_SKILLS {
                                self.skills.push(path.to_owned());
                            } else {
                                issues.insert("skill_limit");
                            }
                        } else {
                            issues.insert("unsafe_path");
                        }
                        // A directory with a candidate SKILL.md is not searched further.
                        return;
                    }
                    DirectoryEntryKind::HardLinkedRegular => {
                        issues.insert("hard_links_skipped");
                    }
                    DirectoryEntryKind::Symlink => {
                        issues.insert("links_skipped");
                    }
                    DirectoryEntryKind::Unknown => {
                        issues.insert("entry_unavailable");
                    }
                    _ => {
                        issues.insert("unsupported_skill_type");
                    }
                }
            }

            for entry in entries {
                if entry.name == "SKILL.md" {
                    continue;
                }
                match entry.kind {
                    DirectoryEntryKind::Directory => {
                        let Some(name) = entry.name.to_str().filter(|name| safe_label(name)) else {
                            issues.insert("unsafe_name");
                            continue;
                        };
                        if name == ".git" || name == "node_modules" {
                            issues.insert("excluded_directory");
                            continue;
                        }
                        if depth >= MAX_DEPTH {
                            issues.insert("depth_limit");
                            continue;
                        }
                        match open_child_directory(dir, OsStr::new(name)) {
                            Ok(child) => {
                                self.directory(&child, &relative.join(name), depth + 1, issues)
                            }
                            Err(_) => {
                                issues.insert("changed_or_unreadable_directory");
                            }
                        }
                    }
                    DirectoryEntryKind::Symlink => {
                        issues.insert("links_skipped");
                    }
                    DirectoryEntryKind::Unknown => {
                        issues.insert("entry_unavailable");
                    }
                    DirectoryEntryKind::Regular
                    | DirectoryEntryKind::HardLinkedRegular
                    | DirectoryEntryKind::Other => {}
                }
            }
        }
    }

    let root = root
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("cannot resolve the project directory"))?;
    let root_text = root
        .to_str()
        .filter(|root| safe_label(root))
        .ok_or_else(|| anyhow::anyhow!("the project path cannot be safely displayed"))?;
    let root_dir =
        open_directory(&root).map_err(|_| anyhow::anyhow!("cannot open the project directory"))?;
    let mut scan = Scan {
        remaining_entries: MAX_ENTRIES,
        remaining_bytes: MAX_NAME_BYTES,
        skills: Vec::new(),
    };
    let mut locations = Vec::new();
    let mut complete = true;
    for (relative, components) in ROOTS {
        let mut current = None;
        let mut status = None;
        for component in components {
            let parent = current.as_ref().unwrap_or(&root_dir);
            match open_child_directory(parent, OsStr::new(component)) {
                Ok(child) => current = Some(child),
                Err(error) if missing(&error) => {
                    status = Some("missing");
                    break;
                }
                Err(_) => {
                    status = Some("unavailable");
                    complete = false;
                    break;
                }
            }
        }
        if let Some(status) = status {
            locations.push(json!({"path":relative, "status":status, "issues":[]}));
            continue;
        }
        let Some(dir) = current else {
            bail!("invalid skill inventory root");
        };
        let mut issues = BTreeSet::new();
        scan.directory(&dir, Path::new(relative), 0, &mut issues);
        if !issues.is_empty() {
            complete = false;
        }
        locations.push(json!({"path":relative, "status":if issues.is_empty() {"complete"} else {"partial"}, "issues":issues}));
    }
    scan.skills.sort();
    let skills: Vec<_> = scan
        .skills
        .iter()
        .map(|path| json!({"path":path}))
        .collect();
    Ok(
        json!({"format":FORMAT, "project":root_text, "complete":complete,
        "locations":locations, "skills":skills,
        "limits":{"max_entries":MAX_ENTRIES, "max_name_bytes":MAX_NAME_BYTES,
            "max_skills":MAX_SKILLS, "max_depth":MAX_DEPTH}}),
    )
}
