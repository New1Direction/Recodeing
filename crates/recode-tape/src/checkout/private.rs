//! The repository that Recodeing keeps for a folder which has none, so that agents can work side by side, each in a copy
//! of it. It lies in Recodeing's data folder. The person's folder gets no file of it.
//!
//! [`save`] makes its newest commit out of the folder's files as they are. From then on everything in [`super`] takes it
//! for the repository of that folder: worktrees, commits and merges are the same as in any project. A repository that the
//! folder gets for itself always comes first. So does one further up, but for a folder that was saved as one which that
//! repository does not have ([`Above`]).
//!
//! # Limits
//!
//! - A file that [`save`] is not told of is in no copy. Files are kept byte for byte, with nothing but the right to run
//!   beside their content.
//! - The commit is of the moment of [`save`]. A merge needs a new one first, or Git refuses to write over what is newer.
//! - One [`save`], worktree or merge at a time in this process. Another Recodeing can still come in between.
//! - It needs the program Git ([`super::is_git_there`]).
//! - It grows with every version of a file that is saved, and nothing in it is thrown away. The repository of a folder that
//!   is moved or gone stays in the data folder until somebody deletes it.

use super::resolved::{CheckoutError, is_in_repository};
use super::start::git_command;
use super::{printed_by, worktrees};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

/// Written last when a repository is made, so one without it is not finished.
const MADE: &str = "made-by-recodeing";
/// There when a repository further up does not have the folder.
const NOT_ABOVE: &str = "not-in-the-one-above";
const BRANCH: &str = "refs/heads/main";
/// Content stays as it is, whatever the person has set for line endings and filters.
const AS_IT_IS: &str = "* -text -filter -ident !eol !working-tree-encoding\n";
const SETTINGS: [(&str, &str); 8] = [
    ("core.bare", "false"),
    ("core.autocrlf", "false"),
    ("core.safecrlf", "false"),
    ("core.hooksPath", "/dev/null"),
    ("core.fsmonitor", "false"),
    ("commit.gpgSign", "false"),
    ("user.name", "Recodeing"),
    ("user.email", "copies@recodeing.local"),
];
/// Where copies are made in the folder itself. None of them is in another one.
const COPIES: [&str; 2] = ["/.recode/worktrees/", "/.recode/bakeoff/"];

/// The folders that private repositories are in. One, but for tests.
static KEPT_IN: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// What a repository in a folder further up has of the one that is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Above {
    /// There is none, and one that comes later is the repository of this folder too.
    Nothing,
    /// There is one, without the folder: a worktree of it would lack all of the files.
    WithoutIt,
}

/// From now on a folder without a repository has the one that is kept for it in `folder`, once [`save`] made it.
pub fn keep_in(folder: &Path) {
    let mut kept_in = KEPT_IN.lock().unwrap_or_else(PoisonError::into_inner);
    kept_in.insert(folder.to_path_buf());
}

/// The private repository of `folder`, when there is one and `folder` is in no other.
pub(super) fn of(folder: &Path) -> Option<PathBuf> {
    let kept_in = KEPT_IN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if kept_in.is_empty() {
        return None;
    }
    let folder = real(folder)?;
    let mut dirs = kept_in.iter().map(|kept_in| dir_of(&folder, kept_in));
    let found = dirs.find(|dir| dir.join(MADE).exists())?;
    let has_another = match found.join(NOT_ABOVE).exists() {
        true => folder.join(".git").symlink_metadata().is_ok(),
        false => is_in_repository(&folder),
    };
    (!has_another).then_some(found)
}

/// Where the private repository of `folder` keeps what its commits are made of.
pub fn objects(folder: &Path) -> Option<PathBuf> {
    of(folder).map(|dir| dir.join("objects"))
}

/// From now on a repository further up is the one of `folder`: it has the folder by now.
pub fn give_way(folder: &Path) {
    if let Some(dir) = of(folder) {
        let _ = fs::remove_file(dir.join(NOT_ABOVE));
    }
}

/// Whether Git works in `folder` with the repository that Recodeing keeps for it.
pub fn is_kept(folder: &Path) -> bool {
    of(folder).is_some()
}

