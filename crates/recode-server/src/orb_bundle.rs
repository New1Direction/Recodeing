//! Zero-mutation Git-Bundle State Teleportation for remote agents.
//!
//! Packs the project, uncommitted edits included, into one file for the machine an agent runs on, and
//! puts what the agent made on a branch. Packing uses an index of its own (`GIT_INDEX_FILE`), so the
//! person's `HEAD`, staging area and files stay as they are.
//!
//! # Limits
//!
//! - A repository inside the project, a submodule too, arrives as an empty folder. The agent's log names
//!   each one.
//! - A shallow clone cannot be sent: a new repository cannot take its history.
//! - Files kept by Git LFS arrive as their pointers.
//! - A branch is only moved forward, and never one that is checked out. Work that does not follow from
//!   what is on the branch gets a branch with a number.

use crate::project_fs::create_project_dir;
use recode_tape::checkout::{Checkout, git_command};
use recode_tools::HeldFolder;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(20);
const BUNDLES: &str = "recode-orb-bundles";
/// How many names for a branch are tried, `orb/1`, `orb/1-2` and so on.
const MOST_NAMES: u32 = 50;
/// The mode git gives a repository inside another one.
const REPOSITORY_MODE: &str = "160000";

#[derive(Clone, Debug)]
pub(super) struct WorkspaceBundle {
    pub bundle_path: PathBuf,
    pub snapshot_sha: String,
    pub bundle_bytes: u64,
    pub included_dirty: bool,
    pub is_shallow: bool,
    /// What is in the project and not in the bundle, each in words.
    pub left_out: Vec<String>,
}

/// Where an agent's work is now.
#[derive(Debug)]
pub(super) struct Landed {
    pub branch: String,
    pub commit: String,
    /// The branches of what it had committed apart from that.
    pub others: Vec<String>,
}

impl Landed {
    pub(super) fn said(&self) -> String {
        let mut said = format!(
            "Its commits are on the local branch `{}` ({}).",
            self.branch, self.commit
        );
        if !self.others.is_empty() {
            let others = self.others.join("`, `");
            said.push_str(&format!(" It had other branches, now `{others}`."));
        }
        said
    }
}

/// Not `worktree_commit::git`: it has a time limit, a name of its own for commits and maybe an index of its own, and
/// what Git says is read here, so it has to be in English.
async fn git_output(folder: &Path, args: &[&str], index: Option<&Path>) -> Result<Output, String> {
    let held = HeldFolder::open(folder)?;
    let mut command = Command::from(git_command());
    command.args(args).current_dir(&held);
    run_git_command(command, args, index).await
}

async fn git_output_checkout(
    wt: &Checkout,
    args: &[&str],
    index: Option<&Path>,
) -> Result<Output, String> {
    let mut command = Command::from(wt.git_command());
    command.args(args);
    run_git_command(command, args, index).await
}

async fn run_git_command(
    mut command: Command,
    args: &[&str],
    index: Option<&Path>,
) -> Result<Output, String> {
    command
        // What it says is read below.
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Recodeing remote agent")
        .env("GIT_AUTHOR_EMAIL", "orb@recodeing.local")
        .env("GIT_COMMITTER_NAME", "Recodeing remote agent")
        .env("GIT_COMMITTER_EMAIL", "orb@recodeing.local")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    tokio::time::timeout(GIT_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("git {:?} timed out", args.first()))?
        .map_err(|error| format!("`git` could not be started ({error})"))
}

fn last_words(output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    let last = said.lines().rfind(|line| !line.trim().is_empty());
    last.unwrap_or("git command failed").trim().to_owned()
}

/// What git prints for `args`. The error is the last thing it said.
async fn git(folder: &Path, args: &[&str], index: Option<&Path>) -> Result<String, String> {
    let done = git_output(folder, args, index).await?;
    if !done.status.success() {
        return Err(last_words(&done));
    }
    Ok(String::from_utf8_lossy(&done.stdout).trim().to_owned())
}

async fn git_checkout(
    wt: &Checkout,
    args: &[&str],
    index: Option<&Path>,
) -> Result<String, String> {
    let done = git_output_checkout(wt, args, index).await?;
    if !done.status.success() {
        return Err(last_words(&done));
    }
    Ok(String::from_utf8_lossy(&done.stdout).trim().to_owned())
}

