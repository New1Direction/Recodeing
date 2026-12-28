//! What publishing sends, and whether a credential is in it.
//!
//! Each way of publishing has one list of files: [`web_release`] for a web app, [`git_changes`] for a
//! commit and a push. The scan reads that list and so does the copy, so what is sent was looked at.
//!
//! For a commit and a push this is the look before anything is done. Whether the push goes ahead is
//! decided right before it, from what Git would send (`recode_tape::outgoing`). Both let through a value
//! that is still to be filled in, and what the remote has in the same file already.
//!
//! # Limits
//!
//! - It knows the shapes of common credentials (`recode_tape::outgoing`), not every secret. What is inside an
//!   archive is not recognized.
//! - What the remote has is what Git last saw there. The dashboard looks as soon as a project is open, so
//!   nobody is asked: that would run what the project names.
//! - A file that changes between the scan and the copy is sent as it is then.
//! - A commit that was not pushed yet is looked at through its files as they are now. A credential that
//!   was in it, and is gone since, is seen only right before the push.
//! - A file that only a filter of the project encrypts (git-crypt) counts as changed, as it is on the disk.
//!   A credential in it stops the publishing, although a commit would have it encrypted.
//! - The app's saved data is published with a web app and is not scanned, except when it is pushed to
//!   GitHub Pages.

use super::ship_consent::{KeysInFiles, without_public_keys};
use crate::project_git;
use recode_core::paths::sensitive_project_component;
use recode_tape::checkout::everything::WORKTREES;
use recode_tape::checkout::git_command;
use recode_tape::outgoing::{self, Found, MAX_SCANNED_BYTES, shortened, shown_path};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// A larger file is not published.
pub(super) const MAX_PUBLISHED_ASSET_BYTES: u64 = 12 * 1024 * 1024;

/// The files of a web app that are published, relative to its root.
#[derive(Debug, Default)]
pub(super) struct WebRelease {
    pub(super) files: Vec<PathBuf>,
    /// What stays behind, each with the reason. Folders that never belong to an app are not listed.
    pub(super) left_out: Vec<(PathBuf, &'static str)>,
}

impl WebRelease {
    /// One line for each file that stays behind.
    pub(super) fn left_out_lines(&self) -> Vec<String> {
        let lines = self.left_out.iter();
        lines
            .map(|(path, reason)| format!("{}: {reason}", path.display()))
            .collect()
    }
}

pub(super) fn web_release(root: &Path) -> io::Result<WebRelease> {
    let mut release = WebRelease::default();
    collect(root, Path::new(""), &mut release)?;
    release.files.sort_unstable();
    release.left_out.sort_unstable();
    Ok(release)
}

fn collect(root: &Path, folder: &Path, release: &mut WebRelease) -> io::Result<()> {
    for entry in fs::read_dir(root.join(folder))? {
        let entry = entry?;
        let name = entry.file_name();
        let skipped = [".git", ".recode", ".ssh", "node_modules", "target"];
        if skipped.iter().any(|skipped| name == *skipped) || name.as_bytes().starts_with(b".env") {
            continue;
        }
        let path = folder.join(&name);
        let meta = entry.metadata()?;
        let reason = if sensitive_project_component(&name) {
            "its name is one that keys and passwords have"
        } else if meta.is_symlink() {
            "it is a link"
        } else if meta.is_dir() {
            collect(root, &path, release)?;
            continue;
        } else if !meta.is_file() {
            "it is not a file"
        } else if meta.len() > MAX_PUBLISHED_ASSET_BYTES {
            "it is larger than 12 MB"
        } else {
            release.files.push(path);
            continue;
        };
        release.left_out.push((path, reason));
    }
    Ok(())
}

/// What `git add -A` and a push would send from the repository at `project`: every file that is not
/// committed as it is, and every file of a commit that no remote has.
#[derive(Debug, Default)]
pub(super) struct GitChanges {
    pub(super) uncommitted: Vec<PathBuf>,
    pub(super) unpushed: Vec<PathBuf>,
}

pub(super) async fn git_changes(project: &Path, has_remote: bool) -> Result<GitChanges, String> {
    let uncommitted = uncommitted_files(project, None).await?;
    let has_commit = git(project, None, &["rev-parse", "--verify", "-q", "HEAD"])
        .await
        .is_ok();
    let unpushed = if has_remote && has_commit {
        let args = [
            "log",
            "--cc",
            "--name-only",
            "--no-renames",
            "-z",
            "--format=",
            "HEAD",
            "--not",
            "--remotes",
        ];
        let names: BTreeSet<_> = paths(&git(project, None, &args).await?).collect();
        names.into_iter().collect()
    } else {
        Vec::new()
    };
    Ok(GitChanges {
        uncommitted,
        unpushed,
    })
}

/// What the first commit of a folder that is no repository yet would have. The folder stays as it is. `work` is
/// [`crate::Shared::work_dir`]: Git runs what the settings of a repository name, also of the empty one here.
pub(super) async fn first_commit_files(
    project: &Path,
    work: &Path,
) -> Result<Vec<PathBuf>, String> {
    let scratch = recode_gate::work_folder(work, "recode-look-");
    let scratch = scratch.map_err(|error| error.to_string())?;
    git(scratch.path(), None, &["init", "-q"]).await?;
    uncommitted_files(project, Some(&scratch.path().join(".git"))).await
}

async fn uncommitted_files(
    project: &Path,
    repository: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
    ];
    let listed = git(project, repository, &args).await?;
    // Two letters and a space come before each name.
    let names = listed
        .split(|byte| *byte == 0)
        .filter_map(|line| line.get(3..));
    let files = names.map(path);
    Ok(files.filter(|file| !file.starts_with(WORKTREES)).collect())
}

