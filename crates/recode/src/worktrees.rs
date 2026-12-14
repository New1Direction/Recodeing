//! Managed `.recode/worktrees/` inspection and pruning (`recode worktrees`).

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::paths::Dirs;
use recode_ext::settings;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const DEFAULT_AUTO_PRUNE_DAYS: u16 = 7;
pub(crate) const MAX_WALK_ENTRIES: usize = 200_000;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List managed thread/candidate worktrees under `.recode/worktrees/` with size, age, and git state.
    List {
        /// Project folder to inspect (defaults to the current directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Prune merged or stale managed worktrees under `.recode/worktrees/`.
    Prune {
        /// Project folder to clean (defaults to the current directory).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Remove clean worktrees untouched for at least this many days (defaults to `ui.worktree_auto_prune_days` or 7).
        #[arg(long)]
        days: Option<u16>,
        /// Prune worktrees whose branch is already merged into HEAD.
        #[arg(long)]
        merged: bool,
        /// Show what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Also remove dirty worktrees that have uncommitted changes.
        #[arg(long)]
        force: bool,
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DiskMeasure {
    pub(crate) bytes: u64,
    pub(crate) truncated: bool,
    pub(crate) newest_mtime: Option<SystemTime>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DataDirSplitMeasure {
    pub(crate) total: DiskMeasure,
    pub(crate) bots: DiskMeasure,
    pub(crate) pressings: DiskMeasure,
}

/// Walk `data_dir` once and split out `bots/` and `pressings/` without double-walking them.
pub(crate) fn measure_data_dir_split(data_dir: &Path, max_entries: usize) -> DataDirSplitMeasure {
    let mut out = DataDirSplitMeasure::default();
    let Ok(meta) = std::fs::symlink_metadata(data_dir) else {
        return out;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return out;
    }
    let bots_root = data_dir.join("bots");
    let pressings_root = data_dir.join("pressings");
    let mut stack = vec![data_dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > max_entries {
                out.total.truncated = true;
                out.bots.truncated = true;
                out.pressings.truncated = true;
                return out;
            }
            let path = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if md.file_type().is_symlink() {
                continue;
            }
            if md.is_dir() {
                stack.push(path);
            } else if md.is_file() {
                let len = md.len();
                out.total.bytes = out.total.bytes.saturating_add(len);
                if path.starts_with(&bots_root) {
                    out.bots.bytes = out.bots.bytes.saturating_add(len);
                } else if path.starts_with(&pressings_root) {
                    out.pressings.bytes = out.pressings.bytes.saturating_add(len);
                }
            }
        }
    }
    out
}

/// Recursive symlink-safe disk usage and newest mtime walk bounded to `max_entries`.
pub(crate) fn measure_tree(root: &Path, max_entries: usize) -> DiskMeasure {
    let mut measure = DiskMeasure::default();
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return measure;
    };
    if let Ok(mtime) = meta.modified() {
        measure.newest_mtime = Some(mtime);
    }
    if meta.file_type().is_symlink() {
        return measure;
    }
    if meta.is_file() {
        measure.bytes = meta.len();
        return measure;
    }
    if !meta.is_dir() {
        return measure;
    }

    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > max_entries {
                measure.truncated = true;
                return measure;
            }
            let path = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if let Ok(mtime) = md.modified() {
                measure.newest_mtime = Some(match measure.newest_mtime {
                    Some(prev) if prev > mtime => prev,
                    _ => mtime,
                });
            }
            if md.file_type().is_symlink() {
                continue;
            }
            if md.is_dir() {
                stack.push(path);
            } else if md.is_file() {
                measure.bytes = measure.bytes.saturating_add(md.len());
            }
        }
    }
    measure
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ManagedWorktree {
    pub(crate) name: String,
    pub(crate) project: String,
    pub(crate) path: String,
    pub(crate) branch: Option<String>,
    pub(crate) bytes: u64,
    pub(crate) truncated: bool,
    pub(crate) age_days: Option<u64>,
    pub(crate) dirty: bool,
    pub(crate) merged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PruneItem {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) branch: Option<String>,
    pub(crate) bytes: u64,
    pub(crate) status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PruneReport {
    pub(crate) project: String,
    pub(crate) dry_run: bool,
    pub(crate) days_threshold: Option<u16>,
    pub(crate) include_merged: bool,
    pub(crate) reclaimed_bytes: u64,
    pub(crate) items: Vec<PruneItem>,
}

fn managed_worktrees_root(project: &Path) -> Option<PathBuf> {
    let project_canon = project.canonicalize().ok()?;
    let root = project_canon.join(".recode").join("worktrees");
    if !root.is_dir() {
        return None;
    }
    let root_canon = root.canonicalize().ok()?;
    root_canon.starts_with(&project_canon).then_some(root_canon)
}

fn is_strict_child_dir(parent_canon: &Path, candidate: &Path) -> Option<PathBuf> {
    let md = std::fs::symlink_metadata(candidate).ok()?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return None;
    }
    let canon = candidate.canonicalize().ok()?;
    (canon.starts_with(parent_canon) && canon != parent_canon).then_some(canon)
}

