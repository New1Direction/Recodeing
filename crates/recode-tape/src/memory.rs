//! Zero-LLM "Bitter-Lesson" deterministic agent memory projection & fast search.
//!
//! Raw agent turns stay append-only in `recode.db` forever. This module deterministically
//! projects turns into clean, secret-redacted, deduplicated `.md` transcripts + a factual
//! `INDEX.md` timeline under `<memory_dir>/projects/<slug>/` so agents can search history with
//! exact `take_id#seq` pointers in milliseconds without LLM summarization drift.

mod index;
use index::{IndexEntry, update_global_index, update_project_index};

use crate::receipt::extract_receipt_iter;
use crate::redact::{is_clean, redact, redact_strict, redact_string};
use recode_core::{Block, Coded, Message, MessageKind, Part, Role};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_TOOL_OUTPUT_CHARS: usize = 4_000;
const COLLAPSE_THRESHOLD_BYTES: usize = 800;
const MAX_SEARCH_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SNIPPET_CHARS: usize = 240;

/// Resolve the memory root directory (`RECODE_MEMORY_DIR` env override or `<data_dir>/memory`).
pub fn resolve_memory_dir(data_dir: &Path) -> PathBuf {
    if let Some(custom) = std::env::var_os("RECODE_MEMORY_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return custom;
    }
    data_dir.join("memory")
}

/// Stable human-readable directory slug for a canonical project root.
pub fn project_slug(project_root: &str) -> String {
    let trimmed = project_root.trim().trim_end_matches(['/', '\\']);
    let leaf = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace");
    let mut prefix: String = leaf
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(28)
        .collect();
    if prefix.trim_matches('-').is_empty() {
        prefix = "workspace".to_string();
    }
    let digest = hex::encode(Sha256::digest(trimmed.as_bytes()));
    format!("{prefix}-{}", &digest[..8])
}

fn utc_components(epoch_secs: u64) -> (i32, u32, u32, u32, u32) {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    let hour = (rem / 3_600) as u32;
    let min = ((rem % 3_600) / 60) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64 + era * 400) as i32;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i32::from(month <= 2);
    (year, month, day, hour, min)
}

fn format_date_utc(epoch_ms: u64) -> String {
    let (y, m, d, _, _) = utc_components(epoch_ms / 1000);
    format!("{y:04}-{m:02}-{d:02}")
}

fn format_stamp_utc(epoch_ms: u64) -> String {
    let (y, m, d, hh, mm) = utc_components(epoch_ms / 1000);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}Z")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("… [truncated]");
            break;
        }
        out.push(ch);
    }
    out
}

/// Input needed to project one stored take deterministically to Markdown.
pub struct TakeProjectionInput<'a> {
    pub take_id: &'a str,
    pub title: Option<&'a str>,
    pub project_root: &'a str,
    pub model: &'a str,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub messages: &'a [(u64, &'a Message)],
}

static TEMP_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unique_tmp_path(path: &Path, suffix: &str) -> PathBuf {
    let seq = TEMP_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("memory");
    path.with_file_name(format!(".{file}.{}.{}.{suffix}", std::process::id(), seq))
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed creating memory dir {}: {err}", parent.display()))?;
    }
    let tmp = unique_tmp_path(path, "md.tmp");
    fs::write(&tmp, content)
        .map_err(|err| format!("Failed writing memory temp {}: {err}", tmp.display()))?;
    fs::rename(&tmp, path)
        .map_err(|err| format!("Failed finalizing memory file {}: {err}", path.display()))?;
    Ok(())
}

fn role_label(msg: &Message) -> &'static str {
    match (msg.role, msg.meta.kind) {
        (_, MessageKind::BounceSummary) => "compaction_chapter",
        (_, MessageKind::HelperReport) => "helper_report",
        (Role::User, MessageKind::ToolResults) => "tool_results",
        (Role::User, _) => "user",
        (Role::Assistant, _) => "assistant",
        (Role::System, _) => "system",
    }
}

