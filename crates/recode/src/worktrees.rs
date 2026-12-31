//! Managed `.recode/worktrees/` inspection and pruning (`recode worktrees`).

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::paths::Dirs;
use recode_ext::settings;
use recode_tape::checkout::{self, Checkout, CommitError};
use serde::Serialize;
use std::path::{Path, PathBuf};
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
        /// Prune worktrees whose branch had commits that are all merged into HEAD.
        #[arg(long)]
        merged: bool,
        /// Show what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
        /// Also remove worktrees with work that is nowhere else: uncommitted changes, commits on no branch, or a Git repository of its own.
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
    /// It has changes that are not committed, or Git cannot say whether it has.
    pub(crate) dirty: bool,
    /// Git could say what is changed in it.
    pub(crate) status_known: bool,
    /// Its branch had commits of its own, and `HEAD` has them all.
    pub(crate) merged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct PruneItem {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) branch: Option<String>,
    pub(crate) bytes: u64,
    pub(crate) status: String,
    /// What would be lost with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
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

/// The branch of a worktree, and whether it has changes. `None` when Git cannot say or the folder
/// is not a registered linked worktree of `project`.
fn git_branch_and_dirty(project: &Path, wt_dir: &Path) -> Option<(Option<String>, bool)> {
    let wt = Checkout::open_worktree(project, wt_dir).ok()?;
    // New files too, whatever the settings say.
    let text = wt
        .git(&[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ])
        .ok()?;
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
    Some((branch, dirty))
}

/// The branches that `HEAD` has all of. None when Git cannot say.
fn git_merged_branches(project_dir: &Path) -> std::collections::HashSet<String> {
    let merged = ["branch", "--merged", "HEAD", "--format=%(refname:short)"];
    let merged = checkout::git(project_dir, &merged).unwrap_or_default();
    let names = merged.lines().map(str::trim);
    names
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether a branch has had commits since it was made. A thread that has changed nothing yet, or still works on its
/// first change, has a branch that every later commit of the project "merged".
fn has_begun(project_dir: &Path, branch: &str) -> bool {
    let branch = format!("refs/heads/{branch}");
    let moves = ["reflog", "show", "--format=%H", &branch, "--"];
    // Without that list nobody can tell, and the worktree waits until it is old.
    let moves = checkout::git(project_dir, &moves).unwrap_or_default();
    let mut commits = moves.lines();
    let latest = commits.next();
    commits.any(|commit| Some(commit) != latest)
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
        let state = git_branch_and_dirty(project, &wt_canon);
        let status_known = state.is_some();
        // What cannot be looked at counts as changed, so that nothing unsaved is removed.
        let (branch, dirty) = state.unwrap_or((None, true));
        let merged = branch
            .as_deref()
            .is_some_and(|b| merged_set.contains(b) && has_begun(project, b));
        out.push(ManagedWorktree {
            name,
            project: project_name.clone(),
            path: wt_canon.display().to_string(),
            branch,
            bytes: measure.bytes,
            truncated: measure.truncated,
            age_days,
            dirty,
            status_known,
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

fn prune_item(wt: ManagedWorktree, status: &str, reason: Option<String>) -> PruneItem {
    PruneItem {
        name: wt.name,
        path: wt.path,
        branch: wt.branch,
        bytes: wt.bytes,
        status: status.to_string(),
        reason,
    }
}

/// Why a worktree stays unless `--force` is given: it has work that is nowhere else.
fn reason_to_keep(project: &Path, wt: &ManagedWorktree) -> Option<(&'static str, Option<String>)> {
    if !wt.status_known {
        return Some(("skipped_unknown", None));
    }
    if wt.dirty {
        return Some(("skipped_dirty", None));
    }
    let folder = Path::new(&wt.path);
    let Ok(checkout) = Checkout::open_worktree(project, folder) else {
        return Some(("skipped_unknown", None));
    };
    if checkout.is_locked() {
        return Some(("skipped_locked", None));
    }
    match checkout.commits_on_no_branch() {
        Ok(0) => {}
        Ok(count) => {
            let reason = format!("{count} commit(s) are on no branch");
            return Some(("skipped_commits", Some(reason)));
        }
        Err(why) => return Some(("skipped_unknown", Some(why.to_string()))),
    }
    let why = checkout.refuse_inner_work().err()?;
    let status = match why {
        CommitError::Git(_) => "skipped_unknown",
        _ => "skipped_repository",
    };
    Some((status, Some(why.to_string())))
}

/// Removes a worktree, and its branch when that is one of Recodeing's own. What became of it.
fn remove_worktree(project: &Path, root: &Path, wt: &ManagedWorktree, force: bool) -> &'static str {
    let Some(verified_wt) = is_strict_child_dir(root, Path::new(&wt.path)) else {
        return "skipped_outside_root";
    };
    // Whether the folder is still there says more than Git.
    let _ = checkout::remove_worktree(project, &verified_wt);
    if verified_wt.exists() && (force || is_strict_child_dir(root, &verified_wt).is_some()) {
        // Re-check symlink before fallback removal (e.g., locked worktree with `--force` or
        // unregistered directory left under `.recode/worktrees/`).
        if is_strict_child_dir(root, &verified_wt).is_some() {
            let _ = std::fs::remove_dir_all(&verified_wt);
        }
    }
    if verified_wt.exists() {
        return "not_removed";
    }
    if let Some(branch) = wt.branch.as_deref()
        && branch.starts_with("recode/")
    {
        // Without `--force` a branch stays if it has commits that are nowhere else.
        let _ = checkout::git(
            project,
            &["branch", if force { "-D" } else { "-d" }, branch],
        );
    }
    "pruned"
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
        if !force && let Some((status, reason)) = reason_to_keep(&project_canon, &wt) {
            items.push(prune_item(wt, status, reason));
            continue;
        }
        if dry_run {
            reclaimed_bytes = reclaimed_bytes.saturating_add(wt.bytes);
            items.push(prune_item(wt, "would_prune", None));
            continue;
        }

        let Some(root_canon) = worktrees_root.as_ref() else {
            continue;
        };
        let status = remove_worktree(&project_canon, root_canon, &wt, force);
        if status == "pruned" {
            deleted_any = true;
            reclaimed_bytes = reclaimed_bytes.saturating_add(wt.bytes);
        }
        items.push(prune_item(wt, status, None));
    }

    if deleted_any && !dry_run {
        let _ = checkout::change_worktrees(&project_canon, &["prune"]);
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
    // The copies of a folder without a repository are of one that Recodeing keeps.
    if let Ok(dirs) = recode_core::paths::Dirs::from_env() {
        recode_tools::folder_copies::begin(&dirs.data);
    }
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
                    _ if !wt.status_known => "unknown",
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
                if let Some(reason) = &item.reason {
                    println!("               {reason}");
                }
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
mod tests;
