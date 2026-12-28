//! Safe, bounded inline `@file`, `@file:line`, `@file:start-end`, `@diff`, and `@git`
//! reference expansion for user prompts across both Terminal TUI and Web/Desktop Studio.

use crate::{AgentError, clean_text};
use base64::Engine;
use recode_core::{Block, ImageSource, Message};
use recode_gate::GuardedSet;
use recode_tape::checkout;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

pub(crate) const MAX_MENTION_FILE_BYTES: usize = 128 * 1024;
pub(crate) const MAX_MENTION_TOTAL_BYTES: usize = 200 * 1024;
pub(crate) const MAX_MENTION_IMAGE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_MENTION_IMAGES: usize = 4;
const MAX_VIRTUAL_GIT_BYTES: usize = 32 * 1024;
const SINGLE_LINE_CONTEXT_RADIUS: usize = 25;
const MAX_LINE_RANGE_SPAN: usize = 250;

const TRUNCATION_NOTICE: &str = "\n[file truncated to fit inline reference limit]";

pub(crate) struct ExpandedMentions {
    pub blocks: Vec<Block>,
    pub read_paths: Vec<PathBuf>,
    pub notices: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineSlice {
    start: usize,
    end: usize,
    focus: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PromptMention {
    raw_label: String,
    path_token: String,
    slice: Option<LineSlice>,
}

fn mask_code_spans(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut masked = bytes.to_vec();
    let mut i = 0usize;
    let mut line_start = true;
    while i < bytes.len() {
        if line_start {
            let mut j = i;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            if j + 3 <= bytes.len() && (&bytes[j..j + 3] == b"```" || &bytes[j..j + 3] == b"~~~") {
                let fence = bytes[j];
                let mut k = j + 3;
                while k < bytes.len() && bytes[k] != b'\n' {
                    k += 1;
                }
                let mut close = k;
                while close < bytes.len() {
                    if bytes[close] == b'\n' {
                        let mut m = close + 1;
                        while m < bytes.len() && matches!(bytes[m], b' ' | b'\t') {
                            m += 1;
                        }
                        if m + 3 <= bytes.len()
                            && bytes[m] == fence
                            && bytes[m + 1] == fence
                            && bytes[m + 2] == fence
                        {
                            let mut end_line = m + 3;
                            while end_line < bytes.len() && bytes[end_line] != b'\n' {
                                end_line += 1;
                            }
                            for b in &mut masked[i..end_line] {
                                if *b != b'\n' {
                                    *b = b' ';
                                }
                            }
                            i = end_line;
                            line_start = true;
                            break;
                        }
                    }
                    close += 1;
                }
                if close >= bytes.len() {
                    for b in &mut masked[i..] {
                        if *b != b'\n' {
                            *b = b' ';
                        }
                    }
                    break;
                }
                continue;
            }
        }
        if bytes[i] == b'`' {
            let mut ticks = 1usize;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            let mut k = i + ticks;
            let mut closed = None;
            while k < bytes.len() {
                if bytes[k] == b'`' {
                    let mut run = 1usize;
                    while k + run < bytes.len() && bytes[k + run] == b'`' {
                        run += 1;
                    }
                    if run == ticks {
                        closed = Some(k + run);
                        break;
                    }
                    k += run;
                } else {
                    k += 1;
                }
            }
            if let Some(end_span) = closed {
                for b in &mut masked[i..end_span] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = end_span;
                line_start = false;
                continue;
            }
        }
        line_start = bytes[i] == b'\n';
        i += 1;
    }
    masked
}

fn parse_line_num(raw: &str) -> Option<usize> {
    let digits = raw
        .strip_prefix('L')
        .or_else(|| raw.strip_prefix('l'))
        .unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok().filter(|&n| n >= 1)
}

fn split_optional_line_slice(raw: &str) -> (&str, Option<LineSlice>) {
    let Some((base, suffix)) = raw.rsplit_once(':') else {
        return (raw, None);
    };
    if base.is_empty() {
        return (raw, None);
    }
    if let Some((a, b)) = suffix.split_once('-') {
        if let (Some(start), Some(end)) = (parse_line_num(a), parse_line_num(b)) {
            let lo = start.min(end);
            let hi = start.max(end).min(lo.saturating_add(MAX_LINE_RANGE_SPAN));
            return (
                base,
                Some(LineSlice {
                    start: lo,
                    end: hi,
                    focus: None,
                }),
            );
        }
    } else if let Some(line) = parse_line_num(suffix) {
        return (
            base,
            Some(LineSlice {
                start: line.saturating_sub(SINGLE_LINE_CONTEXT_RADIUS).max(1),
                end: line.saturating_add(SINGLE_LINE_CONTEXT_RADIUS),
                focus: Some(line),
            }),
        );
    }
    (raw, None)
}

fn extract_prompt_mentions(text: &str) -> Vec<PromptMention> {
    let masked = mask_code_spans(text);
    let mut out = Vec::new();
    for (idx, &byte) in masked.iter().enumerate() {
        if byte != b'@' {
            continue;
        }
        let (Some(before), Some(after)) = (text.get(..idx), text.get(idx + 1..)) else {
            continue;
        };
        let glued = before.chars().next_back().is_some_and(|prev| {
            prev.is_alphanumeric()
                || matches!(
                    prev,
                    '_' | '.' | '-' | '/' | '@' | '\\' | '$' | '+' | '=' | '#'
                )
        });
        if glued {
            continue;
        }
        let mut end = 0usize;
        for (at, c) in after.char_indices() {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '~' | '/' | '-' | '+' | ':') {
                end = at + c.len_utf8();
            } else {
                break;
            }
        }
        let trimmed = after
            .get(..end)
            .unwrap_or("")
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
        if trimmed.is_empty() {
            continue;
        }
        let (path_part, slice) = split_optional_line_slice(trimmed);
        out.push(PromptMention {
            raw_label: trimmed.to_owned(),
            path_token: path_part.to_owned(),
            slice,
        });
    }
    out
}

fn normalized_relative(token: &str) -> Option<PathBuf> {
    if token.is_empty() || token.starts_with('/') || token.starts_with('~') {
        return None;
    }
    let mut out = PathBuf::new();
    for component in Path::new(token).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[cfg(unix)]
fn open_regular_beneath_root(root: &Path, relative: &Path) -> Option<std::fs::File> {
    let dir = recode_ffi::open_directory(root).ok()?;
    recode_ffi::open_regular_beneath(&dir, relative).ok()
}

#[cfg(not(unix))]
fn open_regular_beneath_root(root: &Path, relative: &Path) -> Option<std::fs::File> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        current.push(part);
        let meta = std::fs::symlink_metadata(&current).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    let meta = std::fs::symlink_metadata(&current).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let canon_root = root.canonicalize().ok()?;
    let canon_file = current.canonicalize().ok()?;
    if !canon_file.starts_with(&canon_root) {
        return None;
    }
    std::fs::File::open(current).ok()
}

fn truncate_and_clean(raw: &str, cap: usize, force_truncated: bool) -> Result<String, AgentError> {
    let redacted = clean_text(raw)?;
    let needs_cut = force_truncated || redacted.len() > cap;
    if !needs_cut {
        return Ok(redacted);
    }
    let body_cap = cap.saturating_sub(TRUNCATION_NOTICE.len());
    let mut end = redacted.len().min(body_cap);
    while end > 0 && !redacted.is_char_boundary(end) {
        end -= 1;
    }
    let cut = format!("{}{TRUNCATION_NOTICE}", &redacted[..end]);
    clean_text(&cut)
}

/// What Git prints about the project. `None` when it cannot tell.
fn ask_git(root: &Path, pinned: Option<&checkout::Checkout>, args: &[&str]) -> Option<String> {
    match pinned {
        Some(wt) => wt.git(args).ok(),
        None => checkout::git(root, args).ok(),
    }
}

fn expand_virtual_git_mention(
    root: &Path,
    pinned: Option<&checkout::Checkout>,
    token: &str,
) -> Option<(String, String)> {
    match token {
        "diff" | "changes" => {
            let status = ask_git(root, pinned, &["status", "-sb"])?;
            let diff = ask_git(root, pinned, &["diff", "HEAD"])
                .filter(|s| !s.trim().is_empty())
                .or_else(|| ask_git(root, pinned, &["diff"]))
                .unwrap_or_default();
            let body = if diff.trim().is_empty() {
                format!("{status}\n(no uncommitted tracked diffs)")
            } else {
                format!("{status}\n{diff}")
            };
            Some(("\n\n[Inline @diff: working-tree changes]\n".into(), body))
        }
        "git" | "commits" => {
            let status = ask_git(root, pinned, &["status", "-sb"])?;
            let log = ask_git(
                root,
                pinned,
                &["log", "-n", "10", "--oneline", "--decorate"],
            )
            .unwrap_or_default();
            Some((
                "\n\n[Inline @git: branch & recent commits]\n".into(),
                format!("{status}\n{log}"),
            ))
        }
        _ => None,
    }
}

fn format_line_slice(text: &str, slice: LineSlice) -> String {
    let total_lines = text.lines().count();
    let end = slice.end.min(total_lines.max(1));
    let mut out = String::new();
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if line_no < slice.start {
            continue;
        }
        if line_no > end {
            break;
        }
        let marker = if slice.focus == Some(line_no) {
            ">"
        } else {
            " "
        };
        out.push_str(&format!("{marker}{line_no:>4} | {line}\n"));
    }
    out
}