fn first_prompt_summary(messages: &[(u64, &Message)]) -> String {
    for (_, msg) in messages {
        if msg.role == Role::User && msg.meta.kind.is_written_by_person() {
            for block in &msg.blocks {
                if let Block::Text { text } = block {
                    let clean = redact_string(text).0;
                    let one_line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !one_line.is_empty() {
                        return truncate_chars(&one_line, 110);
                    }
                }
            }
        }
    }
    "Conversation".to_string()
}

/// Deterministically project one conversation into `<memory_dir>/projects/<slug>/<date>_<take_id>.md`
/// and refresh `INDEX.md` + `global_index.md`. Zero LLM calls.
pub fn project_take_to_memory(
    memory_dir: &Path,
    input: &TakeProjectionInput<'_>,
) -> Result<PathBuf, String> {
    let receipt = extract_receipt_iter(input.messages.iter().map(|(_, m)| *m));

    let slug = project_slug(input.project_root);
    let proj_dir = memory_dir.join("projects").join(&slug);
    let stable_ms = if input.created_ms > 0 {
        input.created_ms
    } else {
        input.updated_ms
    };
    let md_name = file_name(input.take_id, stable_ms);
    let md_path = proj_dir.join(&md_name);

    // Pre-scan tool calls & repeated large tool results so older duplicate bulky outputs collapse cleanly.
    let mut call_signatures: HashMap<String, (String, String)> = HashMap::new();
    let mut last_seq_by_sig: HashMap<String, u64> = HashMap::new();
    let mut max_seq = 0u64;

    for (seq, msg) in input.messages {
        max_seq = max_seq.max(*seq);
        if msg.role == Role::Assistant {
            for block in &msg.blocks {
                if let Block::ToolCall {
                    id,
                    name,
                    input: arg,
                } = block
                {
                    let sig_raw = if is_clean(arg) {
                        format!("{name}:{arg}")
                    } else {
                        let (clean_arg, _) = redact(arg);
                        format!("{name}:{clean_arg}")
                    };
                    let sig = hex::encode(Sha256::digest(sig_raw.as_bytes()));
                    call_signatures.insert(id.clone(), (name.clone(), sig.clone()));
                    last_seq_by_sig.insert(sig, *seq);
                }
            }
        } else if msg.role == Role::User {
            for block in &msg.blocks {
                if let Block::ToolResult { call_id, .. } = block
                    && let Some((_, sig)) = call_signatures.get(call_id)
                {
                    last_seq_by_sig.insert(sig.clone(), *seq);
                }
            }
        }
    }

    let mut md = String::new();
    let clean_title = input
        .title
        .map(|t| redact_string(t).0)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| first_prompt_summary(input.messages));
    md.push_str(&format!("# {clean_title}\n\n"));
    md.push_str(&format!("- **take_id:** `{}`\n", input.take_id));
    md.push_str(&format!(
        "- **project:** `{}`\n",
        redact_string(input.project_root).0
    ));
    md.push_str(&format!(
        "- **model:** `{}`\n",
        redact_string(input.model).0
    ));
    md.push_str(&format!(
        "- **updated:** `{}`\n",
        format_stamp_utc(input.updated_ms)
    ));
    md.push_str(&format!("- **rl_grade:** `{}`\n", receipt.rl_grade));
    if !receipt.files_modified.is_empty() {
        md.push_str(&format!(
            "- **files_modified:** {}\n",
            receipt.files_modified.join(", ")
        ));
    }
    md.push_str("\n---\n\n");

    for (seq, msg) in input.messages {
        if matches!(msg.meta.kind, MessageKind::Harness) {
            continue;
        }
        let stamp = format_stamp_utc(if msg.meta.created_ms > 0 {
            msg.meta.created_ms
        } else {
            input.updated_ms
        });
        let role_label = role_label(msg);
        md.push_str(&format!(
            "### [take:{}#{} {}] {}\n\n",
            input.take_id, seq, stamp, role_label
        ));

        for block in &msg.blocks {
            match block {
                Block::Text { text } => {
                    let clean = redact_string(text).0;
                    if !clean.trim().is_empty() {
                        md.push_str(&clean);
                        md.push_str("\n\n");
                    }
                }
                Block::Thinking { text } => {
                    if !text.trim().is_empty() {
                        let clean = truncate_chars(&redact_string(text).0, 1_200);
                        md.push_str(&format!("> *thinking:* {clean}\n\n"));
                    }
                }
                Block::ToolCall {
                    id,
                    name,
                    input: arg,
                } => {
                    let (clean_arg, _) = redact(arg);
                    let compact_arg = truncate_chars(&clean_arg.to_string(), 600);
                    md.push_str(&format!(
                        "- `tool_call` `{}` (`id={}`): `{}`\n",
                        redact_string(name).0,
                        redact_string(id).0,
                        compact_arg
                    ));
                }
                Block::ToolResult {
                    call_id,
                    is_error,
                    parts,
                } => {
                    let mut text_joined = String::new();
                    for part in parts {
                        if let Part::Text { text } = part {
                            if !text_joined.is_empty() {
                                text_joined.push('\n');
                            }
                            text_joined.push_str(&redact_string(text).0);
                        }
                    }
                    let (tool_name, is_superseded) = call_signatures
                        .get(call_id)
                        .map(|(tname, sig)| {
                            let latest = last_seq_by_sig.get(sig).copied().unwrap_or(*seq);
                            (
                                tname.as_str(),
                                !*is_error
                                    && text_joined.len() > COLLAPSE_THRESHOLD_BYTES
                                    && *seq < latest,
                            )
                        })
                        .unwrap_or(("tool", false));

                    if is_superseded {
                        md.push_str(&format!(
                            "- `tool_result` `{tool_name}` (`id={}`): [collapsed repeated output ({} bytes); verbatim at `take:{}#{}`]\n\n",
                            redact_string(call_id).0,
                            text_joined.len(),
                            input.take_id,
                            seq
                        ));
                    } else {
                        let status = if *is_error { "ERROR" } else { "ok" };
                        let bounded = truncate_chars(&text_joined, MAX_TOOL_OUTPUT_CHARS);
                        md.push_str(&format!(
                            "- `tool_result` `{tool_name}` ({status}, `id={}`):\n```\n{bounded}\n```\n\n",
                            redact_string(call_id).0
                        ));
                    }
                }
                Block::Image { .. } => md.push_str("- `[image omitted]`\n"),
                Block::Document { media_type, .. } => {
                    md.push_str(&format!("- `[document omitted: {media_type}]`\n"))
                }
                Block::Opaque { .. } => {}
            }
        }
        md.push('\n');
    }

    write_atomic(&md_path, &md)?;

    // Remove older filename if created_ms date changed across runs.
    let entry = IndexEntry {
        take_id: input.take_id.to_string(),
        date: format_date_utc(stable_ms),
        updated_ms: input.updated_ms,
        max_seq,
        rl_grade: receipt.rl_grade,
        prompt_preview: clean_title,
        files_modified: receipt.files_modified,
        file: md_name.clone(),
        model: redact_string(input.model).0,
    };
    update_project_index(&proj_dir, input.project_root, entry.clone())?;
    update_global_index(memory_dir, &slug, entry)?;

    Ok(md_path)
}

