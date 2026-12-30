//! Project-anchored resolution of Git checkouts and linked worktrees.
//!
//! On Linux, Landlock cannot mark `<worktree>/.git` read-only inside a writable worktree, so a
//! sandboxed command can replace `<worktree>/.git` with a pointer, symlink, or fake `.git/`
//! directory. [`Checkout::open_worktree`] ignores `<worktree>/.git` completely: it resolves the
//! worktree's real admin directory (`<common_dir>/worktrees/<entry>`) from the **project's** side,
//! verifies that `<entry>/gitdir` points back to the pinned worktree's exact directory identity,
//! and constructs every Git command with `--git-dir <entry> --work-tree .` and `current_dir`
//! pinned to the open worktree descriptor.

use super::pin::{DirId, PinError, PinnedDir, normalize_lexical, with_real_top};
use super::start::{command_with_git_excluding, git_command_excluding};
use super::{CommitError, printed_by};
use recode_core::Coded;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Maximum size of a `.git`, `gitdir`, or `commondir` metadata pointer file.
const MAX_POINTER_BYTES: usize = 8 * 1024;

/// Why a checkout or linked worktree could not be resolved or operated on safely.
#[derive(Debug, thiserror::Error)]
pub enum CheckoutError {
    #[error(
        "the folder is not where it was: a link took the place of {}",
        .0.display()
    )]
    Replaced(PathBuf),
    #[error("{} is not inside a Git repository", .0.display())]
    NotRepository(PathBuf),
    #[error("{} is not a registered worktree of this project", .0.display())]
    NotRegistered(PathBuf),
    #[error("multiple worktree entries match {}", .0.display())]
    Ambiguous(PathBuf),
    #[error("worktree Git metadata is invalid: {0}")]
    InvalidAdmin(String),
    #[error("cannot inspect {}: {why}", .path.display())]
    Io { path: PathBuf, why: String },
    #[error("{0}")]
    Git(String),
}

impl Coded for CheckoutError {
    fn code(&self) -> &'static str {
        match self {
            Self::Replaced(_) => "path_replaced",
            Self::NotRepository(_) => "not_repository",
            Self::NotRegistered(_) => "worktree_not_registered",
            Self::Ambiguous(_) => "worktree_ambiguous",
            Self::InvalidAdmin(_) => "worktree_admin_invalid",
            Self::Io { .. } => "checkout_io",
            Self::Git(_) => "git_refused",
        }
    }
}

impl From<PinError> for CheckoutError {
    fn from(err: PinError) -> Self {
        match err {
            PinError::Replaced(path) => Self::Replaced(path),
            PinError::Io { path, why } => Self::Io {
                path,
                why: why.to_string(),
            },
        }
    }
}

impl From<CheckoutError> for CommitError {
    fn from(err: CheckoutError) -> Self {
        Self::Git(err.to_string())
    }
}

impl From<CheckoutError> for String {
    fn from(err: CheckoutError) -> Self {
        err.to_string()
    }
}

/// A verified Git checkout (main project or linked worktree) whose Git admin directory is resolved
/// independently of `<worktree>/.git` and whose working directory is pinned by open descriptor.
#[derive(Debug)]
#[must_use = "the checkout is pinned only while this handle is alive"]
pub struct Checkout {
    work_tree: PinnedDir,
    /// Value passed to `--work-tree` / `GIT_WORK_TREE`. `"."` when `work_tree` is the top of the
    /// worktree (so Git resolves it via the pinned cwd inode); canonical repo root when `work_tree`
    /// is a subdirectory of the main project.
    work_tree_arg: PathBuf,
    admin_dir: PinnedDir,
    common_dir: PinnedDir,
    is_linked_worktree: bool,
}

struct ProjectGit {
    repo_root: Option<PathBuf>,
    git_dir: PinnedDir,
    common_dir: PinnedDir,
    common_id: DirId,
}

impl Checkout {
    /// Resolves a linked worktree strictly from `project`'s Git common dir (`<common>/worktrees/`),
    /// completely ignoring `<worktree>/.git`.
    pub fn open_worktree(project: &Path, worktree: &Path) -> Result<Self, CheckoutError> {
        let proj_git = resolve_project_git(project)?;
        let held_wt = PinnedDir::open(worktree)?;
        open_linked_from_common(proj_git, held_wt)
    }

