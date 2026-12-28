//! Git commands that look at a project without running what the project names.
//!
//! A project's `.git/config` can name programs: filters, hooks, ways to show or fetch a file. A folder
//! that was downloaded with its `.git` brings such a file along, and the dashboard looks at a project as
//! soon as it is open. [`look`] switches them off. What the person's own settings name still runs, such
//! as Git LFS set up for all their projects.
//!
//! # Limits
//!
//! - Only looking is covered: the changes, the tour, the check before shipping, the librarian, the diffs
//!   of worktrees, swarms and bake-offs, and reverting or staging a hunk. What a person starts and what
//!   changes files or commits (commit, push, revert a file, merge, a run in a worktree) runs the
//!   project's filters and hooks as Git does, and so does the look right before it. Without the filter it
//!   would store something else: with git-crypt, secrets as plain text.
//! - A file whose filter only the project names can show as changed when it is not, or with what the
//!   filter would take out.
//! - A submodule has settings of its own, so edits inside it are not shown. Another commit is.
//! - Every setting that `git help --config` lists was looked at, in Git 2.50 and 2.54. The others that
//!   name a program or an address belong to what no look does: fetch, push, commit, merge, sign, clean up,
//!   edit, or write to a terminal. A setting that names a file to read, such as `core.excludesFile`, is
//!   followed as Git does. A program that a later Git learns to run for a look is not known here.
//! - An object that is missing is not fetched. Git before 2.45 still unpacks a file that `fetch.bundleURI`
//!   names into the project's repository; it runs nothing and reaches nothing.
//! - The diff at the end of a Walk Away run, whose tests have run by then, is made with them too.
//! - Git before 2.31 does not know this way of setting something, and runs the filters. Before 2.26 it
//!   cannot say where a setting comes from, so nothing is shown.

use recode_tape::checkout::git_command;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const SETTINGS_TIMEOUT: Duration = Duration::from_secs(10);
/// Off for every look. Hooks run even for `git status`, and a log can ask for signatures to be checked.
const ALWAYS: [(&str, &str); 5] = [
    ("core.hooksPath", "/dev/null"),
    // For the edits in a submodule Git starts another Git, which gets none of these settings or flags and
    // runs what the submodule's own settings name.
    ("diff.submodule", "short"),
    // A merge can be shown against what Git would make of it now, with the project's merge programs.
    ("log.diffMerges", "separate"),
    ("log.showSignature", "false"),
    ("format.pretty", "medium"),
];

type Setting = (OsString, OsString);

/// Git in `project` with `args`, which must only look at it. The first of them can be `-c` and a setting.
pub(crate) async fn look(project: &Path, args: &[&str]) -> Command {
    looking(git_command, project, args).await
}

/// As [`look`], [at the top](recode_tape::checkout::AT_TOP) of a checkout. Not with that argument, which would win over the
/// repository that is not there.
pub(crate) async fn look_at_top(folder: &Path, args: &[&str]) -> Command {
    let git = || {
        let mut git = git_command();
        git.env("GIT_DIR", ".git");
        git
    };
    looking(git, folder, args).await
}

async fn looking(
    git: impl Fn() -> std::process::Command,
    project: &Path,
    args: &[&str],
) -> Command {
    let mut command = Command::from(git());
    let name = args
        .iter()
        .position(|arg| *arg != "-c" && !arg.contains('='));
    let (before, after) = args.split_at(name.map_or(args.len(), |at| at + 1));
    command
        .args(before)
        .args(flags(before.last().copied().unwrap_or_default()))
        .args(after)
        .current_dir(project)
        // Git fetches a file that is missing with a program the project can name. Older ones than 2.45 do
        // not know the first of these.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    let Some(named) = named_by_project(git(), project).await else {
        // What they are is not known, so nothing may run: this stands for a repository that is not there.
        command.env("GIT_DIR", "/dev/null");
        return command;
    };
    let always = ALWAYS.map(|(key, value)| (key.into(), value.into()));
    let own = std::env::var("GIT_CONFIG_COUNT").ok();
    let first = own.and_then(|count| count.parse().ok()).unwrap_or(0_usize);
    let mut count = first;
    for (key, value) in always.into_iter().chain(named) {
        command.env(format!("GIT_CONFIG_KEY_{count}"), key);
        command.env(format!("GIT_CONFIG_VALUE_{count}"), value);
        count += 1;
    }
    command.env("GIT_CONFIG_COUNT", count.to_string());
    command
}

