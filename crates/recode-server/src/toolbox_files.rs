//! The files of the project that the toolbox reads for an answer.
//!
//! Limits: at most 400 files, without links and without folders that hold what a program can make again. Of the person's
//! home folder, or a folder that holds it, only the files directly in it.

use recode_core::home_folder::Wide;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SCAN_FILES: usize = 400;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "dist-web",
    ".next",
    ".venv",
    ".cache",
    "__pycache__",
];

/// `wide`: the project is the person's home folder or holds it, so only the files directly in it are read.
pub(crate) fn collect_workspace_files(
    root: &Path,
    wide: Option<Wide>,
    scope_prefix: Option<&str>,
) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_SCAN_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if out.len() >= MAX_SCAN_FILES {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Some(name) = child.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if meta.is_dir() {
                if wide.is_none() && !SKIP_DIRS.contains(&name) {
                    stack.push(child);
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if let Ok(rel) = child.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Some(prefix) = scope_prefix
                    && !rel_str.starts_with(prefix)
                {
                    continue;
                }
                out.push((rel_str, child));
            }
        }
    }
    out
}