/// Makes a commit of the files `files` of `project`, by their paths in it, as they are now, and gives its id. The
/// repository in `kept_in` is made when it is not there yet. `passed_over` are names of folders that no copy adds.
///
/// # Errors
///
/// Why Git could not, as [`super::git`] says it. The folder is as it was.
pub fn save(
    project: &Path,
    kept_in: &Path,
    files: &[PathBuf],
    passed_over: &[&str],
    above: Above,
) -> Result<String, CheckoutError> {
    let project = real(project).ok_or_else(|| CheckoutError::Io {
        path: project.to_path_buf(),
        why: "the folder cannot be opened".to_owned(),
    })?;
    let dir = dir_of(&project, kept_in);
    let _alone = worktrees::alone();
    let made = make(&dir, passed_over, above).map_err(|error| CheckoutError::Io {
        path: dir.clone(),
        why: error.to_string(),
    })?;
    made.map_err(CheckoutError::Git)?;
    keep_in(kept_in);

    let git =
        |args: &[&str], input: &[u8]| run(&dir, &project, args, input).map_err(CheckoutError::Git);
    let known = git(&["ls-files", "-z"], b"")?;
    let now: BTreeSet<&Path> = files.iter().map(PathBuf::as_path).collect();
    let known = known.split('\0').filter(|name| !name.is_empty());
    let gone: BTreeSet<&Path> = known
        .map(Path::new)
        .filter(|name| !now.contains(name))
        .collect();
    let remove = ["update-index", "--force-remove", "-z", "--stdin"];
    git(&remove, &joined(gone.into_iter()))?;
    // `--remove`: a file that went away since it was listed is no error.
    let add = ["update-index", "--add", "--remove", "-z", "--stdin"];
    git(&add, &joined(now.into_iter()))?;

    let id = |args: &[&str]| git(args, b"").map(|id| id.trim().to_owned());
    let tree = id(&["write-tree"])?;
    let last = id(&["rev-parse", "--verify", "--quiet", BRANCH]).ok();
    if let Some(last) = &last
        && id(&["rev-parse", "--verify", &format!("{last}^{{tree}}")])? == tree
    {
        return Ok(last.clone());
    }
    let mut commit = vec!["commit-tree", &tree, "-m", "The folder as it was"];
    commit.extend(last.iter().flat_map(|last| ["-p", last]));
    let commit = id(&commit)?;
    id(&["update-ref", BRANCH, &commit])?;
    Ok(commit)
}

/// The path without links, also of a folder that is only known by a name for something open.
fn real(folder: &Path) -> Option<PathBuf> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::unix::ffi::OsStringExt as _;
        let open = fs::File::open(folder).ok()?;
        let path = rustix::fs::getpath(&open).ok()?;
        Some(PathBuf::from(OsString::from_vec(path.into_bytes())))
    }
    #[cfg(not(target_vendor = "apple"))]
    fs::canonicalize(folder).ok()
}

fn dir_of(project: &Path, kept_in: &Path) -> PathBuf {
    let hash = hex::encode(Sha256::digest(project.as_os_str().as_encoded_bytes()));
    kept_in.join(format!("{}.git", &hash[..16]))
}

fn make(dir: &Path, passed_over: &[&str], above: Above) -> std::io::Result<Result<(), String>> {
    let is_new = !dir.join(MADE).exists();
    if is_new {
        only_mine(dir)?;
        let mut init = own_git();
        init.args(["init", "--quiet", "--bare", "--template="])
            .arg(dir);
        let made = finish(init, b"").and_then(|_| {
            let git = |args: &[&str]| finish_in(dir, args);
            git(&["symbolic-ref", "HEAD", BRANCH])?;
            SETTINGS
                .iter()
                .try_for_each(|(name, value)| git(&["config", name, value]).map(drop))
        });
        if let Err(why) = made {
            return Ok(Err(why));
        }
    }
    let folders: String = passed_over
        .iter()
        .map(|name| format!("{name}/\n"))
        .collect();
    let own: String = COPIES.iter().map(|name| format!("{name}\n")).collect();
    fs::create_dir_all(dir.join("info"))?;
    fs::write(dir.join("info/exclude"), folders + &own)?;
    fs::write(dir.join("info/attributes"), AS_IT_IS)?;
    // What a merge left that was killed in the middle. The files are taken as they are now.
    for left in ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "AUTO_MERGE"] {
        let _ = fs::remove_file(dir.join(left));
    }
    let not_above = dir.join(NOT_ABOVE);
    match above {
        Above::WithoutIt => fs::write(not_above, "")?,
        Above::Nothing if not_above.exists() => fs::remove_file(not_above)?,
        Above::Nothing => {}
    }
    if is_new {
        fs::write(dir.join(MADE), "")?;
    }
    Ok(Ok(()))
}

/// Makes the folder `dir` for the person alone.
fn only_mine(dir: &Path) -> std::io::Result<()> {
    let mut folder = fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(dir)
}

/// Git without what this process was told about another repository.
fn own_git() -> Command {
    let mut command = git_command();
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
    ] {
        command.env_remove(name);
    }
    command
}

fn finish_in(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = own_git();
    command.arg("--git-dir").arg(dir).args(args);
    finish(command, b"")
}

fn run(dir: &Path, project: &Path, args: &[&str], input: &[u8]) -> Result<String, String> {
    let mut command = own_git();
    command.args(arguments(dir)).args(args).current_dir(project);
    finish(command, input)
}

/// What goes before a Git command that runs in the folder whose private repository is `dir`.
pub(super) fn arguments(dir: &Path) -> [OsString; 4] {
    let words = [
        OsStr::new("--git-dir"),
        dir.as_os_str(),
        OsStr::new("--work-tree"),
        OsStr::new("."),
    ];
    words.map(OsStr::to_owned)
}

fn finish(mut command: Command, input: &[u8]) -> Result<String, String> {
    let failed = |error: std::io::Error| format!("git could not be started: {error}");
    let command = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        // Whoever reads a list prints nothing before its end. When it stops early, it says why.
        let _ = stdin.write_all(input);
    }
    printed_by(&child.wait_with_output().map_err(failed)?)
}

/// Names as Git reads them with `-z`.
fn joined<'a>(names: impl Iterator<Item = &'a Path>) -> Vec<u8> {
    names
        .flat_map(|name| [name.as_os_str().as_encoded_bytes(), b"\0"].concat())
        .collect()
}