    /// Resolves `folder` within `project`: if `folder` is the same directory inode as `project`,
    /// opens the project checkout; otherwise resolves `folder` as a linked worktree of `project`.
    pub fn open_in_project(project: &Path, folder: &Path) -> Result<Self, CheckoutError> {
        let held_project = PinnedDir::open(project)?;
        let held_folder = PinnedDir::open(folder)?;
        let proj_id = held_project.identity().map_err(|why| CheckoutError::Io {
            path: project.to_path_buf(),
            why: why.to_string(),
        })?;
        let folder_id = held_folder.identity().map_err(|why| CheckoutError::Io {
            path: folder.to_path_buf(),
            why: why.to_string(),
        })?;
        let proj_git = resolve_project_git(project)?;
        if proj_id == folder_id {
            let work_tree_arg = match &proj_git.repo_root {
                Some(root) => {
                    let root_dir = PinnedDir::open(root)?;
                    let root_id = root_dir.identity().map_err(|why| CheckoutError::Io {
                        path: root.clone(),
                        why: why.to_string(),
                    })?;
                    if root_id == folder_id {
                        PathBuf::from(".")
                    } else {
                        root_dir.real_path().to_path_buf()
                    }
                }
                None => PathBuf::from("."),
            };
            return Ok(Self {
                work_tree: held_folder,
                work_tree_arg,
                admin_dir: proj_git.git_dir,
                common_dir: proj_git.common_dir,
                is_linked_worktree: false,
            });
        }
        open_linked_from_common(proj_git, held_folder)
    }

    /// Pins a linked worktree at startup (before untrusted commands run in it) when only the
    /// worktree path is known. Returns `Ok(None)` if `folder` is not a linked worktree.
    pub fn open_self_worktree(folder: &Path) -> Result<Option<Self>, CheckoutError> {
        let held_wt = PinnedDir::open(folder)?;
        let Ok(raw) = held_wt.read_file_bounded(Path::new(".git"), MAX_POINTER_BYTES) else {
            return Ok(None);
        };
        let Some(target) = parse_gitdir_pointer(&raw, held_wt.real_path()) else {
            return Ok(None);
        };
        let admin_dir = PinnedDir::open(&target)?;
        let Ok(common_raw) = admin_dir.read_file_bounded(Path::new("commondir"), MAX_POINTER_BYTES)
        else {
            return Ok(None);
        };
        let Some(common_path) = resolve_relative_pointer(&common_raw, admin_dir.real_path()) else {
            return Err(CheckoutError::InvalidAdmin(
                "invalid commondir pointer".to_owned(),
            ));
        };
        let common_dir = PinnedDir::open(&common_path)?;
        let common_id = common_dir.identity().map_err(|why| CheckoutError::Io {
            path: common_path,
            why: why.to_string(),
        })?;
        // Verify from the common_dir/worktrees side that this folder is genuinely registered.
        let proj_git = ProjectGit {
            repo_root: None,
            git_dir: common_dir.try_clone()?,
            common_dir,
            common_id,
        };
        open_linked_from_common(proj_git, held_wt).map(Some)
    }

    /// Builds a `git` command pinned to this checkout's verified admin dir and work tree.
    ///
    /// Uses `--git-dir <real_admin_dir> --work-tree <arg>` with `current_dir` pinned to the open
    /// worktree descriptor, scrubs inherited `GIT_DIR` / `GIT_WORK_TREE` / `GIT_COMMON_DIR`, and
    /// excludes this checkout's work tree and admin dir from `PATH`.
    pub fn git_command(&self) -> Command {
        let mut cmd =
            git_command_excluding(&[self.work_tree.real_path(), self.admin_dir.real_path()]);
        cmd.env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .arg("--git-dir")
            .arg(self.admin_dir.real_path())
            .arg("--work-tree")
            .arg(&self.work_tree_arg)
            .current_dir(self.work_tree.as_ref());
        cmd
    }

    /// Builds a `git` command setting `GIT_DIR` and `GIT_WORK_TREE` in the environment instead of
    /// CLI flags, so callers like `project_git::looking` can override `GIT_DIR=/dev/null` on error.
    pub fn git_command_env(&self) -> Command {
        let mut cmd =
            git_command_excluding(&[self.work_tree.real_path(), self.admin_dir.real_path()]);
        cmd.env_remove("GIT_COMMON_DIR")
            .env("GIT_DIR", self.admin_dir.real_path())
            .env("GIT_WORK_TREE", &self.work_tree_arg)
            .current_dir(self.work_tree.as_ref());
        cmd
    }

    /// Builds a `program` command (such as `gh`) with `GIT_DIR` and `GIT_WORK_TREE` pinned to this
    /// checkout's verified admin directory and this checkout excluded from `PATH`.
    pub fn command_with_git(&self, program: &str) -> Command {
        let mut cmd = command_with_git_excluding(
            program,
            &[self.work_tree.real_path(), self.admin_dir.real_path()],
        );
        cmd.env_remove("GIT_COMMON_DIR")
            .env("GIT_DIR", self.admin_dir.real_path())
            .env("GIT_WORK_TREE", self.work_tree.real_path())
            .current_dir(self.work_tree.as_ref());
        cmd
    }

