//! The commit that Ship and the Commit button make, and the branch that it goes to.
//!
//! The branch is one that is there, or a new one that starts where the project is. A branch that is there is
//! gone to and never moved: it can have commits that are nowhere else. After the first step that Git refuses
//! nothing more is done, and the answer says on which branch the project is then.
//!
//! What may be in it, and what is left out, is in [`recode_tape::checkout::everything`], with its limits.

use super::ship_preflight::run_git;
use axum::http::StatusCode;
use recode_core::Coded;
use recode_tape::checkout::{
    everything::{Found, LIST_STAGED, STAGE_EVERYTHING},
    repository_above,
};
use std::path::{Path, PathBuf};

const BRANCHES: &str = "refs/heads/";
/// What was committed, as Git says after it.
pub(crate) struct Shipped {
    /// `false` when there was nothing new to commit.
    pub(crate) committed: bool,
    /// `None` when Git does not say.
    pub(crate) sha: Option<String>,
    /// `None` when no branch is checked out.
    pub(super) branch: Option<String>,
    /// What was looked at before.
    found: Found,
}

impl Shipped {
    /// What is not in the commit although it is in the folder. Empty, or whole sentences.
    pub(crate) fn left_out(&self) -> String {
        self.found.left_out()
    }

    /// What became of the commit, without a full stop.
    pub(crate) fn said(&self) -> String {
        let branch = self.branch.as_deref().unwrap_or("no branch");
        match (self.committed, &self.sha) {
            (true, Some(sha)) => format!("Committed on {branch} ({sha})"),
            (true, None) => format!("Committed on {branch}"),
            (false, _) => format!("There was nothing new to commit on {branch}"),
        }
    }
}

/// Why nothing was committed.
#[derive(Debug)]
pub(crate) struct Stopped {
    pub(crate) status: StatusCode,
    pub(crate) error: &'static str,
    pub(crate) message: String,
}

/// What a commit of everything would leave out, or why there may be none. `may_finish` as in [`Found::refuse`].
async fn clear(
    project: &Path,
    repository: Option<PathBuf>,
    may_finish: bool,
) -> Result<Found, Stopped> {
    let place = match repository {
        Some(_) => String::new(),
        None => place(project).await,
    };
    let folder = project.to_path_buf();
    let look = move || Found::look(&folder, repository.as_deref());
    let found = tokio::task::spawn_blocking(look).await;
    let found =
        found.unwrap_or_else(|error| Err(format!("the look at the project ended early: {error}")));
    let found = found.map_err(|said| failed("status_failed", &(said + "." + &place)))?;
    match found.refuse(may_finish) {
        Ok(()) => Ok(found),
        Err(refused) => Err(Stopped {
            status: StatusCode::CONFLICT,
            error: refused.code(),
            message: format!("Nothing was committed: {refused}{place}"),
        }),
    }
}

/// [`clear`], for a folder that has no repository yet and gets none if there is something in the way. Git runs what the
/// settings of a repository name, so the one that it looks with is in `work`, where no command can change it.
async fn clear_without_repository(project: &Path, work: &Path) -> Result<Found, Stopped> {
    let scratch = recode_gate::work_folder(work, "recode-look-");
    let scratch = scratch.map_err(|error| failed("git_init_failed", &error.to_string()))?;
    let made = run_git(scratch.path(), &["init", "-q"]).await;
    made.map_err(|said| failed("git_init_failed", &said))?;
    clear(project, Some(scratch.path().join(".git")), false).await
}

/// Where the project is now, as the end of a message.
async fn place(project: &Path) -> String {
    match checked_out(project).await {
        Some(name) => format!(" The project is on `{name}`."),
        None => " No branch is checked out in the project.".to_owned(),
    }
}

/// A project that is a part of a larger repository gets none of its own: its files would be taken out of that one.
async fn refuse_a_part(project: &Path) -> Result<(), Stopped> {
    let folder = project.to_path_buf();
    let above = tokio::task::spawn_blocking(move || repository_above(&folder)).await;
    let above = above.unwrap_or_else(|error| Err(error.to_string()));
    let Some(top) = above.map_err(|said| failed("status_failed", &said))? else {
        return Ok(());
    };
    let top = top.display();
    Err(Stopped {
        status: StatusCode::CONFLICT,
        error: "inside_repository",
        message: format!(
            "Nothing was committed: this project is a part of the Git repository in {top}. Open that folder to ship it."
        ),
    })
}

