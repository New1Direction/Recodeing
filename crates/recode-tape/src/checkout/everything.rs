//! A commit of everything in the person's own project: by Ship, the Commit button and `recode ci fix --push`.
//!
//! `git add -A` takes everything, also what makes no sense in a commit: the marks of a conflict that nobody has
//! solved, and a link in place of a folder that is a repository itself. So [`Found`] is asked first.
//!
//! An agent's worktree is another matter. It is removed after its commit, so nothing may be left out of that one:
//! see [`refuse_inner_work`](super::refuse_inner_work).
//!
//! # Limits
//!
//! - Whether the commit that a submodule is at was pushed from its own folder is not asked here. Git can be told to
//!   (`push.recurseSubmodules`), and then a push of Recodeing keeps to it.
//! - A merge or a repository that another program starts after the look is not seen.

use super::git;
use crate::outgoing::shown_path;
use recode_core::Coded;
use std::collections::BTreeSet;
use std::path::Path;

/// Where the worktrees of threads and Walk Away runs are. Their work is on branches of its own.
pub const WORKTREES: &str = ".recode/worktrees";

/// The arguments of Git that stage everything, one command after the other.
///
/// The second takes the worktrees of Recodeing out again, because Git refuses to be told to leave out what
/// `.gitignore` names. It takes out what earlier commits have of them as well. The folders stay as they are.
pub const STAGE_EVERYTHING: [&[&str]; 2] = [
    &["add", "-A"],
    &[
        "rm",
        "-r",
        "-q",
        "-f",
        "--cached",
        "--ignore-unmatch",
        "--",
        ":(top,glob)**/.recode/worktrees/**",
    ],
];

/// The arguments of Git that name what is staged. Not `git status`: it lists the changes inside a submodule too, and
/// there is nothing to commit of them here.
pub const LIST_STAGED: &[&str] = &[
    "diff",
    "--cached",
    "--name-only",
    "--ignore-submodules=none",
];

/// What Git calls a link to a commit of another repository.
const LINK: &str = "160000";
/// Names in one message.
const MAX_NAMES: usize = 8;

/// What can be done about a folder that is a repository of its own.
const MAKE_IT_PART: &str = "To commit its files, move its `.git` folder away, which takes its own history with it. To leave it out, name it in `.gitignore`. To keep it a repository, add it with `git submodule add`.";

/// Something that Git waits for the person to finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unfinished {
    /// Where Git keeps it, in the folder of the repository.
    marker: &'static str,
    /// What it is, at the start of a sentence.
    what: &'static str,
    /// Whether one commit is all that is missing, once every conflict is solved.
    ends_with_a_commit: bool,
}

const fn unfinished(
    marker: &'static str,
    what: &'static str,
    ends_with_a_commit: bool,
) -> Unfinished {
    Unfinished {
        marker,
        what,
        ends_with_a_commit,
    }
}

/// Those that take more than a commit come first: a rebase that stopped can have a `CHERRY_PICK_HEAD` too.
const UNFINISHED: [Unfinished; 6] = [
    unfinished("rebase-merge", "A rebase", false),
    unfinished("rebase-apply", "A rebase or `git am`", false),
    unfinished("sequencer", "A cherry-pick or a revert", false),
    unfinished("MERGE_HEAD", "A merge", true),
    unfinished("CHERRY_PICK_HEAD", "A cherry-pick", true),
    unfinished("REVERT_HEAD", "A revert", true),
];

/// Why a commit of everything would be wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{why}")]
pub struct Refused {
    code: &'static str,
    why: String,
}

impl Coded for Refused {
    fn code(&self) -> &'static str {
        self.code
    }
}

/// What is in a project that a commit of everything would take wrongly, or not at all.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// What waits to be finished.
    pub unfinished: Option<Unfinished>,
    /// Files with a conflict that nobody has solved.
    pub unmerged: Vec<String>,
    /// Folders with a repository of their own that no commit has yet. A commit would get a link to them, and none
    /// of their files.
    pub repositories: Vec<String>,
    /// The same, where a commit has the link already.
    pub links: Vec<String>,
    /// Submodules with changes that were not committed in their own folder.
    pub submodules: Vec<String>,
}

impl Found {
    /// Looks at `project`, which is asked about as if `repository` were its own when that is given.
    ///
    /// # Errors
    ///
    /// Git cannot tell.
    pub fn look(project: &Path, repository: Option<&Path>) -> Result<Self, String> {
        let repository = repository.map(|folder| folder.to_string_lossy().into_owned());
        let before = repository
            .as_deref()
            .map(|folder| ["--git-dir", folder, "--work-tree", "."]);
        let before = before.as_ref().map_or(&[][..], |options| &options[..]);
        let git = |arguments: &[&str]| git(project, &[before, arguments].concat());
        let status = git(&[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ])?;
        let index = git(&["ls-files", "-z", "--stage"])?;
        // Git ends with an error where there is no such file, or no path in it.
        let paths = git(&[
            "config",
            "-z",
            "--file",
            ".gitmodules",
            "--get-regexp",
            r"^submodule\..*\.path$",
        ]);
        let paths = paths.unwrap_or_default();
        // A name, a new line and the path.
        let paths = paths.split('\0').filter_map(|entry| entry.split_once('\n'));
        let found = Self::read(&status, &index, &paths.map(|(_, path)| path).collect());
        let mut unfinished = None;
        for waiting in UNFINISHED {
            let place = git(&["rev-parse", "--git-path", waiting.marker])?;
            let place = project.join(place.trim_end_matches(['\r', '\n']));
            let is_there = place.try_exists().map_err(|error| error.to_string())?;
            unfinished = unfinished.or(is_there.then_some(waiting));
        }
        Ok(Self {
            unfinished,
            ..found
        })
    }