/// How each section begins that [`expand_prompt_mentions`] adds to a message.
const ADDED: [&str; 4] = [
    "\n\n[Inline file reference: ",
    "\n\n[Inline file slice: ",
    "\n\n[Inline @diff: ",
    "\n\n[Inline @git: ",
];

/// The text of a stored message as the person typed it, without what its mentions brought in.
pub(crate) fn prompt_as_typed(message: &Message) -> String {
    let typed = |text: &str| {
        let added = ADDED.iter().filter_map(|start| text.find(start)).min();
        let end = added.filter(|end| text[..*end].contains('@'));
        text[..end.unwrap_or(text.len())].to_owned()
    };
    let parts = message.blocks.iter().filter_map(|block| match block {
        Block::Text { text } => Some(typed(text)),
        _ => None,
    });
    parts.collect::<Vec<_>>().join("\n")
}

pub(crate) async fn expand_prompt_mentions(
    root: PathBuf,
    pinned: Option<Arc<checkout::Checkout>>,
    guarded: Arc<GuardedSet>,
    blocks: Vec<Block>,
) -> Result<ExpandedMentions, AgentError> {
    tokio::task::spawn_blocking(move || expand_blocking(&root, pinned.as_deref(), &guarded, blocks))
        .await
        .map_err(|_| AgentError::Session("the inline mention worker stopped unexpectedly".into()))?
}