/// Stages all there is. One file that git cannot take does not keep the others out, and is named in the
/// answer.
async fn stage_all(folder: &Path, index: Option<&Path>) -> Result<Vec<String>, String> {
    let add = [
        "-c",
        "advice.addEmbeddedRepo=false",
        "add",
        "-A",
        "--ignore-errors",
    ];
    let done = git_output(folder, &add, index).await?;
    parse_stage_all(&done)
}

async fn stage_all_checkout(wt: &Checkout, index: Option<&Path>) -> Result<Vec<String>, String> {
    let add = [
        "-c",
        "advice.addEmbeddedRepo=false",
        "add",
        "-A",
        "--ignore-errors",
    ];
    let done = git_output_checkout(wt, &add, index).await?;
    parse_stage_all(&done)
}

fn parse_stage_all(done: &Output) -> Result<Vec<String>, String> {
    let said = String::from_utf8_lossy(&done.stderr);
    let refused = staging_errors(&said);
    let is_over = said.lines().any(|line| line.starts_with("fatal: "));
    if !done.status.success() && (is_over || refused.is_empty()) {
        return Err(last_words(done));
    }
    Ok(refused)
}

/// Some Git versions follow the reason an empty repository was refused with a second,
/// generic error for the same path. Keep the reason and every unrelated failure.
fn staging_errors(said: &str) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    for error in said.lines().filter_map(|line| line.strip_prefix("error: ")) {
        if let Some(path) = error.strip_prefix("unable to index file ")
            && errors
                .last()
                .and_then(|why| why.strip_suffix(" does not have a commit checked out"))
                == Some(path)
        {
            continue;
        }
        errors.push(error.to_owned());
    }
    errors
}

/// The paths of `lines` that are repositories of their own, in words. A line of `git ls-files -s` starts
/// with the mode, one of `git diff --raw` has the new one second.
fn repositories_inside(lines: &str) -> impl Iterator<Item = String> + '_ {
    lines.lines().filter_map(|line| {
        let (about, path) = line.split_once('\t')?;
        let mut words = about.split(' ');
        let is_one = match words.next()? {
            old if old.starts_with(':') => words.next()? == REPOSITORY_MODE,
            mode => mode == REPOSITORY_MODE,
        };
        is_one.then(|| format!("`{path}` is a repository of its own, so its files are not in it"))
    })
}

/// The project as the person sees it, as one tree, and what could not be put into it.
async fn tree_of_all(project: &Path, index: &Path) -> Result<(String, Vec<String>), String> {
    let git_dir = git(project, &["rev-parse", "--absolute-git-dir"], None).await?;
    let its_index = Path::new(&git_dir).join("index");
    if its_index.is_file() {
        // Without it, files that are tracked and ignored would be missing.
        crate::project_git::copy_index(&its_index, index)
            .map_err(|error| format!("its index could not be read ({error})"))?;
    }
    let mut left_out = stage_all(project, Some(index)).await?;
    let tree = git(project, &["write-tree"], Some(index)).await?;
    let listed = git(project, &["ls-files", "-s"], Some(index)).await?;
    left_out.extend(repositories_inside(&listed));
    Ok((tree, left_out))
}

/// The folder of the bundles, among the temporary files. A command can have put a link there, which is refused.
pub(super) fn bundles() -> std::io::Result<PathBuf> {
    let made = create_project_dir(&recode_tools::temporary_folder(), Path::new(BUNDLES));
    made.map_err(std::io::Error::other)
}