fn git_branch_and_dirty(wt_dir: &Path) -> (Option<String>, bool) {
    let Ok(out) = Command::new("git")
        .args(["status", "--porcelain=v2", "--branch"])
        .current_dir(wt_dir)
        .output()
    else {
        return (None, false);
    };
    if !out.status.success() {
        return (None, false);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut branch = None;
    let mut dirty = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# branch.head ") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() && trimmed != "(detached)" && trimmed != "HEAD" {
                branch = Some(trimmed.to_string());
            }
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            dirty = true;
        }
    }
    (branch, dirty)
}

fn git_merged_branches(project_dir: &Path) -> std::collections::HashSet<String> {
    let mut merged = std::collections::HashSet::new();
    let Ok(out) = Command::new("git")
        .args(["branch", "--merged", "HEAD", "--format=%(refname:short)"])
        .current_dir(project_dir)
        .output()
    else {
        return merged;
    };
    if out.status.success() {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                merged.insert(trimmed.to_string());
            }
        }
    }
    merged
}

/// Inspect all non-symlink directories directly inside `<project>/.recode/worktrees/`.
pub(crate) fn scan_managed_worktrees(project: &Path) -> Vec<ManagedWorktree> {
    let Some(root_canon) = managed_worktrees_root(project) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&root_canon) else {
        return Vec::new();
    };

    let project_name = project
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| project.display().to_string());
    let now = SystemTime::now();
    let merged_set = git_merged_branches(project);
    let mut out = Vec::new();

    for entry in entries.flatten() {
        let candidate = entry.path();
        let Some(wt_canon) = is_strict_child_dir(&root_canon, &candidate) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let measure = measure_tree(&wt_canon, MAX_WALK_ENTRIES);
        let age_days = measure
            .newest_mtime
            .and_then(|mt| now.duration_since(mt).ok())
            .map(|d| d.as_secs() / 86_400);
        let (branch, dirty) = git_branch_and_dirty(&wt_canon);
        let merged = branch.as_deref().is_some_and(|b| merged_set.contains(b));
        out.push(ManagedWorktree {
            name,
            project: project_name.clone(),
            path: wt_canon.display().to_string(),
            branch,
            bytes: measure.bytes,
            truncated: measure.truncated,
            age_days,
            dirty,
            merged,
        });
    }

    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    out
}

fn load_saved_prune_days() -> Option<u16> {
    let dirs = Dirs::from_env().ok()?;
    let loaded = settings::load(&dirs, None, None).ok()?;
    loaded.merged_untrusted().ui.worktree_auto_prune_days
}

