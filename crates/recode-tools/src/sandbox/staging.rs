//! Safe workspace staging for the Linux sandbox.
//!
//! Staged copies live inside [`recode_core::paths::Dirs::work_dir`] (`~/.local/share/recode/work`),
//! never in the system temp folder where a sandboxed command may rename or replace directories.
//! Every source file is opened through a [`crate::HeldFolder`] handle with `O_NOFOLLOW | O_NONBLOCK`
//! before cloning (`fclonefileat` / `FICLONE` on open descriptors) or bounded copying into an
//! equally held destination folder, preventing symlink swaps, directory-clone escapes, FIFO hangs,
//! and size-limit bypasses.

use crate::HeldFolder;
use ignore::WalkBuilder;
use recode_core::paths::sensitive_project_path;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub(super) const MAX_STAGE_FILE_BYTES: u64 = 256 * 1024;
pub(super) const MAX_STAGE_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MAX_STAGE_FILES: usize = 5_000;

/// Workspace staging mechanism used to isolate sandbox file modifications from the host repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StagingBackend {
    OverlayFs,
    Reflink,
    HardlinkOrCopy,
}

struct TrackedStage {
    id: u64,
    tempdir_path: PathBuf,
    mount_point: Option<PathBuf>,
    mount_slot: Option<usize>,
}

static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(1);
static STAGE_REGISTRY: OnceLock<Mutex<Vec<TrackedStage>>> = OnceLock::new();

fn stage_registry() -> &'static Mutex<Vec<TrackedStage>> {
    STAGE_REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

/// Tear down any currently registered staged workspaces (best-effort cleanup on shutdown).
pub fn cleanup_all_staged_workspaces() {
    let entries: Vec<TrackedStage> = {
        let mut guard = stage_registry().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    for entry in entries {
        if let Some(mp) = &entry.mount_point {
            let _ = recode_ffi::unmount_overlayfs(mp);
        }
        if let Some(slot) = entry.mount_slot {
            recode_ffi::unregister_staged_mount(slot);
        }
        let _ = std::fs::remove_dir_all(&entry.tempdir_path);
    }
}

/// RAII handle for a host-isolated staged workspace directory.
pub struct StagedWorkspace {
    backend: StagingBackend,
    files_staged: usize,
    work_path: PathBuf,
    mount_point: Option<PathBuf>,
    mount_slot: Option<usize>,
    registry_id: u64,
    tempdir: Option<tempfile::TempDir>,
}

impl StagedWorkspace {
    pub fn path(&self) -> &Path {
        &self.work_path
    }

    pub fn backend(&self) -> StagingBackend {
        self.backend
    }

    pub fn files_staged(&self) -> usize {
        self.files_staged
    }

    /// Unmount any overlayfs view and delete temporary staging storage immediately.
    pub fn teardown(&mut self) {
        {
            let mut guard = stage_registry().lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|entry| entry.id != self.registry_id);
        }
        if let Some(mp) = self.mount_point.take() {
            let _ = recode_ffi::unmount_overlayfs(&mp);
        }
        if let Some(slot) = self.mount_slot.take() {
            recode_ffi::unregister_staged_mount(slot);
        }
        if let Some(dir) = self.tempdir.take() {
            let _ = dir.close();
        }
    }
}