/// Copy a Git index, to work on without the project's own. Git looks into a file that was changed when its
/// index was written, and later than that trusts the size and the time. A copy with a new time would hide
/// an edit of the same length from it.
///
/// Opens `from` through a held parent directory (`O_NOFOLLOW | O_NONBLOCK`) so a symlink or FIFO
/// placed at `.git/index` is refused instead of followed or waited on.
pub(crate) fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    let parent = from.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "index has no parent")
    })?;
    let name = from.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "index has no name")
    })?;
    let held = recode_tools::HeldFolder::open(parent).map_err(std::io::Error::other)?;
    copy_open_index(held.open_file(Path::new(name))?, to)
}

/// Copy an already-opened Git index file while preserving its mtime.
pub(crate) fn copy_open_index(mut source: std::fs::File, to: &Path) -> std::io::Result<()> {
    let written = source.metadata()?.modified()?;
    let mut copy = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    std::io::copy(&mut source, &mut copy)?;
    copy.set_modified(written)
}

/// Whether a filter that only the project names stands between the file `path` and what Git stores.
pub(crate) async fn is_filtered(project: &Path, path: &str) -> bool {
    let attribute = ["check-attr", "-z", "filter", "--", path];
    let filter = output(look(project, &attribute).await).await;
    let named = named_by_project(git_command(), project).await;
    let (Some(filter), Some(named)) = (filter, named) else {
        // Unknown is not "no".
        return true;
    };
    // The path, the attribute's name and its value.
    let Some(filter) = filter.split(|byte| *byte == 0).nth(2) else {
        return true;
    };
    let prefix = [b"filter.", filter, b"."].concat();
    named
        .iter()
        .any(|(key, _)| key.as_encoded_bytes().starts_with(&prefix))
}

/// Flags for what no setting switches off.
fn flags(name: &str) -> &'static [&'static str] {
    match name {
        "status" => &["--ignore-submodules=dirty"],
        "diff" => &[
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
        ],
        "log" | "show" => &["--no-ext-diff", "--no-textconv"],
        _ => &[],
    }
}

/// What to set so that the programs the project names do not run, or `None` when it cannot be read.
async fn named_by_project(git: std::process::Command, project: &Path) -> Option<Vec<Setting>> {
    let mut list = Command::from(git);
    list.args(["config", "--list", "--show-scope", "-z"])
        .current_dir(project);
    output(list).await.map(|listed| switched_off(&listed))
}

async fn output(mut command: Command) -> Option<Vec<u8>> {
    command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(SETTINGS_TIMEOUT, command.output()).await;
    let out = out.ok()?.ok()?;
    out.status.success().then_some(out.stdout)
}

/// From every setting with where it comes from: the project's own that name a program Git runs to look
/// at files, each with what the person's settings say instead, or nothing. Hooks are off for every look,
/// so those that settings name are too, whoever named them. Git has had them since 2.54.
fn switched_off(listed: &[u8]) -> Vec<Setting> {
    let parts: Vec<&[u8]> = listed.split(|byte| *byte == 0).collect();
    let settings = parts.as_chunks().0.iter().map(|[scope, setting]| {
        let mut setting = setting.splitn(2, |byte| *byte == b'\n');
        let key = setting.next().unwrap_or_default();
        (*scope, key, setting.next().unwrap_or_default())
    });
    let settings: Vec<(&[u8], &[u8], &[u8])> = settings.collect();
    let is_projects = |scope: &[u8]| scope == b"local" || scope == b"worktree";
    let persons = |name: &[u8]| {
        let mut own = settings.iter().rev();
        own.find(|(scope, key, _)| !is_projects(scope) && *key == name)
            .map_or(&b""[..], |(_, _, value)| *value)
    };
    let mut off: Vec<Setting> = settings
        .iter()
        .filter_map(|(_, key, _)| hook_of(key))
        .map(|hook| [hook, b".enabled"].concat())
        .map(|key| (os_str(&key).to_owned(), "false".into()))
        .collect();
    for (_, key, _) in settings.iter().filter(|(scope, ..)| is_projects(scope)) {
        if *key == b"core.fsmonitor" {
            off.push((os_str(key).to_owned(), os_str(persons(key)).to_owned()));
        }
        let Some(filter) = filter_of(key) else {
            continue;
        };
        off.push((os_str(key).to_owned(), os_str(persons(key)).to_owned()));
        // Git would refuse a file whose filter is switched off.
        let required = [filter, b".required"].concat();
        off.push((os_str(&required).to_owned(), "false".into()));
    }
    off
}