pub(crate) fn prune_managed_worktrees(
    project: &Path,
    days: Option<u16>,
    merged: bool,
    dry_run: bool,
    force: bool,
    saved_default_days: Option<u16>,
) -> Result<PruneReport> {
    let project_canon = project
        .canonicalize()
        .with_context(|| format!("cannot inspect project {}", project.display()))?;
    if !project_canon.is_dir() {
        bail!("project must be a directory: {}", project_canon.display());
    }

    let days_threshold = if let Some(d) = days {
        Some(d)
    } else if merged {
        None
    } else {
        Some(saved_default_days.unwrap_or(DEFAULT_AUTO_PRUNE_DAYS))
    };

    let worktrees = scan_managed_worktrees(&project_canon);
    let worktrees_root = managed_worktrees_root(&project_canon);
    let mut reclaimed_bytes = 0u64;
    let mut items = Vec::new();
    let mut deleted_any = false;

    for wt in worktrees {
        let stale = days_threshold
            .is_some_and(|limit| wt.age_days.is_some_and(|age| age >= u64::from(limit)));
        let is_merged = merged && wt.merged;
        if !stale && !is_merged {
            continue;
        }
        if wt.dirty && !force {
            items.push(PruneItem {
                name: wt.name,
                path: wt.path,
                branch: wt.branch,
                bytes: wt.bytes,
                status: "skipped_dirty".to_string(),
            });
            continue;
        }
        if dry_run {
            reclaimed_bytes = reclaimed_bytes.saturating_add(wt.bytes);
            items.push(PruneItem {
                name: wt.name,
                path: wt.path,
                branch: wt.branch,
                bytes: wt.bytes,
                status: "would_prune".to_string(),
            });
            continue;
        }

        let Some(root_canon) = worktrees_root.as_ref() else {
            continue;
        };
        let wt_path = Path::new(&wt.path);
        let Some(verified_wt) = is_strict_child_dir(root_canon, wt_path) else {
            items.push(PruneItem {
                name: wt.name,
                path: wt.path,
                branch: wt.branch,
                bytes: wt.bytes,
                status: "skipped_outside_root".to_string(),
            });
            continue;
        };

        let _ = Command::new("git")
            .args([
                "worktree",
                "remove",
                "--force",
                &verified_wt.to_string_lossy(),
            ])
            .current_dir(&project_canon)
            .output();
        if verified_wt.exists() {
            let _ = std::fs::remove_dir_all(&verified_wt);
        }
        if let Some(branch) = wt.branch.as_deref()
            && branch.starts_with("recode/")
        {
            let _ = Command::new("git")
                .args(["branch", "-D", branch])
                .current_dir(&project_canon)
                .output();
        }

        deleted_any = true;
        reclaimed_bytes = reclaimed_bytes.saturating_add(wt.bytes);
        items.push(PruneItem {
            name: wt.name,
            path: wt.path,
            branch: wt.branch,
            bytes: wt.bytes,
            status: "pruned".to_string(),
        });
    }

    if deleted_any && !dry_run {
        let _ = Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(&project_canon)
            .output();
    }

    Ok(PruneReport {
        project: project_canon.display().to_string(),
        dry_run,
        days_threshold,
        include_merged: merged,
        reclaimed_bytes,
        items,
    })
}

