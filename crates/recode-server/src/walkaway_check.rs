//! The tests that say whether what an arm of a race made works.
//!
//! An agent wrote the code, and perhaps the tests, and nobody has read either. So the project's test
//! command runs in the booth: no network, and no writes outside the arm's folder and the temp folder.
//! Where the booth cannot do that, nothing runs and the arm counts as not tested.
//!
//! The tests run in the arm's own folder, where what they need may already be installed. What they
//! leave behind would be committed with the arm's work, so the files git would commit are put back
//! as they were. Ignored files, such as a build folder, stay. The folder is held for that ([`HeldFolder`]):
//! a link that took its place meanwhile leads to files of somebody else.
//!
//! # Limits
//!
//! - Only the exit code counts. Nothing is known of single tests.
//! - Tests that need the network, or a cache outside the project, cannot pass here.
//! - An arm can still change what the tests check. That is in its diff.

use super::git::read_worktree_diff;
use super::handle::WalkAwayRunHandle;
use super::runtime::WalkAwayManager;
use crate::worktree_api::verify::check_for;
use recode_core::walkaway::ArmCheck;
use recode_core::{CancellationToken, ToolCall};
use recode_tape::checkout::{Checkout, said_by};
use recode_tools::{Booth, ExecutionOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// A first build in a fresh folder can take minutes.
const LIMIT_MS: u64 = 10 * 60 * 1000;

/// What the tests said of one arm.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    pub check: ArmCheck,
    pub command: Option<String>,
    /// Why there is no result.
    pub note: Option<String>,
    pub(super) output: String,
}

impl Checked {
    fn unknown(note: impl Into<String>) -> Self {
        Self {
            note: Some(note.into()),
            ..Self::default()
        }
    }
}