    /// `status` is what `git status --porcelain=v2 -z --untracked-files=all --no-renames` printed, `index` what
    /// `git ls-files -z --stage` did, and `submodules` are the paths in `.gitmodules`.
    #[must_use]
    pub fn read(status: &str, index: &str, submodules: &BTreeSet<&str>) -> Self {
        let mut found = Self::default();
        // The project can be in a folder of the repository.
        let ours = format!("/{WORKTREES}/");
        let is_ours = |path: &str| format!("/{path}/").contains(&ours);
        let mut added = BTreeSet::new();
        for entry in status.split('\0') {
            let fields: Vec<&str> = entry.splitn(11, ' ').collect();
            match fields[..] {
                // Git lists every new file by its name. Only of a repository it says no more than the folder.
                ["?", ..] => {
                    let folder = entry.get(2..).and_then(|path| path.strip_suffix('/'));
                    let folder = folder.filter(|folder| !is_ours(folder));
                    found.repositories.extend(folder.map(str::to_owned));
                }
                ["u", .., path] if fields.len() == 11 => found.unmerged.push(path.to_owned()),
                ["1", change, state, ..] => {
                    let Some(path) = entry.splitn(9, ' ').nth(8) else {
                        continue;
                    };
                    if change.starts_with('A') {
                        added.insert(path);
                    }
                    // `S`, then whether it is at another commit, has changed files and has new ones.
                    if state.starts_with('S') && (state.contains('M') || state.contains('U')) {
                        found.submodules.push(path.to_owned());
                    }
                }
                _ => {}
            }
        }
        for entry in index.split('\0').filter(|entry| entry.starts_with(LINK)) {
            let Some((_, path)) = entry.split_once('\t') else {
                continue;
            };
            if submodules.contains(path) || is_ours(path) {
                continue;
            }
            match added.contains(path) {
                true => found.repositories.push(path.to_owned()),
                false => found.links.push(path.to_owned()),
            }
        }
        // It says of them that none of their files is in the commit, whatever was changed.
        found
            .submodules
            .retain(|path| submodules.contains(path.as_str()));
        found
    }

    /// Whether a commit would finish what waits. It is made then also when it changes no file.
    #[must_use]
    pub fn is_ready_to_finish(&self) -> bool {
        self.unmerged.is_empty() && self.unfinished.is_some_and(|it| it.ends_with_a_commit)
    }

    /// Whether the commit finishes a merge, which Git records also when it changes no file.
    #[must_use]
    pub fn is_a_merge(&self) -> bool {
        self.unfinished.is_some_and(|it| it.marker == "MERGE_HEAD")
    }

    /// Why a commit of everything would be wrong. `may_finish` when the person asked for a commit and nothing else,
    /// so that a merge with every conflict solved can end with it.
    ///
    /// # Errors
    ///
    /// It would be wrong.
    pub fn refuse(&self, may_finish: bool) -> Result<(), Refused> {
        let refused = |code, why: String| Err(Refused { code, why });
        let conflicts = match self.unmerged.is_empty() {
            true => String::new(),
            false => format!(
                " There are conflicts to solve in {}.",
                named(&self.unmerged)
            ),
        };
        if let Some(waiting) = self.unfinished
            && !(may_finish && self.is_ready_to_finish())
        {
            return refused(
                "git_operation_unfinished",
                format!(
                    "{} in this project waits to be finished.{conflicts} Finish it or stop it in a terminal, where `git status` says how, then try again.",
                    waiting.what
                ),
            );
        }
        if !conflicts.is_empty() {
            return refused(
                "unmerged_files",
                format!(
                    "Git could not put two versions together, and the marks of the conflict would be committed.{conflicts} Edit them and mark each with `git add`, then try again."
                ),
            );
        }
        if self.repositories.is_empty() {
            return Ok(());
        }
        refused(
            "repository_inside",
            format!(
                "{} has a Git repository of its own. A commit gets only a link to such a folder, so whoever gets the project would find it empty. {MAKE_IT_PART} Then try again.",
                named(&self.repositories)
            ),
        )
    }

    /// What is not in the commit although it is in the folder. Empty, or whole sentences with a space before each.
    #[must_use]
    pub fn left_out(&self) -> String {
        let mut said = String::new();
        if !self.submodules.is_empty() {
            said += &format!(
                " Not committed: what was changed in {}, because a submodule is committed and pushed from its own folder. Do that first, then commit again.",
                named(&self.submodules)
            );
        }
        if !self.links.is_empty() {
            said += &format!(
                " Not committed: the files in {}. An earlier commit has only a link to the Git repository there. {MAKE_IT_PART}",
                named(&self.links)
            );
        }
        said
    }
}

/// `names` for a message, with a count in place of those that are too many.
fn named(names: &[String]) -> String {
    let shown = names.iter().take(MAX_NAMES);
    let mut shown: Vec<_> = shown
        .map(|name| format!("`{}`", shown_path(name)))
        .collect();
    if let Some(more) = names.len().checked_sub(MAX_NAMES).filter(|more| *more > 0) {
        shown.push(format!("{more} more"));
    }
    shown.join(", ")
}