/// Commit everything in `project` with `message` on `branch`, or on the branch that is checked out. A project
/// without a repository gets one, unless it is a part of a larger one. `work` is [`crate::Shared::work_dir`].
pub(super) async fn commit(
    project: &Path,
    work: &Path,
    branch: Option<&str>,
    message: &str,
) -> Result<Shipped, Stopped> {
    let is_new = !project.join(".git").exists();
    if is_new {
        refuse_a_part(project).await?;
    }
    commit_to(project, is_new.then_some(work), branch, message, false).await
}

/// As [`commit`], on the branch that is checked out, in the repository that the project is in, which can begin in a
/// folder above it. A merge with every conflict solved ends with it.
pub(crate) async fn commit_here(project: &Path, message: &str) -> Result<Shipped, Stopped> {
    let top = run_git(project, &["rev-parse", "--show-toplevel"]).await;
    let top = top.map_err(|said| failed("status_failed", &said))?;
    commit_to(Path::new(&top), None, None, message, true).await
}

/// `new_with` is given for a project that has no repository yet.
async fn commit_to(
    project: &Path,
    new_with: Option<&Path>,
    branch: Option<&str>,
    message: &str,
    may_finish: bool,
) -> Result<Shipped, Stopped> {
    let branch = branch.map(str::trim).filter(|name| !name.is_empty());
    let from = match new_with {
        Some(_) => None,
        None => checked_out(project).await,
    };
    // The dashboard calls it so when no branch is checked out, and then there is none to go to.
    let to = branch.filter(|name| *name != "HEAD" || from.is_some());
    if let Some(name) = to {
        // Before anything else, so that a name that Git refuses changes nothing.
        check_name(project, name).await?;
    }
    let mut found = match new_with {
        Some(work) => clear_without_repository(project, work).await?,
        None => clear(project, None, may_finish).await?,
    };
    if new_with.is_some() {
        let made = run_git(project, &["init"]).await;
        made.map_err(|said| failed("git_init_failed", &said))?;
    }
    if let Some(name) = to
        && go_to(project, name).await?
    {
        // Another branch can have another `.gitignore`.
        found = clear(project, None, may_finish).await?;
    }

    let place = place(project).await;
    let not_committed = |error, said: String| failed(error, &(said + "." + &place));
    for step in STAGE_EVERYTHING {
        let staged = run_git(project, step).await;
        staged.map_err(|said| not_committed("add_failed", said))?;
    }
    let staged = run_git(project, LIST_STAGED).await;
    let staged = staged.map_err(|said| not_committed("status_failed", said))?;
    let committed = !staged.is_empty() || found.is_a_merge();
    if committed {
        let before = newest(project).await;
        let mut arguments = vec!["commit", "-m", message];
        if !has_identity(project).await {
            let own = ["-c", "user.name=Recodeing", "-c", "user.email=recode@local"];
            arguments.splice(0..0, own);
        }
        if let Err(said) = run_git(project, &arguments).await {
            return Err(match newest(project).await {
                now if now == before => not_committed("commit_failed", said),
                _ => Stopped {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    error: "commit_unknown",
                    message: format!(
                        "The commit may have been made: Git ended with an error ({said}), and the newest commit is not the one from before. Nothing was pushed. `git log -1` shows it; try again to go on from there.{place}"
                    ),
                },
            });
        }
    }
    Ok(Shipped {
        committed,
        sha: run_git(project, &["rev-parse", "--short", "HEAD"])
            .await
            .ok(),
        // A hook can have gone to another one.
        branch: checked_out(project).await,
        found,
    })
}

/// The commit that the project is at. `None` when it has none, or when Git does not say.
async fn newest(project: &Path) -> Option<String> {
    let commit = run_git(project, &["rev-parse", "-q", "--verify", "HEAD"]).await;
    commit.ok()
}

/// The name of the branch that is checked out, which may have no commit yet.
async fn checked_out(project: &Path) -> Option<String> {
    // The short name would be `heads/main` where a tag is called `main` too.
    let head = run_git(project, &["symbolic-ref", "-q", "HEAD"])
        .await
        .ok()?;
    head.strip_prefix(BRANCHES).map(str::to_owned)
}

async fn check_name(project: &Path, name: &str) -> Result<(), Stopped> {
    let known = run_git(project, &["check-ref-format", "--branch", name]).await;
    // Git gives the name back, or the one that `@{-1}` stands for.
    if known.is_ok_and(|known| known == name) {
        return Ok(());
    }
    Err(Stopped {
        status: StatusCode::BAD_REQUEST,
        error: "invalid_branch",
        message: format!(
            "Nothing was committed: `{name}` cannot be the name of a branch. Choose another one."
        ),
    })
}