/// Run the project's tests on what `handle` made. Cancelling the run stops them.
pub(super) async fn check_arm(
    manager: &WalkAwayManager,
    handle: &Arc<WalkAwayRunHandle>,
) -> Checked {
    let cancel = CancellationToken::new();
    let options = ExecutionOptions {
        booth: Booth::Required,
        launcher: manager.launcher.clone(),
        skip_shell_change_report: true,
        cancel: Some(cancel.clone()),
        output_head_bytes: Some(1024),
        output_tail_bytes: Some(6 * 1024),
        ..ExecutionOptions::default()
    };
    let arm = Arc::clone(handle);
    let mut work = tokio::task::spawn_blocking(move || {
        let base = arm.base_commit.as_deref();
        let starting = |command: &str| arm.record_last_tool_call(command);
        check_folder(
            &arm.worktree_path,
            &arm.project_root,
            base,
            &options,
            starting,
        )
    });
    let cancelled = async {
        while !handle.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let done = tokio::select! {
        done = &mut work => done,
        () = cancelled => {
            cancel.cancel();
            work.await
        }
    };
    let checked = done.unwrap_or_else(|_| Checked::unknown("the tests could not be run"));
    report(manager, handle, &checked);
    checked
}

/// Say in the run's transcript what the tests said, with their output unless they passed.
fn report(manager: &WalkAwayManager, handle: &Arc<WalkAwayRunHandle>, checked: &Checked) {
    if checked.check != ArmCheck::Passed {
        for line in checked.output.lines() {
            manager.emit_output(handle, "stderr", line.to_string());
        }
    }
    let command = checked.command.as_deref().unwrap_or("tests");
    let note = checked.note.as_deref().unwrap_or_default();
    let line = format!("[walkaway] {command}: {} {note}", checked.check.as_str());
    manager.emit_output(handle, "system", line.trim_end().to_string());
}

fn check_folder(
    folder: &Path,
    project: &Path,
    base: Option<&str>,
    options: &ExecutionOptions,
    starting: impl FnOnce(&str),
) -> Checked {
    let changed = match read_worktree_diff(project, folder, base) {
        Ok(diff) => diff.changed_files,
        Err(why) => return Checked::unknown(format!("Git cannot tell what it changed: {why}")),
    };
    if changed.is_empty() {
        return Checked::unknown("it changed nothing");
    }
    let Some(command) = check_for(None, folder, project, &changed) else {
        return Checked::unknown("no test command was found in this project");
    };
    let kept = match Kept::take(project, folder) {
        Ok(kept) => kept,
        Err(error) => return Checked::unknown(format!("its files could not be kept: {error}")),
    };
    starting(&command);
    let mut checked = run(&command, folder, options);
    if let Err(error) = kept.put_back() {
        checked.note = Some(format!(
            "files the tests left could not be removed: {error}"
        ));
    }
    checked.command = Some(command);
    checked
}

fn run(command: &str, folder: &Path, options: &ExecutionOptions) -> Checked {
    // In the booth Go gets a cache for each folder, which stays for days. An arm's folder is soon gone,
    // so its cache goes with this check.
    let cache = command.starts_with("go ").then(tempfile::tempdir);
    let command = match &cache {
        None => command.to_string(),
        Some(Ok(cache)) => format!("export GOCACHE='{}'; {command}", cache.path().display()),
        Some(Err(error)) => return Checked::unknown(format!("no folder for Go's cache: {error}")),
    };
    let call = ToolCall {
        id: "race-check".into(),
        name: "execute_command".into(),
        input: serde_json::json!({"command": command, "timeout_ms": LIMIT_MS}),
    };
    let output = match recode_tools::prepare(&call, folder) {
        Ok(prepared) => prepared.run_with(folder, options),
        Err(error) => return Checked::unknown(error),
    };
    let data = |key: &str| output.data.get(key);
    let is = |key: &str| data(key).and_then(serde_json::Value::as_bool) == Some(true);
    let code = data("exit_code").and_then(serde_json::Value::as_i64);
    let mut checked = if data("booth").and_then(serde_json::Value::as_str) == Some("refused") {
        Checked::unknown("the sandbox is not available here, and tests do not run without it")
    } else if is("timed_out") {
        Checked::unknown("the tests did not finish in 10 minutes")
    } else {
        match code {
            Some(0) => Checked {
                check: ArmCheck::Passed,
                ..Checked::default()
            },
            // What a shell says of a program that is not there, or cannot be started.
            Some(126 | 127) => Checked::unknown("the test command could not be started"),
            Some(_) if is("booth_hint") => {
                Checked::unknown("the sandbox may have refused something the tests need")
            }
            Some(_) => Checked {
                check: ArmCheck::Failed,
                ..Checked::default()
            },
            None => Checked::unknown("the tests were stopped before they ended"),
        }
    };
    checked.output = output.text();
    checked
}

/// The files of a worktree that git would commit, as they were at one moment.
struct Kept {
    checkout: Checkout,
    /// Canonical `.git` back-pointer derived from the project's verified worktree admin dir.
    link: Vec<u8>,
    /// Holds an index of its own, so the worktree's index stays as the arm left it. It is in the
    /// repository's folder for this worktree, which the tests cannot write, unlike the temp folder.
    index: tempfile::TempDir,
    tree: String,
}

impl Kept {
    fn take(project: &Path, folder: &Path) -> Result<Self, String> {
        let text = |error: std::io::Error| error.to_string();
        let checkout = Checkout::open_in_project(project, folder).map_err(String::from)?;
        let own = checkout.git_dir_path().to_path_buf();
        let link = format!("gitdir: {}\n", own.display()).into_bytes();
        let index = tempfile::tempdir_in(&own).map_err(text)?;
        let mut kept = Self {
            checkout,
            link,
            index,
            tree: String::new(),
        };
        // Starting from the real index saves reading every file again. Without it git reads them.
        if let Ok(index_file) = kept.checkout.open_admin_file(Path::new("index"))
            && crate::project_git::copy_open_index(index_file, &kept.index_file()).is_err()
        {
            match std::fs::remove_file(kept.index_file()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(text(error));
                }
                _ => {}
            }
        }
        kept.tree = kept.tree_now()?;
        Ok(kept)
    }

    fn put_back(&self) -> Result<(), String> {
        self.put_link_back().map_err(|error| error.to_string())?;
        if self.tree_now()? != self.tree {
            self.git(&["read-tree", "--reset", "-u", &self.tree])?;
        }
        Ok(())
    }

    fn put_link_back(&self) -> std::io::Result<()> {
        let path = self.checkout.work_tree_cwd().join(".git");
        let found = std::fs::symlink_metadata(&path);
        if found.as_ref().is_ok_and(|found| found.is_file()) && std::fs::read(&path)? == self.link {
            return Ok(());
        }
        match found {
            Ok(found) if found.is_dir() => std::fs::remove_dir_all(&path)?,
            Ok(_) => std::fs::remove_file(&path)?,
            Err(_) => {}
        }
        std::fs::write(&path, &self.link)
    }

    fn index_file(&self) -> PathBuf {
        self.index.path().join("index")
    }

    /// Everything git would commit now, as the id of a tree.
    fn tree_now(&self) -> Result<String, String> {
        self.git(&["add", "-A"])?;
        self.git(&["write-tree"])
    }

    fn git(&self, args: &[&str]) -> Result<String, String> {
        git(&self.checkout, Some(&self.index_file()), args)
    }
}