/// Read the top `max_lines` of a project's deterministic `INDEX.md` for session start awareness.
pub fn recent_index_snippet(
    memory_dir: &Path,
    project_root: &str,
    max_lines: usize,
) -> Option<String> {
    let slug = project_slug(project_root);
    let path = memory_dir.join("projects").join(slug).join("INDEX.md");
    let text = fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(max_lines.max(1))
        .collect();
    if lines.len() <= 1 {
        return None;
    }
    Some(lines.join("\n"))
}

/// One search match inside projected memory files with an exact `take_id#seq` pointer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MemoryMatch {
    pub file: String,
    pub line: usize,
    pub take_id: Option<String>,
    pub seq: Option<u64>,
    pub snippet: String,
}

fn file_name(take_id: &str, began_ms: u64) -> String {
    format!("{}_{take_id}.md", format_date_utc(began_ms))
}

/// The memory file of a chat that began at `began_ms` in the folder `project_root`.
pub fn memory_file(memory_dir: &Path, project_root: &str, take_id: &str, began_ms: u64) -> PathBuf {
    let folder = memory_dir.join("projects").join(project_slug(project_root));
    folder.join(file_name(take_id, began_ms))
}

/// Why a pattern could not be looked for in the memory files.
#[derive(Debug, thiserror::Error)]
pub enum PatternError {
    #[error("{0}")]
    Invalid(String),
    /// The search itself went wrong.
    #[error("{0}")]
    Failed(String),
    #[error("{}: {error}", file.display())]
    Unread {
        file: PathBuf,
        error: std::io::Error,
    },
}