/// Whether the project was on another branch before.
async fn go_to(project: &Path, name: &str) -> Result<bool, Stopped> {
    if checked_out(project).await.as_deref() == Some(name) {
        return Ok(false);
    }
    let full = format!("{BRANCHES}{name}");
    let listed = run_git(project, &["for-each-ref", "--format=%(refname)", &full]).await;
    let is_there = listed.map(|listed| listed.lines().any(|line| line == full));
    let gone = match is_there {
        Ok(true) => run_git(project, &["switch", "--no-guess", name]).await,
        Ok(false) => run_git(project, &["switch", "-c", name]).await,
        Err(said) => Err(said),
    };
    let Err(said) = gone else {
        return Ok(true);
    };
    let now = checked_out(project).await;
    let now = now.map_or("no branch".to_owned(), |now| format!("`{now}`"));
    Err(Stopped {
        status: StatusCode::CONFLICT,
        error: "branch_not_checked_out",
        message: format!(
            "Nothing was committed: Git could not go to the branch `{name}` ({said}). The project is on {now}."
        ),
    })
}

/// Whether Git knows who commits. If not, or if it cannot say, the commit is Recodeing's.
async fn has_identity(project: &Path) -> bool {
    for setting in ["user.email", "user.name"] {
        let value = run_git(project, &["config", setting]).await;
        if !value.is_ok_and(|value| !value.is_empty()) {
            return false;
        }
    }
    true
}

fn failed(error: &'static str, said: &str) -> Stopped {
    Stopped {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        error,
        message: format!("Nothing was committed: {said}"),
    }
}