fn expand_blocking(
    root: &Path,
    pinned: Option<&checkout::Checkout>,
    guarded: &GuardedSet,
    blocks: Vec<Block>,
) -> Result<ExpandedMentions, AgentError> {
    let mut out_blocks = Vec::with_capacity(blocks.len());
    let mut extra_images = Vec::new();
    let mut read_paths = Vec::new();
    let mut seen_tokens = HashSet::new();
    let mut notices = Vec::new();
    let mut text_budget = MAX_MENTION_TOTAL_BYTES;
    let mut image_count = 0usize;

    for block in blocks {
        let Block::Text { mut text } = block else {
            out_blocks.push(block);
            continue;
        };
        let mentions = extract_prompt_mentions(&text);
        let mut appended = String::new();
        for mention in mentions {
            if !seen_tokens.insert(mention.raw_label.clone()) {
                continue;
            }
            if mention.slice.is_none()
                && let Some((header, raw_git)) =
                    expand_virtual_git_mention(root, pinned, &mention.path_token)
            {
                let avail = text_budget.saturating_sub(header.len());
                let cap = MAX_VIRTUAL_GIT_BYTES.min(avail);
                if cap > TRUNCATION_NOTICE.len() + 16 {
                    let body = truncate_and_clean(&raw_git, cap, raw_git.len() > cap)?;
                    let section = format!("{header}{body}");
                    text_budget = text_budget.saturating_sub(section.len());
                    appended.push_str(&section);
                    continue;
                }
            }

            let Some(relative) = normalized_relative(&mention.path_token) else {
                notices.push(format!(
                    "Ignored inline reference `@{}` because paths must be relative inside the workspace.",
                    mention.raw_label
                ));
                continue;
            };
            let full = root.join(&relative);
            let normal = recode_gate::paths::normalize(&full, root);
            if guarded.check(&normal).is_some() {
                notices.push(format!(
                    "Blocked inline reference `@{}` because it targets a protected path.",
                    mention.raw_label
                ));
                continue;
            }
            let Some(file) = open_regular_beneath_root(root, &relative) else {
                continue;
            };
            let mut bytes = Vec::new();
            if file
                .take((MAX_MENTION_IMAGE_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .is_err()
            {
                continue;
            }
            if let Some(media_type) = recode_tools::detect_valid_image(&bytes) {
                if bytes.len() <= MAX_MENTION_IMAGE_BYTES && image_count < MAX_MENTION_IMAGES {
                    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    extra_images.push(Block::Image {
                        source: ImageSource::Base64 {
                            media_type: media_type.to_owned(),
                            data,
                        },
                    });
                    image_count += 1;
                    read_paths.push(full);
                } else {
                    notices.push(format!(
                        "Skipped inline image `@{}` because it exceeded image limits.",
                        mention.raw_label
                    ));
                }
                continue;
            }
            if bytes.contains(&0) {
                continue;
            }
            let raw_truncated = bytes.len() > MAX_MENTION_FILE_BYTES && mention.slice.is_none();
            let pre_slice_limit = bytes.len().min(512 * 1024);
            let utf8_text = match std::str::from_utf8(&bytes[..pre_slice_limit]) {
                Ok(s) => s.to_owned(),
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid == 0 || pre_slice_limit.saturating_sub(valid) >= 4 {
                        continue;
                    }
                    match std::str::from_utf8(&bytes[..valid]) {
                        Ok(s) => s.to_owned(),
                        Err(_) => continue,
                    }
                }
            };

            let (header, candidate_body, mark_full_read) = match mention.slice {
                Some(slice) => (
                    format!(
                        "\n\n[Inline file slice: {} (lines {}-{})]\n",
                        mention.path_token, slice.start, slice.end
                    ),
                    format_line_slice(&utf8_text, slice),
                    false,
                ),
                None => (
                    format!("\n\n[Inline file reference: {}]\n", mention.path_token),
                    utf8_text,
                    true,
                ),
            };
            let avail_total = text_budget.saturating_sub(header.len());
            let cap = MAX_MENTION_FILE_BYTES.min(avail_total);
            if cap <= TRUNCATION_NOTICE.len() + 16 {
                notices.push(format!(
                    "Omitted inline reference `@{}` because the inline reference budget is full.",
                    mention.raw_label
                ));
                continue;
            }
            let body = truncate_and_clean(&candidate_body, cap, raw_truncated)?;
            let section = format!("{header}{body}");
            text_budget = text_budget.saturating_sub(section.len());
            appended.push_str(&section);
            if mark_full_read {
                read_paths.push(full);
            }
        }
        if !appended.is_empty() {
            text.push_str(&appended);
        }
        out_blocks.push(Block::Text { text });
    }
    out_blocks.extend(extra_images);

    Ok(ExpandedMentions {
        blocks: out_blocks,
        read_paths,
        notices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use recode_core::config::GateSettings;
    use recode_gate::GuardDirs;
    use std::fs;
    use std::process::Command;

    #[tokio::test]
    async fn expands_valid_text_blocks_traversal_and_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let secret = format!("ghp_{}", "a".repeat(36));
        fs::write(project.join("note.txt"), format!("hello\ntoken={secret}\n")).unwrap();
        fs::write(dir.path().join("outside.txt"), "OUTSIDE").unwrap();
        fs::write(project.join(".env"), "ENV_SECRET=1").unwrap();

        let guard = Arc::new(
            GuardedSet::new(
                &GateSettings::default(),
                &GuardDirs {
                    home: vec![dir.path().to_path_buf()],
                    roots: vec![project.clone()],
                    ..GuardDirs::default()
                },
                true,
            )
            .unwrap(),
        );
        let res = expand_prompt_mentions(
            project.clone(),
            None,
            guard,
            vec![Block::text(
                "Check @note.txt, `@note.txt`, ada@note.txt, @../outside.txt, @.env, @missing.txt",
            )],
        )
        .await
        .unwrap();
        let combined = match &res.blocks[0] {
            Block::Text { text } => text.clone(),
            _ => String::new(),
        };
        assert!(combined.contains("hello"));
        assert!(combined.contains("[REDACTED:github_token]"));
        assert!(!combined.contains(&secret));
        assert!(!combined.contains("OUTSIDE"));
        assert!(!combined.contains("ENV_SECRET"));
        assert_eq!(res.read_paths, vec![project.join("note.txt")]);
    }

    #[tokio::test]
    async fn expands_line_slices_and_git_diff_mentions() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("repo");
        fs::create_dir(&project).unwrap();
        let _ = Command::new("git")
            .arg("-C")
            .arg(&project)
            .arg("init")
            .status();
        let mut lines = String::new();
        for i in 1..=80 {
            lines.push_str(&format!("line_{i}\n"));
        }
        fs::write(project.join("app.rs"), &lines).unwrap();
        let _ = Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(["add", "app.rs"])
            .status();
        let _ = Command::new("git")
            .arg("-C")
            .arg(&project)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@e.co")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@e.co")
            .args(["commit", "-m", "init"])
            .status();
        fs::write(project.join("app.rs"), format!("{lines}added_tail\n")).unwrap();

        let guard = Arc::new(
            GuardedSet::new(
                &GateSettings::default(),
                &GuardDirs {
                    home: vec![dir.path().to_path_buf()],
                    roots: vec![project.clone()],
                    ..GuardDirs::default()
                },
                true,
            )
            .unwrap(),
        );
        let res = expand_prompt_mentions(
            project.clone(),
            None,
            guard,
            vec![Block::text("Explain @app.rs:50-52 and @diff and @git")],
        )
        .await
        .unwrap();
        let combined = match &res.blocks[0] {
            Block::Text { text } => text.clone(),
            _ => String::new(),
        };
        assert!(combined.contains("  50 | line_50"));
        assert!(combined.contains("  52 | line_52"));
        assert!(!combined.contains("   1 | line_1"));
        assert!(combined.contains("[Inline @diff: working-tree changes]"));
        assert!(combined.contains("+added_tail"));
        assert!(combined.contains("[Inline @git: branch & recent commits]"));
        assert!(
            res.read_paths.is_empty(),
            "partial slice must not dedup whole file"
        );
    }

    #[tokio::test]
    async fn expands_attachment_image_mention_to_image_block() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_path_buf();
        let attach_dir = project.join(".recode").join("attachments");
        std::fs::create_dir_all(&attach_dir).unwrap();
        let png_bytes: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 00, 0x00,
            0x00, 0x00, b'I', b'E', b'N', b'D', b'\xAE', 0x42, 0x60, 0x82,
        ];
        std::fs::write(attach_dir.join("shot.png"), png_bytes).unwrap();
        let guard = Arc::new(
            GuardedSet::new(
                &GateSettings::default(),
                &GuardDirs {
                    home: vec![dir.path().to_path_buf()],
                    roots: vec![project.clone()],
                    ..GuardDirs::default()
                },
                true,
            )
            .unwrap(),
        );
        let res = expand_prompt_mentions(
            project.clone(),
            None,
            guard,
            vec![Block::text("Inspect @.recode/attachments/shot.png")],
        )
        .await
        .unwrap();
        assert!(matches!(
            res.blocks.get(1),
            Some(Block::Image {
                source: recode_core::ImageSource::Base64 { media_type, .. }
            }) if media_type == "image/png"
        ));
        assert_eq!(res.read_paths, vec![attach_dir.join("shot.png")]);
    }
}