impl Coded for PatternError {
    fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "memory_pattern_invalid",
            Self::Failed(_) => "memory_search_failed",
            Self::Unread { .. } => "memory_unread",
        }
    }
}

/// A pattern that is looked for in the memory files of chats, one after the other.
pub struct MemoryPattern(recode_ffi::Regex);

impl MemoryPattern {
    /// Upper and lower case are the same to it.
    pub fn new(pattern: &str) -> Result<Self, PatternError> {
        let regex = recode_ffi::Regex::new(pattern, false, true, false);
        regex
            .map(Self)
            .map_err(|error| PatternError::Invalid(error.to_string()))
    }

    /// The first line that was said in the chat in `file` and that the pattern finds, with secrets
    /// taken out.
    pub fn first_in(&self, file: &Path) -> Result<Option<String>, PatternError> {
        let unread = |error| PatternError::Unread {
            file: file.to_path_buf(),
            error,
        };
        if fs::metadata(file).map_err(unread)?.len() > MAX_SEARCH_FILE_BYTES {
            return Ok(None);
        }
        let text = fs::read_to_string(file).map_err(unread)?;
        let mut is_said = false;
        for line in text.lines() {
            if parse_header_pointer(line).is_some() {
                is_said = true;
                continue;
            }
            let at = self.0.find(line.as_bytes(), 0);
            let failed = |error: recode_ffi::EngineError| PatternError::Failed(error.to_string());
            if is_said && at.map_err(failed)?.is_some() {
                let clean = redact_strict(line.trim());
                return Ok(Some(truncate_chars(&clean, MAX_SNIPPET_CHARS)));
            }
        }
        Ok(None)
    }
}

fn parse_header_pointer(line: &str) -> Option<(String, u64)> {
    let inner = line.strip_prefix("### [take:")?;
    let space_idx = inner.find(' ')?;
    let ptr = &inner[..space_idx];
    let (take_id, seq_str) = ptr.split_once('#')?;
    let seq = seq_str.parse::<u64>().ok()?;
    Some((take_id.to_string(), seq))
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    // The type comes with the listing; only a symlink needs a look at what it points to.
    let mut children: Vec<(PathBuf, bool)> = entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            let is_dir = match entry.file_type() {
                Ok(kind) if !kind.is_symlink() => kind.is_dir(),
                _ => path.is_dir(),
            };
            (path, is_dir)
        })
        .collect();
    children.sort();
    for (path, is_dir) in children {
        if is_dir {
            collect_md_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md")
            && path.file_name().and_then(|n| n.to_str()) != Some("INDEX.md")
        {
            out.push(path);
        }
    }
}

