//! The tests that say whether what an arm of a race made works.
//!
//! An agent wrote the code, and perhaps the tests, and nobody has read either. So the project's test
//! command runs in the booth: no network, and no writes outside the arm's folder and the temp folder.
//! Where the booth cannot do that, nothing runs and the arm counts as not tested.
//!
//! The tests run in the arm's own folder, where what they need may already be installed. What they
//! leave behind would be committed with the arm's work, so the files git would commit are put back
//! as they were. Ignored files, such as a build folder, stay.
//!
//! # Limits
//!
//! - Only the exit code counts. Nothing is known of single tests.
//! - Tests that need the network, or a cache outside the project, cannot pass here.
//! - An arm can still change what the tests check. That is in its diff.

use super::git::collect_worktree_diff;
use super::handle::WalkAwayRunHandle;
use super::runtime::WalkAwayManager;
use crate::worktree_api::verify::check_for;
use recode_core::walkaway::ArmCheck;
use recode_core::{CancellationToken, ToolCall};
use recode_tools::{Booth, ExecutionOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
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
    let changed = collect_worktree_diff(folder, base).changed_files;
    if changed.is_empty() {
        return Checked::unknown("it changed nothing");
    }
    let Some(command) = check_for(None, folder, project, &changed) else {
        return Checked::unknown("no test command was found in this project");
    };
    let kept = match Kept::take(folder) {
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
    // The booth does not let Go write its cache in the home folder. If the cache lacks the standard
    // library, Go then says that `testing` does not exist, which looks like a test that failed.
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
    folder: PathBuf,
    /// The file that says where the worktree's repository is. A test could point it at one with
    /// settings of its own, and git runs programs that settings name.
    link: Vec<u8>,
    /// Holds an index of its own, so the worktree's index stays as the arm left it. It is in the
    /// repository's folder for this worktree, which the tests cannot write, unlike the temp folder.
    index: tempfile::TempDir,
    tree: String,
}

impl Kept {
    fn take(folder: &Path) -> Result<Self, String> {
        let text = |error: std::io::Error| error.to_string();
        let own = git(folder, None, &["rev-parse", "--absolute-git-dir"])?;
        let mut kept = Self {
            folder: folder.to_path_buf(),
            link: std::fs::read(folder.join(".git")).map_err(text)?,
            index: tempfile::tempdir_in(&own).map_err(text)?,
            tree: String::new(),
        };
        // Starting from the real index saves reading every file again. Without it git reads them.
        let _ = std::fs::copy(Path::new(&own).join("index"), kept.index_file());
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
        let path = self.folder.join(".git");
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
        git(&self.folder, Some(&self.index_file()), args)
    }
}

fn git(folder: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(folder);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let out = command.output().map_err(|error| error.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
    fn what_the_tests_leave_behind_is_put_back_and_the_arms_work_stays() {
        let (_top, _project, folder) = arm();
        // The arm staged one change, left another, and made a file.
        std::fs::write(folder.join("a.txt"), "staged\n").unwrap();
        sh_git(&folder, &["add", "a.txt"]);
        std::fs::write(folder.join("b.txt"), "changed\n").unwrap();
        std::fs::write(folder.join("new.txt"), "new\n").unwrap();
        let before = sh_git(&folder, &["status", "--porcelain"]);
        let kept = Kept::take(&folder).unwrap();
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
}