fn paths(listed: &[u8]) -> impl Iterator<Item = PathBuf> {
    let names = listed.split(|byte| *byte == 0);
    names.filter(|name| !name.is_empty()).map(path)
}

fn path(name: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(name))
}

async fn git(folder: &Path, repository: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = match repository {
        // The page asks for this as soon as a project is open, so nothing that the project names may run.
        None => project_git::look(folder, args).await,
        Some(repository) => {
            let mut command = Command::from(git_command());
            command.arg("--git-dir").arg(repository);
            command.arg("--work-tree").arg(folder).args(args);
            command
        }
    };
    let output = command
        .current_dir(folder)
        .stdin(Stdio::null())
        .output()
        .await;
    let output = output.map_err(|error| format!("git could not be started: {error}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!("git {}: {}", args[0], error.trim()))
}

/// Every file under `project`, for when there is no list from Git.
pub(super) fn all_files(project: &Path) -> io::Result<Vec<PathBuf>> {
    let release = web_release(project)?;
    // A file that is left out of a web app for its name or its size can still be in a commit.
    let left_out = release.left_out.into_iter().map(|(path, _)| path);
    Ok(release.files.into_iter().chain(left_out).collect())
}

/// One line for each of `files` (relative to `root`) that has a credential, or that could not be
/// checked. A line never has the credential. What `remote` has in the same file already does not count.
pub(super) async fn scan(
    root: &Path,
    files: BTreeSet<PathBuf>,
    remote: Option<&'static str>,
) -> Vec<String> {
    look_at(root, files, remote, false).await.0
}

/// [`scan`], for files that are published. The keys in them that say themselves that they are public are
/// no findings, and are given with the files that have them.
pub(super) async fn scan_to_publish(
    root: &Path,
    files: BTreeSet<PathBuf>,
    remote: Option<&'static str>,
) -> (Vec<String>, KeysInFiles) {
    look_at(root, files, remote, true).await
}

async fn look_at(
    root: &Path,
    files: BTreeSet<PathBuf>,
    remote: Option<&'static str>,
    is_published: bool,
) -> (Vec<String>, KeysInFiles) {
    let root = root.to_path_buf();
    let looked = tokio::task::spawn_blocking(move || {
        let (mut found, mut lines) = (Found::default(), Vec::new());
        let mut public = KeysInFiles::new();
        for file in &files {
            let name = file.to_string_lossy();
            match text_of(&root.join(file)) {
                Ok(text) if is_published => {
                    let (rest, keys) = without_public_keys(&text);
                    found.look_at(&name, &rest);
                    for key in keys {
                        public.entry(key).or_default().insert(file.clone());
                    }
                }
                Ok(text) => found.look_at(&name, &text),
                Err(problem) => {
                    lines.push(format!("{}: not checked, {problem}", shown_path(&name)));
                }
            }
        }
        if let Some(remote) = remote
            && let Err(error) = found.leave_out_sent(&root, remote)
        {
            let reason = error.reason();
            lines.push(format!("What {remote} has: not checked ({reason})"));
        }
        lines.extend(found.lines());
        lines.sort_unstable();
        (shortened(lines), public)
    });
    let unfinished = || vec!["The secret scan: it did not finish".into()];
    looked
        .await
        .unwrap_or_else(|_| (unfinished(), KeysInFiles::new()))
}

/// What would be sent of a file. An error says why that is not known.
fn text_of(path: &Path) -> Result<String, String> {
    let unread = |error: io::Error| format!("it could not be read ({error})");
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        // A deleted file is in the list of changes and has nothing to send.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(unread(error)),
    };
    // Git sends where a link points, and of a repository inside this one only the commit's name.
    if !meta.is_file() {
        return Ok(String::new());
    }
    if meta.len() > MAX_SCANNED_BYTES {
        return Err("it is larger than 100 MB".into());
    }
    let bytes = fs::read(path).map_err(unread)?;
    Ok(outgoing::text_of(&bytes).into_owned())
}