/// Search projected memory Markdown files using linear-time `recode_ffi::Regex`.
pub fn search_memory(
    memory_dir: &Path,
    query: &str,
    project_root: Option<&str>,
    is_regex: bool,
    limit: usize,
) -> Result<Vec<MemoryMatch>, String> {
    if query.trim().is_empty() {
        return Err("search query must not be empty".into());
    }
    let search_root = match project_root {
        Some(root) => memory_dir.join("projects").join(project_slug(root)),
        None => memory_dir.join("projects"),
    };
    if !search_root.exists() {
        return Ok(Vec::new());
    }

    let regex = recode_ffi::Regex::new(query, !is_regex, true, false)
        .map_err(|err| format!("invalid search pattern: {err}"))?;
    let mut files = Vec::new();
    collect_md_files(&search_root, &mut files);
    // Search newest files first when sorted alphabetically by YYYY-MM-DD prefix.
    files.reverse();

    let cap = limit.clamp(1, 50);
    let mut matches = Vec::new();

    'outer: for path in files {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(memory_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let mut current_take: Option<String> = None;
        let mut current_seq: Option<u64> = None;

        for (idx, line) in content.lines().enumerate() {
            if let Some((t_id, seq)) = parse_header_pointer(line) {
                current_take = Some(t_id);
                current_seq = Some(seq);
                continue;
            }
            if current_take.is_none()
                && let Some(rest) = line.strip_prefix("- **take_id:** `")
                && let Some(end) = rest.find('`')
            {
                current_take = Some(rest[..end].to_string());
            }
            if regex
                .find(line.as_bytes(), 0)
                .map_err(|e| e.to_string())?
                .is_some()
            {
                let clean = redact_string(line.trim()).0;
                matches.push(MemoryMatch {
                    file: rel.clone(),
                    line: idx + 1,
                    take_id: current_take.clone(),
                    seq: current_seq,
                    snippet: truncate_chars(&clean, MAX_SNIPPET_CHARS),
                });
                if matches.len() >= cap {
                    break 'outer;
                }
            }
        }
    }

    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pattern_that_cannot_be_looked_for_says_why_with_a_code() {
        let Err(wrong) = MemoryPattern::new("a (") else {
            panic!("that is no pattern");
        };
        assert_eq!(wrong.code(), "memory_pattern_invalid");
        assert!(wrong.to_string().contains("missing )"), "{wrong}");
        let gone = Path::new("/nowhere/a.md");
        let unread = MemoryPattern::new("a").unwrap().first_in(gone).unwrap_err();
        assert_eq!(unread.code(), "memory_unread");
        assert!(
            unread.to_string().starts_with("/nowhere/a.md: "),
            "{unread}"
        );
    }

    #[test]
    fn project_and_search_memory_redacts_collapses_and_points_to_seq() {
        let temp = tempfile::tempdir().unwrap();
        let memory_dir = temp.path().join("memory");
        let project = "/tmp/my-awesome-repo";

        let bulky = "x\n".repeat(600);
        let m1 =
            Message::user("Fix auth flow with token ghp_1234567890abcdef1234567890abcdef123456");
        let m2 = Message::assistant(vec![Block::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            input: json!({ "path": "src/auth.rs" }),
        }]);
        let m3 = Message::tool_results(vec![Block::tool_result_text("c1", &bulky, false)]);
        let m4 = Message::assistant(vec![Block::ToolCall {
            id: "c2".into(),
            name: "read_file".into(),
            input: json!({ "path": "src/auth.rs" }),
        }]);
        let m5 = Message::tool_results(vec![Block::tool_result_text("c2", &bulky, false)]);
        let m6 = Message::assistant(vec![Block::text("Seatbelt denial fixed in src/auth.rs")]);

        let seqs = vec![(1, &m1), (2, &m2), (3, &m3), (4, &m4), (5, &m5), (6, &m6)];

        let path = project_take_to_memory(
            &memory_dir,
            &TakeProjectionInput {
                take_id: "tk_01TESTTAKE000000000000000001",
                title: Some("Fix Seatbelt auth bug"),
                project_root: project,
                model: "anthropic/claude-sonnet-5-5",
                created_ms: 1_760_000_000_000,
                updated_ms: 1_760_000_060_000,
                messages: &seqs,
            },
        )
        .unwrap();

        let body = fs::read_to_string(&path).unwrap();
        assert!(
            !body.contains("ghp_1234567890"),
            "leaked token into memory file"
        );
        assert!(
            body.contains("[collapsed repeated output"),
            "expected earlier identical bulky read to collapse: {body}"
        );

        let idx = recent_index_snippet(&memory_dir, project, 20).unwrap();
        assert!(idx.contains("tk_01TESTTAKE000000000000000001#1..=6"));

        let hits = search_memory(&memory_dir, "Seatbelt denial", Some(project), false, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].take_id.as_deref(),
            Some("tk_01TESTTAKE000000000000000001")
        );
        assert_eq!(hits[0].seq, Some(6));
    }

    #[test]
    fn a_helper_report_is_neither_the_first_prompt_nor_labeled_as_the_person() {
        let report = Message::user("REPORT_BODY").with_kind(MessageKind::HelperReport);
        let prompt = Message::user("the real prompt");
        let summary = first_prompt_summary(&[(1, &report), (2, &prompt)]);
        assert!(summary.contains("the real prompt"), "{summary}");
        assert_eq!(role_label(&report), "helper_report");
        assert_eq!(role_label(&prompt), "user");
    }

    const PROJECT: &str = "/tmp/my-awesome-repo";

    fn project_take(memory_dir: &Path, take_id: &str) -> Result<PathBuf, String> {
        let prompt = Message::user(format!("work of {take_id}"));
        project_take_to_memory(
            memory_dir,
            &TakeProjectionInput {
                take_id,
                title: None,
                project_root: PROJECT,
                model: "anthropic/claude-sonnet-5-5",
                created_ms: 1_760_000_000_000,
                updated_ms: 1_760_000_060_000,
                messages: &[(1, &prompt)],
            },
        )
    }

    /// The takes that each of the two indexes lists.
    fn listed(memory_dir: &Path) -> [usize; 2] {
        let project = memory_dir.join("projects").join(project_slug(PROJECT));
        [project.join("INDEX.md"), memory_dir.join("global_index.md")].map(|page| {
            let page = fs::read_to_string(page).unwrap();
            page.lines().filter(|line| line.contains("[take:")).count()
        })
    }

    #[test]
    fn conversations_that_end_at_once_are_all_in_the_indexes() {
        const TAKES: usize = 24;
        let temp = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for take in 0..TAKES {
                let memory_dir = temp.path();
                scope.spawn(move || project_take(memory_dir, &format!("tk_{take}")).unwrap());
            }
        });
        assert_eq!(listed(temp.path()), [TAKES, TAKES]);
    }

    #[test]
    fn an_index_that_cannot_be_opened_is_kept_and_a_damaged_one_is_made_again() {
        let temp = tempfile::tempdir().unwrap();
        let memory_dir = temp.path();
        project_take(memory_dir, "tk_1").unwrap();
        let manifest = memory_dir.join("global_index_manifest.json");

        // A manifest that is there and cannot be opened says nothing about what it holds.
        let aside = memory_dir.join("aside.json");
        fs::rename(&manifest, &aside).unwrap();
        fs::create_dir(&manifest).unwrap();
        let error = project_take(memory_dir, "tk_2").unwrap_err();
        assert!(error.contains("Failed reading memory index"), "{error}");
        fs::remove_dir(&manifest).unwrap();
        fs::rename(&aside, &manifest).unwrap();

        // The indexes only repeat what the conversations say, so writing those again brings all back.
        fs::write(&manifest, "{\"tk_1\": [").unwrap();
        project_take(memory_dir, "tk_2").unwrap();
        project_take(memory_dir, "tk_1").unwrap();
        assert_eq!(listed(memory_dir), [2, 2]);
    }
}