impl Drop for StagedWorkspace {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// Stage a safe copy of `root` using the fastest safe backend for the current OS.
pub fn stage_workspace(root: &Path) -> Result<StagedWorkspace, String> {
    stage_workspace_with_limits(
        root,
        MAX_STAGE_FILES,
        MAX_STAGE_FILE_BYTES,
        MAX_STAGE_TOTAL_BYTES,
    )
}

/// Stage a workspace with explicit file-count and byte limits (for testing and benchmarking).
pub fn stage_workspace_with_limits(
    root: &Path,
    max_files: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<StagedWorkspace, String> {
    let root_held = HeldFolder::open(root)?;
    stage_held_workspace(&root_held, max_files, max_file_bytes, max_total_bytes)
        .map_err(|err| err.to_string())
}

pub(super) fn stage_held_workspace(
    root_held: &HeldFolder,
    max_files: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> std::io::Result<StagedWorkspace> {
    stage_walk_copy(root_held, max_files, max_file_bytes, max_total_bytes)
}

fn register_staged_workspace(
    tempdir: tempfile::TempDir,
    work_path: PathBuf,
    backend: StagingBackend,
    files_staged: usize,
) -> StagedWorkspace {
    let registry_id = NEXT_STAGE_ID.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = stage_registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.push(TrackedStage {
            id: registry_id,
            tempdir_path: tempdir.path().to_path_buf(),
            mount_point: None,
            mount_slot: None,
        });
    }
    StagedWorkspace {
        backend,
        files_staged,
        work_path,
        mount_point: None,
        mount_slot: None,
        registry_id,
        tempdir: Some(tempdir),
    }
}

fn stage_one_file(
    root_held: &HeldFolder,
    staged_held: &HeldFolder,
    rel: &Path,
    max_file_bytes: u64,
    remaining_bytes: u64,
    try_cow: &mut bool,
) -> Option<(u64, bool)> {
    let cap = max_file_bytes.min(remaining_bytes);
    let src_file = root_held.open_file(rel).ok()?;
    let meta = src_file.metadata().ok()?;
    if !meta.is_file() || meta.len() > cap {
        return None;
    }
    let leaf = rel.file_name()?;
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let dst_dir = staged_held.ensure_dir(parent).ok()?;

    #[cfg(unix)]
    if *try_cow {
        match recode_ffi::clone_open_file_to_dir(&src_file, &dst_dir, leaf, cap) {
            Ok(cloned_len) => return Some((cloned_len, true)),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::FileTooLarge
                ) =>
            {
                return None;
            }
            Err(_) => {
                *try_cow = false;
            }
        }
    }

    let mut bytes = Vec::new();
    src_file
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > cap {
        return None;
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = None;
    HeldFolder::write_new_file_in_dir(&dst_dir, leaf, &bytes, mode).ok()?;
    Some((bytes.len() as u64, false))
}

fn stage_walk_copy(
    root_held: &HeldFolder,
    max_files: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> std::io::Result<StagedWorkspace> {
    let staged = crate::work_folder("recode-sandbox-work-").map_err(|err| {
        std::io::Error::other(format!("Could not create sandbox workspace copy: {err}"))
    })?;
    let staged_root = staged.path().canonicalize().map_err(|err| {
        std::io::Error::other(format!("Could not resolve sandbox workspace copy: {err}"))
    })?;
    let staged_held = HeldFolder::open(&staged_root).map_err(std::io::Error::other)?;
    let mut files_copied = 0usize;
    let mut total_bytes = 0u64;
    let mut try_cow = cfg!(any(target_os = "macos", target_os = "linux"));
    let mut used_cow = false;

    let walk_root = root_held.as_ref();
    let mut builder = WalkBuilder::new(walk_root);
    builder
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| {
            entry
                .file_name()
                .to_str()
                .is_none_or(|name| !name.eq_ignore_ascii_case(".git"))
        });

    for item in builder.build() {
        let entry = match item {
            Ok(e) => e,
            Err(_) => continue,
        };
        let src_path = entry.path();
        if src_path == walk_root {
            continue;
        }
        let Ok(rel) = src_path.strip_prefix(walk_root) else {
            continue;
        };
        // Links and special files are not staged. The listing gave the type of every entry.
        let kind = entry.file_type();
        if sensitive_project_path(rel) || !kind.is_some_and(|it| it.is_dir() || it.is_file()) {
            continue;
        }
        if kind.is_some_and(|kind| kind.is_dir()) {
            if root_held.open_dir(rel).is_ok() {
                let _ = staged_held.ensure_dir(rel);
            }
            continue;
        }
        if files_copied >= max_files {
            break;
        }
        let remaining = max_total_bytes.saturating_sub(total_bytes);
        if let Some((written, cow)) = stage_one_file(
            root_held,
            &staged_held,
            rel,
            max_file_bytes,
            remaining,
            &mut try_cow,
        ) {
            if cow {
                used_cow = true;
            }
            files_copied += 1;
            total_bytes = total_bytes.saturating_add(written);
        }
    }

    let backend = if used_cow {
        StagingBackend::Reflink
    } else {
        StagingBackend::HardlinkOrCopy
    };
    Ok(register_staged_workspace(
        staged,
        staged_root,
        backend,
        files_copied,
    ))
}