/// The part before the last dot of a setting that names a filter's program.
fn filter_of(key: &[u8]) -> Option<&[u8]> {
    let ends = [&b".clean"[..], b".smudge", b".process"];
    key.strip_prefix(b"filter.")?;
    ends.iter().find_map(|end| key.strip_suffix(*end))
}

/// The part before the last dot of a setting that makes a hook: its program, or when it runs.
fn hook_of(key: &[u8]) -> Option<&[u8]> {
    let ends = [&b".command"[..], b".event"];
    key.strip_prefix(b"hook.")?;
    ends.iter().find_map(|end| key.strip_suffix(*end))
}

#[cfg(unix)]
pub(crate) fn os_str(name: &[u8]) -> &OsStr {
    std::os::unix::ffi::OsStrExt::from_bytes(name)
}

#[cfg(not(unix))]
pub(crate) fn os_str(name: &[u8]) -> &OsStr {
    OsStr::new(std::str::from_utf8(name).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(key: &str, value: &str) -> Setting {
        (key.into(), value.into())
    }

    #[test]
    fn a_filter_of_the_project_is_off_and_the_persons_own_stays() {
        let listed = b"global\0filter.lfs.clean\nmine\0global\0core.fsmonitor\ntrue\0\
            local\0filter.lfs.clean\ntheirs\0local\0filter.a=b.process\ntheirs\0\
            worktree\0filter.w.smudge\ntheirs\0local\0remote.origin.url\nsomewhere\0";
        assert_eq!(
            switched_off(listed),
            [
                setting("filter.lfs.clean", "mine"),
                setting("filter.lfs.required", "false"),
                setting("filter.a=b.process", ""),
                setting("filter.a=b.required", "false"),
                setting("filter.w.smudge", ""),
                setting("filter.w.required", "false"),
            ]
        );
    }

    #[test]
    fn a_hook_that_settings_name_is_off_whoever_named_it() {
        let listed =
            b"global\0hook.mine.event\npost-index-change\0local\0hook.a.b.command\n./run\0\
            local\0hook.a.b.enabled\ntrue\0";
        assert_eq!(
            switched_off(listed),
            [
                setting("hook.mine.enabled", "false"),
                setting("hook.a.b.enabled", "false"),
            ]
        );
    }

    #[test]
    fn what_watches_the_files_for_the_project_is_off() {
        let listed = b"local\0core.fsmonitor\n./watch\0";
        assert_eq!(switched_off(listed), [setting("core.fsmonitor", "")]);
        assert_eq!(switched_off(b""), []);
    }

    #[tokio::test]
    async fn flags_go_after_the_name_of_the_command() {
        let folder = tempfile::tempdir().unwrap();
        let args = ["-c", "core.quotePath=false", "status", "--porcelain"];
        let command = look(folder.path(), &args).await;
        let args: Vec<&OsStr> = command.as_std().get_args().collect();
        let expected = [
            "-c",
            "core.quotePath=false",
            "status",
            "--ignore-submodules=dirty",
            "--porcelain",
        ];
        // Every start of Git begins with the same setting.
        let shared = git_command().get_args().count();
        assert_eq!(args[shared..], expected);
    }
}