/// Packs `HEAD` and what is uncommitted into `<temp>/recode-orb-bundles/<orb_id>-in.bundle`.
pub(super) async fn pack_workspace_bundle(
    project: &Path,
    orb_id: &str,
) -> Result<WorkspaceBundle, String> {
    let head_sha = git(project, &["rev-parse", "HEAD"], None).await?;
    let head_tree = git(project, &["rev-parse", "HEAD^{tree}"], None).await?;
    let is_shallow = git(project, &["rev-parse", "--is-shallow-repository"], None).await? == "true";

    let dir = bundles().map_err(|error| error.to_string())?;
    let index = dir.join(format!("{orb_id}.index"));
    let _ = fs::remove_file(&index);
    let staged = tree_of_all(project, &index).await;
    let _ = fs::remove_file(&index);
    let (tree, left_out) = staged?;

    let included_dirty = tree != head_tree;
    let snapshot_sha = if included_dirty {
        let what = "Recodeing remote agent dirty workspace snapshot";
        let commit = ["commit-tree", &tree, "-p", &head_sha, "-m", what];
        git(project, &commit, None).await?
    } else {
        head_sha
    };

    let temp_ref = format!("refs/recode-orb-snap/{orb_id}");
    git(project, &["update-ref", &temp_ref, &snapshot_sha], None).await?;
    let bundle_path = dir.join(format!("{orb_id}-in.bundle"));
    let _ = fs::remove_file(&bundle_path);
    let bundle = bundle_path.to_string_lossy().into_owned();
    let created = git(
        project,
        &["bundle", "create", &bundle, "HEAD", &temp_ref],
        None,
    )
    .await;
    let _ = git(project, &["update-ref", "-d", &temp_ref], None).await;
    created?;

    let bundle_bytes = fs::metadata(&bundle_path)
        .map_err(|error| format!("the bundle could not be read ({error})"))?
        .len();
    Ok(WorkspaceBundle {
        bundle_path,
        snapshot_sha,
        bundle_bytes,
        included_dirty,
        is_shallow,
        left_out,
    })
}

async fn is_ancestor(project: &Path, older: &str, newer: &str) -> bool {
    git(
        project,
        &["merge-base", "--is-ancestor", older, newer],
        None,
    )
    .await
    .is_ok()
}

async fn is_checked_out(project: &Path, reference: &str) -> Result<bool, String> {
    let listed = git(project, &["worktree", "list", "--porcelain"], None).await?;
    let line = format!("branch {reference}");
    Ok(listed.lines().any(|one| one == line))
}

/// Puts `commit` on the branch `wanted`, or on one with a number when that would take commits off it or
/// change files that are checked out. Says which.
async fn land(project: &Path, commit: &str, wanted: &str) -> Result<String, String> {
    for number in 1..=MOST_NAMES {
        let name = match number {
            1 => wanted.to_owned(),
            _ => format!("{wanted}-{number}"),
        };
        let reference = format!("refs/heads/{name}");
        let there = git(
            project,
            &["rev-parse", "--verify", "--quiet", &reference],
            None,
        )
        .await;
        // The old value goes along, so that a commit made in this moment is not taken off either.
        let old = match there {
            Err(_) => "0".repeat(commit.len()),
            // It is on it already, with what the person added since.
            Ok(there) if is_ancestor(project, commit, &there).await => return Ok(name),
            Ok(there)
                if is_ancestor(project, &there, commit).await
                    && !is_checked_out(project, &reference).await? =>
            {
                there
            }
            Ok(_) => continue,
        };
        git(project, &["update-ref", &reference, commit, &old], None).await?;
        return Ok(name);
    }
    Err(format!(
        "`{wanted}` and {MOST_NAMES} branches like it have other commits"
    ))
}