    /// Runs `git` with `args` inside this checkout without reading stdin.
    pub fn git<A: AsRef<OsStr>>(&self, args: &[A]) -> Result<String, CheckoutError> {
        let output = self
            .git_command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| CheckoutError::Git(format!("git could not be started: {err}")))?;
        printed_by(&output).map_err(CheckoutError::Git)
    }

    /// Opens a regular file inside the verified Git admin directory (`index`, `locked`, `HEAD`,
    /// `MERGE_HEAD`, etc.) with `O_NOFOLLOW`.
    pub fn open_admin_file(&self, rel: &Path) -> io::Result<File> {
        self.admin_dir.open_file(rel)
    }

    /// Opens a regular file inside the pinned worktree directory with `O_NOFOLLOW`.
    pub fn open_work_file(&self, rel: &Path) -> io::Result<File> {
        self.work_tree.open_file(rel)
    }

    /// Whether this worktree's admin directory has a `locked` marker file.
    pub fn is_locked(&self) -> bool {
        self.admin_dir.open_file(Path::new("locked")).is_ok()
    }

    /// Caller-supplied path of the working tree.
    pub fn work_tree_path(&self) -> &Path {
        self.work_tree.path()
    }

    /// Descriptor-anchored working directory name suitable for `Command::current_dir`.
    pub fn work_tree_cwd(&self) -> &Path {
        self.work_tree.as_ref()
    }

    /// Canonical symlink-free path of the verified Git admin directory (`--git-dir`).
    pub fn git_dir_path(&self) -> &Path {
        self.admin_dir.real_path()
    }

    pub(crate) fn work_tree_arg(&self) -> &Path {
        &self.work_tree_arg
    }

    pub(crate) fn work_tree_pin(&self) -> &PinnedDir {
        &self.work_tree
    }

    /// Whether this checkout is a linked worktree (rather than the main project repository).
    pub fn is_linked_worktree(&self) -> bool {
        self.is_linked_worktree
    }

    /// Resolves a registered submodule's Git directory strictly from `<admin_dir>/modules/<name>`
    /// or `<common_dir>/modules/<name>`, ignoring `<worktree>/<sub_path>/.git`.
    pub fn resolve_submodule(
        &self,
        sub_name: &str,
        sub_path: &Path,
    ) -> Result<Option<Self>, CheckoutError> {
        let name_path = Path::new(sub_name);
        if name_path.as_os_str().is_empty()
            || !name_path
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Ok(None);
        }
        let sub_wt = self.work_tree.open_dir_rel(sub_path)?;
        let rel_mod = Path::new("modules").join(name_path);
        let mod_dir = match self.admin_dir.open_dir_rel(&rel_mod) {
            Ok(dir) => dir,
            Err(_) => match self.common_dir.open_dir_rel(&rel_mod) {
                Ok(dir) => dir,
                Err(_) => return Ok(None),
            },
        };
        if mod_dir.open_file(Path::new("HEAD")).is_err() {
            return Ok(None);
        }
        let common_dir = mod_dir.try_clone()?;
        Ok(Some(Self {
            work_tree: sub_wt,
            work_tree_arg: PathBuf::from("."),
            admin_dir: mod_dir,
            common_dir,
            is_linked_worktree: true,
        }))
    }
}

/// Whether `folder` is in a repository: its own, or that of a folder around it. Reads the disk and starts no program. One
/// that is there and cannot be read counts too, so that whoever needs it says what is wrong with it.
pub fn is_in_repository(folder: &Path) -> bool {
    match resolve_own_git(folder) {
        // A folder that is only called `.git` is none.
        Ok(found) => found.git_dir.open_file(Path::new("HEAD")).is_ok(),
        Err(CheckoutError::NotRepository(_)) => false,
        Err(_) => true,
    }
}

/// As [`resolve_own_git`], or the repository that Recodeing keeps for a folder without one ([`super::private`]).
fn resolve_project_git(project: &Path) -> Result<ProjectGit, CheckoutError> {
    let none = match resolve_own_git(project) {
        Err(none @ CheckoutError::NotRepository(_)) => none,
        found => return found,
    };
    let Some(dir) = super::private::of(project) else {
        return Err(none);
    };
    let git_dir = PinnedDir::open(&dir)?;
    let common_id = git_dir.identity().map_err(|why| CheckoutError::Io {
        path: dir,
        why: why.to_string(),
    })?;
    Ok(ProjectGit {
        repo_root: Some(PinnedDir::open(project)?.real_path().to_path_buf()),
        common_dir: git_dir.try_clone()?,
        git_dir,
        common_id,
    })
}