#[cfg(test)]
#[path = "ship_everything_tests.rs"]
mod everything_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    pub(super) struct Project {
        pub(super) folder: tempfile::TempDir,
    }

    impl Project {
        /// A project on `main` with one commit, and `other` with one more.
        pub(super) async fn new() -> Self {
            let project = Self {
                folder: tempfile::tempdir().unwrap(),
            };
            project.git(&["init", "-q"]).await;
            project
                .git(&["symbolic-ref", "HEAD", "refs/heads/main"])
                .await;
            for setting in [
                ["user.name", "t"],
                ["user.email", "t@example.invalid"],
                ["commit.gpgsign", "false"],
            ] {
                project.git(&["config", setting[0], setting[1]]).await;
            }
            project.save("app.js", "one\n").await;
            project.git(&["switch", "-q", "-c", "other"]).await;
            project.save("app.js", "two\n").await;
            project.git(&["switch", "-q", "main"]).await;
            project
        }

        pub(super) fn write(&self, name: &str, text: &str) {
            fs::write(self.folder.path().join(name), text).unwrap();
        }

        pub(super) async fn save(&self, name: &str, text: &str) {
            self.write(name, text);
            self.git(&["add", "-A"]).await;
            self.git(&["commit", "-q", "-m", "work"]).await;
        }

        pub(super) async fn git(&self, arguments: &[&str]) -> String {
            run_git(self.folder.path(), arguments).await.unwrap()
        }

        /// Every branch with its commit.
        pub(super) async fn branches(&self) -> String {
            self.git(&["for-each-ref"]).await
        }

        pub(super) async fn commit(&self, branch: &str) -> Result<Shipped, Stopped> {
            ship(self.folder.path(), Some(branch)).await
        }
    }

    /// [`commit`], with a folder for the repository that it looks with.
    pub(super) async fn ship(project: &Path, branch: Option<&str>) -> Result<Shipped, Stopped> {
        let work = tempfile::tempdir().unwrap();
        commit(project, work.path(), branch, "Ship").await
    }

    #[tokio::test]
    async fn a_folder_of_a_repository_gets_no_repository_of_its_own() {
        let project = Project::new().await;
        let web = project.folder.path().join("web");
        fs::create_dir(&web).unwrap();
        project.save("web/a.txt", "a\n").await;
        project.write("web/a.txt", "b\n");

        let stopped = ship(&web, None).await.err().unwrap();

        assert_eq!(stopped.error, "inside_repository", "{}", stopped.message);
        assert!(!web.join(".git").exists());
        assert_eq!(project.git(&["status", "--porcelain"]).await, "M web/a.txt");
    }

    /// The name would be on everything that the person commits there later.
    #[tokio::test]
    async fn a_repository_that_ship_makes_does_not_commit_under_the_name_of_recodeing() {
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("app.js"), "one\n").unwrap();
        assert!(ship(project.path(), None).await.unwrap().committed);
        let settings = run_git(project.path(), &["config", "--local", "--list"]).await;
        let settings = settings.unwrap();
        assert!(!settings.contains("user."), "{settings}");
    }

    #[tokio::test]
    async fn a_name_that_git_refuses_commits_nothing() {
        let project = Project::new().await;
        project.write("new.js", "new\n");
        let before = project.branches().await;
        for name in ["feat..x", "-x", "feat/", "a b", "@{-1}", "HEAD"] {
            let stopped = project.commit(name).await.err().expect(name);
            assert_eq!(stopped.error, "invalid_branch", "{name}");
            assert_eq!(stopped.status, StatusCode::BAD_REQUEST);
            assert!(stopped.message.contains("Nothing was committed"));
            assert_eq!(project.branches().await, before, "{name}");
        }

        // It is no reason to start a repository either.
        let empty = tempfile::tempdir().unwrap();
        let stopped = ship(empty.path(), Some("feat..x")).await;
        assert_eq!(stopped.err().unwrap().error, "invalid_branch");
        assert!(!empty.path().join(".git").exists());
    }

    #[tokio::test]
    async fn a_branch_that_is_there_is_gone_to_and_not_moved() {
        let project = Project::new().await;
        let [main, other] = [
            project.git(&["rev-parse", "main"]).await,
            project.git(&["rev-parse", "other"]).await,
        ];
        project.write("new.js", "new\n");
        let shipped = project.commit("other").await.unwrap();
        assert!(shipped.committed);
        assert_eq!(shipped.branch.as_deref(), Some("other"));
        assert_eq!(project.git(&["rev-parse", "other^"]).await, other);
        assert_eq!(project.git(&["rev-parse", "main"]).await, main);
        let sha = shipped.sha.as_deref().unwrap();
        assert!(project.git(&["rev-parse", "other"]).await.starts_with(sha));
        assert_eq!(shipped.said(), format!("Committed on other ({sha})"));

        let again = project.commit("other").await.unwrap();
        assert!(!again.committed);
        assert!(again.said().contains("nothing new"), "{}", again.said());
    }

    #[tokio::test]
    async fn a_branch_that_git_cannot_go_to_commits_nothing() {
        let project = Project::new().await;
        // The other branch has something else in this file.
        project.write("app.js", "three\n");
        let before = project.branches().await;
        let stopped = project.commit("other").await.err().unwrap();
        assert_eq!(stopped.error, "branch_not_checked_out");
        assert_eq!(stopped.status, StatusCode::CONFLICT);
        assert!(stopped.message.contains("is on `main`"), "{stopped:?}");
        assert_eq!(project.branches().await, before);
        let text = fs::read_to_string(project.folder.path().join("app.js"));
        assert_eq!(text.unwrap(), "three\n");
    }

    #[tokio::test]
    async fn a_new_branch_starts_where_the_project_is() {
        let project = Project::new().await;
        let main = project.git(&["rev-parse", "main"]).await;
        project.write("new.js", "new\n");
        let shipped = project.commit("feat/x").await.unwrap();
        assert_eq!(shipped.branch.as_deref(), Some("feat/x"));
        assert_eq!(project.git(&["rev-parse", "feat/x^"]).await, main);
        assert_eq!(project.git(&["rev-parse", "main"]).await, main);

        let empty = tempfile::tempdir().unwrap();
        fs::write(empty.path().join("a.js"), "a\n").unwrap();
        let shipped = ship(empty.path(), Some("start")).await.unwrap();
        assert!(shipped.committed);
        assert_eq!(shipped.branch.as_deref(), Some("start"));
    }

    #[tokio::test]
    async fn files_that_git_cannot_add_are_no_commit() {
        let project = Project::new().await;
        project.write("new.js", "new\n");
        let before = project.branches().await;
        let lock = project.folder.path().join(".git/index.lock");
        fs::write(&lock, "").unwrap();
        let stopped = project.commit("main").await.err().unwrap();
        assert_eq!(stopped.error, "add_failed");
        assert!(stopped.message.contains("is on `main`"), "{stopped:?}");
        assert_eq!(project.branches().await, before);
        fs::remove_file(&lock).unwrap();
        assert!(project.commit("main").await.unwrap().committed);
    }
}