/// Takes the commits of `source`, a returned `.bundle` file or an agent's worktree, into `project` and
/// puts them on `branch`.
pub(super) async fn import_source_into_branch(
    project: &Path,
    source: &Path,
    branch: &str,
) -> Result<Landed, String> {
    if !source.exists() {
        return Err("The remote agent's bundle or worktree does not exist on disk.".into());
    }
    if source.is_dir() {
        // It is a worktree of this repository, resolved strictly from `project` without reading `<worktree>/.git`.
        let wt = Checkout::open_in_project(project, source).map_err(String::from)?;
        let head = git_checkout(&wt, &["rev-parse", "HEAD"], None).await?;
        return Ok(Landed {
            branch: land(project, &head, branch).await?,
            commit: git(project, &["rev-parse", "--short", &head], None).await?,
            others: Vec::new(),
        });
    }
    // Saving the agent's last commit and a dashboard pull can overlap, even across worktrees.
    // Each fetch needs its own refs so that one pull cannot delete what the other just fetched.
    let pull = super::mint_token("pull", 12);
    let kept = format!("refs/recode-orb-back/{branch}/{pull}");
    let (its_head, its_branches) = (format!("{kept}/head"), format!("{kept}/branches/"));
    let from = source.to_string_lossy().into_owned();
    let (head, branches) = (
        format!("+HEAD:{its_head}"),
        format!("+refs/heads/*:{its_branches}*"),
    );
    let fetch = ["fetch", "-q", "--no-write-fetch-head"];
    let fetch = [&fetch[..], &[&from, &head, &branches]].concat();
    git(project, &fetch, None).await?;

    let head = git(project, &["rev-parse", &its_head], None).await?;
    let landed = land(project, &head, branch).await?;
    let format = "--format=%(objectname) %(refname)";
    let listed = git(project, &["for-each-ref", format, &its_branches], None).await?;
    let mut others = Vec::new();
    for (commit, reference) in listed.lines().filter_map(|line| line.split_once(' ')) {
        if is_ancestor(project, commit, &head).await {
            continue;
        }
        let name = reference.strip_prefix(&its_branches).unwrap_or(reference);
        let wanted = match name == branch {
            true => branch.to_owned(),
            false => format!("{branch}-{name}"),
        };
        others.push(land(project, commit, &wanted).await?);
    }
    // All of it is on branches now.
    for reference in listed
        .lines()
        .filter_map(|line| Some(line.split_once(' ')?.1))
    {
        let _ = git(project, &["update-ref", "-d", reference], None).await;
    }
    let _ = git(project, &["update-ref", "-d", &its_head], None).await;
    Ok(Landed {
        branch: landed,
        commit: git(project, &["rev-parse", "--short", &head], None).await?,
        others,
    })
}

/// Where the work of the agent `id` is kept once it came back from another machine.
pub(super) fn returned_bundle(id: &str) -> PathBuf {
    let bundles = recode_tools::temporary_folder().join(BUNDLES);
    bundles.join(format!("{id}-out.bundle"))
}

/// The bundle's bytes for a service that takes at most `most`. The error says why nothing is started:
/// an agent without the project would work in an empty folder, at the person's expense.
pub(super) fn sendable(bundle: &WorkspaceBundle, most: Option<u64>) -> Result<Vec<u8>, String> {
    if bundle.is_shallow {
        return Err(
            "Nothing was started: this project is a shallow clone, which another machine cannot open. Run `git fetch --unshallow` in it first."
                .into(),
        );
    }
    if let Some(most) = most.filter(|most| bundle.bundle_bytes > *most) {
        return Err(format!(
            "Nothing was started: the packed project has {} KB, and this way takes {} KB at most. An SSH Docker host takes any size.",
            bundle.bundle_bytes.div_ceil(1024),
            most / 1024
        ));
    }
    let path = &bundle.bundle_path;
    let read = recode_tools::read_bytes(path.parent().unwrap_or(path), path, usize::MAX);
    read.map_err(|error| {
        format!("Nothing was started: the packed project could not be read ({error}).")
    })
}

/// Commits what the agent left uncommitted in its worktree, so that its branch has all of its work.
/// Says what is not in the commit.
pub(super) async fn commit_what_is_left(
    project: &Path,
    worktree: &Path,
) -> Result<Vec<String>, String> {
    let wt = Checkout::open_in_project(project, worktree).map_err(String::from)?;
    let mut left_out = stage_all_checkout(&wt, None).await?;
    let changed = git_checkout(&wt, &["diff", "--cached", "--raw", "HEAD"], None).await?;
    left_out.extend(repositories_inside(&changed));
    if changed.is_empty() {
        return Ok(left_out);
    }
    let commit = [
        "-c",
        "user.name=Recodeing",
        "-c",
        "user.email=agent@recodeing.invalid",
        "commit",
        "-q",
        "--no-verify",
        "-m",
        "What the remote agent changed",
    ];
    git_checkout(&wt, &commit, None).await.map(|_| left_out)
}

#[cfg(test)]
#[path = "orb_bundle_tests.rs"]
mod tests;