/// Resolves `project`'s Git directory and common directory strictly from the project side without
/// invoking `git`.
fn resolve_own_git(project: &Path) -> Result<ProjectGit, CheckoutError> {
    let held_project = PinnedDir::open(project)?;
    let start_real = held_project.real_path().to_path_buf();
    for ancestor in start_real.ancestors() {
        let Ok(dir) = PinnedDir::open(ancestor) else {
            continue;
        };
        if let Ok(git_dir) = dir.open_child_dir(OsStr::new(".git")) {
            let common_dir = git_dir.try_clone()?;
            let common_id = common_dir.identity().map_err(|why| CheckoutError::Io {
                path: common_dir.path().to_path_buf(),
                why: why.to_string(),
            })?;
            return Ok(ProjectGit {
                repo_root: Some(ancestor.to_path_buf()),
                git_dir,
                common_dir,
                common_id,
            });
        }
        if let Ok(raw) = dir.read_file_bounded(Path::new(".git"), MAX_POINTER_BYTES) {
            let Some(target) = parse_gitdir_pointer(&raw, dir.real_path()) else {
                return Err(CheckoutError::InvalidAdmin(format!(
                    "{}/.git has an invalid gitdir pointer",
                    ancestor.display()
                )));
            };
            let git_dir = PinnedDir::open(&target)?;
            let common_dir =
                match git_dir.read_file_bounded(Path::new("commondir"), MAX_POINTER_BYTES) {
                    Ok(common_raw) => {
                        let Some(common_path) =
                            resolve_relative_pointer(&common_raw, git_dir.real_path())
                        else {
                            return Err(CheckoutError::InvalidAdmin(
                                "invalid commondir pointer".to_owned(),
                            ));
                        };
                        PinnedDir::open(&common_path)?
                    }
                    Err(_) => git_dir.try_clone()?,
                };
            let common_id = common_dir.identity().map_err(|why| CheckoutError::Io {
                path: common_dir.path().to_path_buf(),
                why: why.to_string(),
            })?;
            return Ok(ProjectGit {
                repo_root: Some(ancestor.to_path_buf()),
                git_dir,
                common_dir,
                common_id,
            });
        }
        // Bare repository layout at the project path itself.
        if ancestor == start_real
            && dir.open_file(Path::new("HEAD")).is_ok()
            && dir.open_child_dir(OsStr::new("objects")).is_ok()
            && dir.open_child_dir(OsStr::new("refs")).is_ok()
        {
            let common_dir = dir.try_clone()?;
            let common_id = common_dir.identity().map_err(|why| CheckoutError::Io {
                path: common_dir.path().to_path_buf(),
                why: why.to_string(),
            })?;
            return Ok(ProjectGit {
                repo_root: None,
                git_dir: dir,
                common_dir,
                common_id,
            });
        }
    }
    Err(CheckoutError::NotRepository(project.to_path_buf()))
}