pub(crate) fn run(action: Action) -> Result<()> {
    match action {
        Action::List { project, json } => {
            let project_dir = project
                .unwrap_or_else(|| PathBuf::from("."))
                .canonicalize()
                .context("cannot open project directory")?;
            let list = scan_managed_worktrees(&project_dir);
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            if list.is_empty() {
                println!(
                    "No managed worktrees under {}/.recode/worktrees.",
                    project_dir.display()
                );
                return Ok(());
            }
            for wt in list {
                let age = wt
                    .age_days
                    .map_or_else(|| "—".to_string(), |d| format!("{d}d"));
                let size = recode_tui::monitor::format_bytes(wt.bytes);
                let size_str = if wt.truncated {
                    format!("{size}+")
                } else {
                    size
                };
                let flags = match (wt.dirty, wt.merged) {
                    (true, true) => "dirty,merged",
                    (true, false) => "dirty",
                    (false, true) => "merged",
                    (false, false) => "clean",
                };
                println!(
                    "{:<18} {:>9} {:>4} {:<12} {} ({})",
                    wt.name,
                    size_str,
                    age,
                    flags,
                    wt.branch.as_deref().unwrap_or("detached"),
                    wt.path
                );
            }
            Ok(())
        }
        Action::Prune {
            project,
            days,
            merged,
            dry_run,
            force,
            json,
        } => {
            let project_dir = project
                .unwrap_or_else(|| PathBuf::from("."))
                .canonicalize()
                .context("cannot open project directory")?;
            let saved_days = load_saved_prune_days();
            let report =
                prune_managed_worktrees(&project_dir, days, merged, dry_run, force, saved_days)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }
            if report.items.is_empty() {
                println!(
                    "No managed worktrees matched prune criteria in {}.",
                    report.project
                );
                return Ok(());
            }
            for item in &report.items {
                println!(
                    "{:<14} {:<18} {:>9} {}",
                    item.status,
                    item.name,
                    recode_tui::monitor::format_bytes(item.bytes),
                    item.path
                );
            }
            let verb = if report.dry_run {
                "Would reclaim"
            } else {
                "Reclaimed"
            };
            println!(
                "{verb}: {}",
                recode_tui::monitor::format_bytes(report.reclaimed_bytes)
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("git command");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init"]);
        run(&["config", "user.name", "Recode Test"]);
        run(&["config", "user.email", "test@local"]);
        fs::write(dir.join("README.md"), "hello\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
    }

    #[test]
    fn list_dry_run_dirty_guard_and_prune_work_on_managed_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();
        init_repo(&repo);

        let wt_root = repo.join(".recode").join("worktrees");
        fs::create_dir_all(&wt_root).unwrap();

        let add_wt = |name: &str, branch: &str| {
            let path = wt_root.join(name);
            let out = Command::new("git")
                .args([
                    "worktree",
                    "add",
                    "-b",
                    branch,
                    &path.to_string_lossy(),
                    "HEAD",
                ])
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success());
            path
        };

        let clean_wt = add_wt("thr-clean", "recode/thr-clean");
        let dirty_wt = add_wt("thr-dirty", "recode/thr-dirty");
        fs::write(dirty_wt.join("uncommitted.txt"), "work in progress").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, wt_root.join("escape-link")).unwrap();
        }

        // Scan ignores symlinks and detects dirty vs clean.
        let listed = scan_managed_worktrees(&repo);
        assert_eq!(listed.len(), 2);
        let dirty_entry = listed.iter().find(|w| w.name == "thr-dirty").unwrap();
        assert!(dirty_entry.dirty);
        assert!(dirty_entry.bytes > 0);
        let clean_entry = listed.iter().find(|w| w.name == "thr-clean").unwrap();
        assert!(!clean_entry.dirty);

        // Dry run keeps everything on disk.
        let dry = prune_managed_worktrees(&repo, Some(0), false, true, false, None).unwrap();
        assert!(clean_wt.exists());
        assert!(dirty_wt.exists());
        assert!(
            dry.items
                .iter()
                .any(|i| i.name == "thr-clean" && i.status == "would_prune")
        );
        assert!(
            dry.items
                .iter()
                .any(|i| i.name == "thr-dirty" && i.status == "skipped_dirty")
        );

        // Real prune with days=0 removes clean worktree, skips dirty without --force, never touches symlink target.
        let report = prune_managed_worktrees(&repo, Some(0), false, false, false, None).unwrap();
        assert!(!clean_wt.exists());
        assert!(dirty_wt.exists());
        assert!(outside.join("secret.txt").exists());
        assert!(
            report
                .items
                .iter()
                .any(|i| i.name == "thr-clean" && i.status == "pruned")
        );
        assert!(
            report
                .items
                .iter()
                .any(|i| i.name == "thr-dirty" && i.status == "skipped_dirty")
        );

        // Force removes dirty worktree too.
        let forced = prune_managed_worktrees(&repo, Some(0), false, false, true, None).unwrap();
        assert!(!dirty_wt.exists());
        assert!(
            forced
                .items
                .iter()
                .any(|i| i.name == "thr-dirty" && i.status == "pruned")
        );
    }
}