/// Not `checkout::git`: it can use an index of its own, and nothing is cut from what Git says of the files it stages.
fn git(checkout: &Checkout, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut command = checkout.git_command();
    command.args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let out = command.output().map_err(|error| error.to_string())?;
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_string()),
        false => Err(said_by(&out)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh_git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A project and an arm's worktree of it.
    fn arm() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let top = tempfile::tempdir().unwrap();
        let (project, folder) = (top.path().join("project"), top.path().join("arm"));
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("a.txt"), "a\n").unwrap();
        std::fs::write(project.join("b.txt"), "b\n").unwrap();
        std::fs::write(project.join(".gitignore"), "build/\n").unwrap();
        sh_git(&project, &["init", "-q"]);
        sh_git(&project, &["add", "-A"]);
        sh_git(&project, &["commit", "-qm", "start"]);
        sh_git(
            &project,
            &["worktree", "add", "-q", folder.to_str().unwrap()],
        );
        (top, project, folder)
    }

    fn unconfined() -> ExecutionOptions {
        ExecutionOptions {
            skip_shell_change_report: true,
            ..ExecutionOptions::default()
        }
    }

    #[test]
    fn a_login_in_what_git_says_is_hidden() {
        let (_top, project, folder) = arm();
        let alias =
            "!echo no answer from https://someone:not-a-real-one@example.invalid/x >&2; exit 1";
        sh_git(&folder, &["config", "alias.fail", alias]);
        let wt = Checkout::open_in_project(&project, &folder).unwrap();
        let said = git(&wt, None, &["fail"]).unwrap_err();
        assert!(said.starts_with("no answer from https://"), "{said}");
        assert!(!said.contains("not-a-real-one"), "{said}");
    }

    #[test]
    fn an_edit_that_only_its_content_shows_is_kept_too() {
        let (_top, project, folder) = arm();
        sh_git(&folder, &["config", "core.trustctime", "false"]);
        let second = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let in_that_second = |file: &Path| {
            let file = std::fs::File::options().append(true).open(file).unwrap();
            file.set_modified(second).unwrap();
        };
        let file = folder.join("a.txt");
        std::fs::write(&file, "one\n").unwrap();
        in_that_second(&file);
        sh_git(&folder, &["add", "a.txt"]);
        let own = sh_git(&folder, &["rev-parse", "--absolute-git-dir"]);
        in_that_second(&Path::new(own.trim()).join("index"));
        std::fs::write(&file, "two\n").unwrap();
        in_that_second(&file);

        let kept = Kept::take(&project, &folder).unwrap();
        std::fs::write(&file, "left by the tests\n").unwrap();
        kept.put_back().unwrap();

        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two\n");
    }

    #[test]
    fn what_the_tests_leave_behind_is_put_back_and_the_arms_work_stays() {
        let (_top, project, folder) = arm();
        // The arm staged one change, left another, and made a file.
        std::fs::write(folder.join("a.txt"), "staged\n").unwrap();
        sh_git(&folder, &["add", "a.txt"]);
        std::fs::write(folder.join("b.txt"), "changed\n").unwrap();
        std::fs::write(folder.join("new.txt"), "new\n").unwrap();
        let before = sh_git(&folder, &["status", "--porcelain"]);
        let kept = Kept::take(&project, &folder).unwrap();
        run(
            "echo x > a.txt; rm b.txt new.txt; echo x > left.txt; mkdir -p build d; \
             echo x > build/out; echo x > d/e; rm .git; mkdir .git; echo x > .git/config",
            &folder,
            &unconfined(),
        );
        kept.put_back().unwrap();
        assert_eq!(sh_git(&folder, &["status", "--porcelain"]), before);
        let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
        assert_eq!(
            (read("a.txt"), read("b.txt")),
            ("staged\n".into(), "changed\n".into())
        );
        assert_eq!(read("new.txt"), "new\n");
        assert_eq!(read("build/out"), "x\n", "ignored files are left alone");
        // Nothing of the copy is left in the repository either.
        let own = PathBuf::from(sh_git(&folder, &["rev-parse", "--absolute-git-dir"]).trim());
        drop(kept);
        let names = std::fs::read_dir(own)
            .unwrap()
            .map(|entry| entry.unwrap().file_name());
        assert!(
            !names
                .into_iter()
                .any(|name| name.to_string_lossy().starts_with(".tmp"))
        );
    }

    /// The commands of another agent can put a link there while the tests run. What is put back begins with `.git`, and
    /// where the link leads that is the repository of the person.
    #[test]
    fn nothing_is_put_back_behind_a_link() {
        let (_top, project, folder) = arm();
        std::fs::write(folder.join("a.txt"), "changed\n").unwrap();
        std::fs::write(project.join("go.mod"), "module x\n").unwrap();
        let theirs = crate::theirs::Theirs::like(&folder, "arm");

        let options = unconfined();
        check_folder(&folder, &project, None, &options, |_| {
            theirs.take_place(&folder);
        });

        theirs.assert_untouched();
        let work = std::fs::read_to_string(folder.with_extension("moved").join("a.txt"));
        assert_eq!(work.unwrap(), "changed\n");
    }

    #[test]
    fn only_an_end_of_the_tests_themselves_is_a_result() {
        let (_top, _project, folder) = arm();
        let check = |command: &str| run(command, &folder, &unconfined()).check;
        assert_eq!(check("true"), ArmCheck::Passed);
        assert_eq!(check("exit 1"), ArmCheck::Failed);
        assert_eq!(check("no-such-program-here"), ArmCheck::Unknown);
        assert_eq!(check("kill -9 $$"), ArmCheck::Unknown);
        // Go gets a cache that it can write.
        assert_eq!(
            check("go () { test -w \"$GOCACHE\"; }; go"),
            ArmCheck::Passed
        );
    }

    #[test]
    fn nothing_runs_without_the_sandbox() {
        let (_top, _project, folder) = arm();
        let options = ExecutionOptions {
            booth: Booth::Required,
            launcher: None,
            ..unconfined()
        };
        let checked = run("touch ran", &folder, &options);
        assert_eq!(checked.check, ArmCheck::Unknown);
        assert!(checked.note.unwrap().contains("sandbox"));
        assert!(!folder.join("ran").exists());
    }

    #[test]
    fn an_arm_without_changes_or_tests_has_no_result() {
        let (_top, project, folder) = arm();
        let base = sh_git(&project, &["rev-parse", "HEAD"]);
        let check = || {
            let options = unconfined();
            check_folder(&folder, &project, Some(base.trim()), &options, |_| {})
        };
        assert_eq!(check().note.unwrap(), "it changed nothing");
        std::fs::write(folder.join("a.txt"), "c\n").unwrap();
        assert!(check().note.unwrap().contains("no test command"));
        // The project's own tests are run, also when the arm took them away.
        std::fs::write(project.join("go.mod"), "module x\n").unwrap();
        assert_eq!(check().command.unwrap(), "go test ./...");
    }

    #[test]
    fn an_arm_that_only_deleted_a_file_or_that_git_cannot_read_did_not_change_nothing() {
        let (_top, project, folder) = arm();
        let base = sh_git(&project, &["rev-parse", "HEAD"]);
        let check = || {
            let options = unconfined();
            check_folder(&folder, &project, Some(base.trim()), &options, |_| {})
        };
        std::fs::remove_file(folder.join("b.txt")).unwrap();
        assert!(check().note.unwrap().contains("no test command"));

        let own = sh_git(&folder, &["rev-parse", "--absolute-git-dir"]);
        std::fs::write(Path::new(own.trim()).join("index"), "damaged").unwrap();
        let note = check().note.unwrap();
        assert!(note.contains("Git cannot tell"), "{note}");
    }
}