fn open_linked_from_common(
    proj_git: ProjectGit,
    held_wt: PinnedDir,
) -> Result<Checkout, CheckoutError> {
    let wt_id = held_wt.identity().map_err(|why| CheckoutError::Io {
        path: held_wt.path().to_path_buf(),
        why: why.to_string(),
    })?;
    let worktrees_dir = match proj_git.common_dir.open_child_dir(OsStr::new("worktrees")) {
        Ok(dir) => dir,
        Err(PinError::Replaced(path)) => return Err(CheckoutError::Replaced(path)),
        Err(PinError::Io { .. }) => {
            return Err(CheckoutError::NotRegistered(held_wt.path().to_path_buf()));
        }
    };
    let entries = fs::read_dir(worktrees_dir.real_path()).map_err(|why| CheckoutError::Io {
        path: worktrees_dir.path().to_path_buf(),
        why: why.to_string(),
    })?;

    let mut exact: Option<PinnedDir> = None;
    let mut compat: Option<PinnedDir> = None;
    let mut compat_ambiguous = false;
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Ok(entry_dir) = worktrees_dir.open_child_dir(&name) else {
            continue;
        };
        let Ok(raw_gitdir) = entry_dir.read_file_bounded(Path::new("gitdir"), MAX_POINTER_BYTES)
        else {
            continue;
        };
        let Some(pointed_wt) = worktree_path_from_gitdir(&raw_gitdir, entry_dir.real_path()) else {
            continue;
        };
        if let Ok(pointed_dir) = PinnedDir::open(&pointed_wt) {
            if pointed_dir.identity().ok() == Some(wt_id.clone()) {
                if exact.is_some() {
                    return Err(CheckoutError::Ambiguous(held_wt.path().to_path_buf()));
                }
                exact = Some(entry_dir);
            }
            continue;
        }
        // Fallback for a trusted project `<entry>/gitdir` whose ancestor (e.g. a moved `$HOME` or
        // data directory on another disk) is now behind a symlink, while the leaf itself is not a
        // symlink and resolves to the exact pinned directory identity.
        if let Ok(lmeta) = fs::symlink_metadata(&pointed_wt)
            && !lmeta.file_type().is_symlink()
            && lmeta.is_dir()
            && DirId::of_path(&pointed_wt).ok() == Some(wt_id.clone())
        {
            if compat.is_some() {
                compat_ambiguous = true;
            } else {
                compat = Some(entry_dir);
            }
        }
    }

    let admin_dir = match exact {
        Some(dir) => dir,
        None if compat_ambiguous => {
            return Err(CheckoutError::Ambiguous(held_wt.path().to_path_buf()));
        }
        None => compat.ok_or_else(|| CheckoutError::NotRegistered(held_wt.path().to_path_buf()))?,
    };
    verify_admin_dir(&admin_dir, &proj_git.common_id)?;
    Ok(Checkout {
        work_tree: held_wt,
        work_tree_arg: PathBuf::from("."),
        admin_dir,
        common_dir: proj_git.common_dir,
        is_linked_worktree: true,
    })
}

fn verify_admin_dir(admin_dir: &PinnedDir, expected_common: &DirId) -> Result<(), CheckoutError> {
    admin_dir.open_file(Path::new("HEAD")).map_err(|why| {
        CheckoutError::InvalidAdmin(format!(
            "{}/HEAD is missing or not a regular file: {why}",
            admin_dir.path().display()
        ))
    })?;
    let common_raw = admin_dir
        .read_file_bounded(Path::new("commondir"), MAX_POINTER_BYTES)
        .map_err(|why| {
            CheckoutError::InvalidAdmin(format!(
                "{}/commondir could not be read: {why}",
                admin_dir.path().display()
            ))
        })?;
    let common_path = resolve_relative_pointer(&common_raw, admin_dir.real_path())
        .ok_or_else(|| CheckoutError::InvalidAdmin("commondir pointer is invalid".to_owned()))?;
    let resolved_common = PinnedDir::open(&common_path)?;
    let resolved_id = resolved_common
        .identity()
        .map_err(|why| CheckoutError::Io {
            path: common_path,
            why: why.to_string(),
        })?;
    if &resolved_id != expected_common {
        return Err(CheckoutError::InvalidAdmin(format!(
            "{}/commondir does not point back to the project repository",
            admin_dir.path().display()
        )));
    }
    let config_wt = admin_dir.real_path().join("config.worktree");
    if config_wt.symlink_metadata().is_ok() {
        admin_dir
            .open_file(Path::new("config.worktree"))
            .map_err(|why| {
                CheckoutError::InvalidAdmin(format!(
                    "{}/config.worktree is not a regular file: {why}",
                    admin_dir.path().display()
                ))
            })?;
    }
    Ok(())
}

fn parse_gitdir_pointer(raw: &[u8], base_dir: &Path) -> Option<PathBuf> {
    let text = std::str::from_utf8(raw).ok()?;
    let line = text.lines().next()?;
    let rest = line.strip_prefix("gitdir:")?.trim();
    resolve_pointer_str(rest, base_dir)
}

fn resolve_relative_pointer(raw: &[u8], base_dir: &Path) -> Option<PathBuf> {
    let text = std::str::from_utf8(raw)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    resolve_pointer_str(text, base_dir)
}

fn resolve_pointer_str(raw: &str, base_dir: &Path) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_dir.join(candidate)
    };
    let normalized = normalize_lexical(&joined)?;
    with_real_top(&normalized).ok()
}

fn worktree_path_from_gitdir(raw: &[u8], entry_dir: &Path) -> Option<PathBuf> {
    let text = std::str::from_utf8(raw)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    if text.is_empty() {
        return None;
    }
    let candidate = Path::new(text);
    if candidate.file_name() != Some(OsStr::new(".git")) {
        return None;
    }
    let wt_parent = candidate.parent()?;
    let joined = if wt_parent.is_absolute() {
        wt_parent.to_path_buf()
    } else {
        entry_dir.join(wt_parent)
    };
    let normalized = normalize_lexical(&joined)?;
    with_real_top(&normalized).ok()
}
