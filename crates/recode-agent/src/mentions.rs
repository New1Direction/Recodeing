//! Safe, bounded inline `@file` reference expansion for user prompts.

use crate::{AgentError, clean_text};
use base64::Engine;
use recode_core::{Block, ImageSource};
use recode_ext::charts::extract_mentions;
use recode_gate::GuardedSet;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

pub(crate) const MAX_MENTION_FILE_BYTES: usize = 128 * 1024;
pub(crate) const MAX_MENTION_TOTAL_BYTES: usize = 200 * 1024;
pub(crate) const MAX_MENTION_IMAGE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_MENTION_IMAGES: usize = 4;

const TRUNCATION_NOTICE: &str = "\n[file truncated to fit inline reference limit]";

pub(crate) struct ExpandedMentions {
    pub blocks: Vec<Block>,
    pub read_paths: Vec<PathBuf>,
    pub notices: Vec<String>,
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

pub(crate) async fn expand_prompt_mentions(
    root: PathBuf,
    guarded: Arc<GuardedSet>,
    blocks: Vec<Block>,
) -> Result<ExpandedMentions, AgentError> {
    tokio::task::spawn_blocking(move || expand_blocking(&root, &guarded, blocks))
        .await
        .map_err(|_| AgentError::Session("the inline mention worker stopped unexpectedly".into()))?
}

fn expand_blocking(
    root: &Path,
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
        let tokens = extract_mentions(&text);
        let mut appended = String::new();
        for token in tokens {
            if !seen_tokens.insert(token.clone()) {
                continue;
            }
            let Some(relative) = normalized_relative(&token) else {
                notices.push(format!(
                    "Ignored inline reference `@{token}` because paths must be relative inside the workspace."
                ));
                continue;
            };
            let full = root.join(&relative);
            let normal = recode_gate::paths::normalize(&full, root);
            if guarded.check(&normal).is_some() {
                notices.push(format!(
                    "Blocked inline reference `@{token}` because it targets a protected path."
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
                        "Skipped inline image `@{token}` because it exceeded image limits."
                    ));
                }
                continue;
            }
            if bytes.contains(&0) {
                continue;
            }
            let raw_truncated = bytes.len() > MAX_MENTION_FILE_BYTES;
            // Read up to 512 KiB of UTF-8 if valid so complete secrets are redacted before truncation,
            // falling back to a UTF-8 char boundary up to MAX_MENTION_FILE_BYTES.
            let pre_slice_limit = bytes.len().min(512 * 1024);
            let utf8_text = match std::str::from_utf8(&bytes[..pre_slice_limit]) {
                Ok(s) => s.to_owned(),
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid == 0 {
                        continue;
                    }
                    // If invalid UTF-8 occurred far before pre_slice_limit, reject binary-ish data
                    // unless it only clipped a trailing multi-byte char at the cap.
                    if pre_slice_limit.saturating_sub(valid) >= 4 {
                        continue;
                    }
                    match std::str::from_utf8(&bytes[..valid]) {
                        Ok(s) => s.to_owned(),
                        Err(_) => continue,
                    }
                }
            };

            let header = format!("\n\n[Inline file reference: {token}]\n");
            let avail_total = text_budget.saturating_sub(header.len());
            let cap = MAX_MENTION_FILE_BYTES.min(avail_total);
            if cap <= TRUNCATION_NOTICE.len() + 16 {
                notices.push(format!(
                    "Omitted inline reference `@{token}` because the inline reference budget is full."
                ));
                continue;
            }
            let body = truncate_and_clean(&utf8_text, cap, raw_truncated)?;
            let section = format!("{header}{body}");
            text_budget = text_budget.saturating_sub(section.len());
            appended.push_str(&section);
            read_paths.push(full);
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
    async fn expands_attachment_image_mention_to_image_block() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_path_buf();
        let attach_dir = project.join(".recode").join("attachments");
        std::fs::create_dir_all(&attach_dir).unwrap();
        // Minimal valid 1x1 PNG header + signature bytes for extension/byte checks.
        let png_bytes: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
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
