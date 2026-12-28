//! The check of a push, and the push of what was checked.

use super::git::{End, Git, Running, not_checked};
use super::{Goal, MAX_NAME_CHARS, OutgoingError, Public, TIME_LIMIT, look, shown, shown_path};
use crate::checkout::pin::PinnedDir;
use crate::checkout::{Checkout, WHOLE_PATH, git_command, path_in};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub(super) const BRANCHES: &str = "refs/heads/";
/// What a hook or the remote says about a push can take some lines.
const MAX_PUSH_CHARS: usize = 2000;
/// How long a push may take, with the hooks of the project, which can run its tests, and a slow connection:
/// 2 GB, the most that GitHub takes at once, need 27 minutes at 10 Mbit/s.
const PUSH_LIMIT: Duration = Duration::from_secs(30 * 60);

/// What was looked at and may be pushed. Only a check makes one, and it makes the `git push`: of the commits
/// that were looked at, by their ID. A commit that was made since then stays where it is.
#[derive(Debug)]
#[must_use = "this is what may be pushed, and nothing else"]
pub struct Checked {
    folder: PathBuf,
    pinned: Option<PinnedDir>,
    git_dir: Option<PathBuf>,
    work_tree_arg: Option<PathBuf>,
    remote: String,
    /// Never empty: a `git push` that names nothing sends what Git's settings say.
    refs: Vec<Ref>,
    /// The local branch that is pushed.
    branch: Option<String>,
    /// That branch is to follow the one it is pushed to.
    follows: bool,
    is_mirror: bool,
    /// Git's settings say to push the commits of submodules along, or to stop when one is missing.
    has_submodules: bool,
}

/// One thing to push.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ref {
    /// The ID of the commit or tag. Without one, `to` is deleted there.
    id: Option<String>,
    /// Its full name at the remote.
    to: String,
    /// What is there may be replaced by something that does not build on it.
    is_forced: bool,
}

impl Ref {
    fn new(id: String, to: &str) -> Self {
        Self {
            id: Some(id),
            to: to.to_owned(),
            is_forced: false,
        }
    }

    fn spec(&self) -> String {
        let forced = if self.is_forced { "+" } else { "" };
        let id = self.id.as_deref().unwrap_or_default();
        format!("{forced}{id}:{}", self.to)
    }
}

impl Checked {
    fn cwd(&self) -> &Path {
        self.pinned
            .as_ref()
            .map_or(self.folder.as_path(), AsRef::as_ref)
    }

    fn git(&self, limit: Duration) -> Git<'_> {
        Git::with_git_dir(
            self.cwd(),
            self.git_dir.as_deref(),
            self.work_tree_arg.as_deref(),
            limit,
        )
    }

    /// The `git push` of this and nothing else, in its folder. Call [`Self::pushed`] when it went well.
    ///
    /// No tag goes along (`push.followTags`), and no commit of a submodule: nobody looked at those. Where the
    /// settings say to push one along, Git stops instead if the submodule has not been pushed.
    pub fn push(&self) -> Command {
        let mut command = git_command();
        command.current_dir(self.cwd());
        if let Some(git_dir) = &self.git_dir {
            command
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_COMMON_DIR")
                .arg("--git-dir")
                .arg(git_dir)
                .arg("--work-tree")
                .arg(
                    self.work_tree_arg
                        .as_deref()
                        .unwrap_or_else(|| Path::new(".")),
                );
        }
        if self.is_mirror {
            // Such a remote takes no names. They say here what Git would have made of the setting.
            let setting = format!("remote.{}.mirror=false", self.remote);
            command.args(["-c", &setting]);
        }
        let submodules = if self.has_submodules { "check" } else { "no" };
        let submodules = format!("--recurse-submodules={submodules}");
        command.args(["push", "--no-follow-tags", &submodules]);
        command.args(["--", &self.remote]);
        command.args(self.refs.iter().map(Ref::spec));
        command
    }

    /// `rev` is what was pushed. It is kept if it is a branch.
    fn of(self, rev: &str) -> Self {
        Self {
            branch: rev.strip_prefix(BRANCHES).map(str::to_owned),
            ..self
        }
    }

    /// The local branch is to follow the one it is pushed to, as with `git push -u`. Git itself does that only
    /// for a branch that is pushed by its name.
    pub fn following(self) -> Self {
        Self {
            follows: true,
            ..self
        }
    }

    /// The ID of the commit that was looked at, or of the first one if there are several.
    pub fn id(&self) -> &str {
        let mut ids = self.refs.iter().filter_map(|pushed| pushed.id.as_deref());
        ids.next().unwrap_or_default()
    }

    /// [`Self::push`] to its end, and [`Self::pushed`]. Saved logins and the helpers for them are used, and
    /// nothing is asked in a terminal. After half an hour it is stopped, with all that it started.
    pub fn send(&self) -> Result<(), OutgoingError> {
        self.send_within(PUSH_LIMIT)
    }

    /// [`Self::send`], with another time limit.
    pub fn send_within(&self, limit: Duration) -> Result<(), OutgoingError> {
        self.send_and_tell(limit).map(|_| ())
    }

    /// [`Self::send`], and what Git and the remote said about it, such as the address to open a pull request at.
    pub fn send_with_words(&self) -> Result<String, OutgoingError> {
        self.send_and_tell(PUSH_LIMIT)
    }

    fn send_and_tell(&self, limit: Duration) -> Result<String, OutgoingError> {
        let failed = |said: &str| OutgoingError::Failed(shown(said.trim(), MAX_PUSH_CHARS));
        let git = self.git(limit);
        let mut push = self.push();
        git.without_terminal(&mut push)?;
        let running = Running::start_group(push).map_err(|error| match error {
            OutgoingError::NotChecked(why) => failed(&why),
            other => other,
        })?;
        // From here on the remote can have it, whatever is read of what Git says.
        let said = match git.wait_for(running) {
            Ok(Ok(said)) => shown(&said, MAX_PUSH_CHARS),
            Ok(Err(End {
                code: Some(_),
                said,
                ..
            })) => {
                let said = self.missing_submodules(&said).unwrap_or(said);
                return Err(failed(&said));
            }
            Ok(Err(_)) => return Err(OutgoingError::Unknown("it was stopped".to_owned())),
            Err(OutgoingError::TooLong(seconds)) => {
                let why = format!("it was stopped after {seconds} seconds");
                return Err(OutgoingError::Unknown(why));
            }
            Err(error) => return Err(OutgoingError::Unknown(error.reason())),
        };
        self.pushed().map_err(|error| {
            let why = error.reason();
            failed(&format!(
                "everything is there, but the branch does not follow it yet: {why}"
            ))
        })?;
        Ok(said)
    }

    /// If Git `said` that a commit of a submodule is at none of its remotes, the same with the way out. Git
    /// names them in a line each, whatever language it speaks.
    fn missing_submodules(&self, said: &str) -> Option<String> {
        if !self.has_submodules {
            return None;
        }
        let git = self.git(TIME_LIMIT);
        // Without this list what Git said is shown as it is.
        let files = git
            .output(&["ls-tree", "--full-tree", "-r", "-z", self.id()])
            .ok()??;
        let files = String::from_utf8_lossy(&files);
        let submodules: Vec<_> = files
            .split('\0')
            .filter_map(|file| file.strip_prefix("160000 ")?.split_once('\t'))
            .map(|(_, path)| path)
            .collect();
        let named = said.lines().filter_map(|line| line.strip_prefix("  "));
        let named = named.filter(|path| submodules.contains(path));
        let named: Vec<_> = named
            .map(|path| format!("`{}`", shown_path(path)))
            .collect();
        (!named.is_empty()).then(|| {
            format!(
                "the submodule {} has a commit that is at none of its own remotes. That commit was not looked at and is not pushed along. Push it from the folder of the submodule first, then try again",
                named.join(", the submodule ")
            )
        })
    }

    /// What is left to do when the push went well. An error means only that the branch does not follow the
    /// one at the remote.
    pub fn pushed(&self) -> Result<(), OutgoingError> {
        let branch = self.branch.as_ref().filter(|_| self.follows);
        let (Some(branch), Some(pushed)) = (branch, self.refs.first()) else {
            return Ok(());
        };
        let git = self.git(TIME_LIMIT);
        let settings = [("remote", &self.remote), ("merge", &pushed.to)];
        let mut is_new = false;
        for (name, value) in settings {
            let name = format!("branch.{branch}.{name}");
            if git.answer(&["config", "--get-all", &name])? != [value.as_str()] {
                is_new = true;
                git.set(&["--replace-all", &name, value])?;
            }
        }
        let rebase = git.answer(&["config", "--get", "branch.autoSetupRebase"])?;
        if is_new
            && rebase
                .iter()
                .any(|when| when == "always" || when == "remote")
        {
            git.set(&[&format!("branch.{branch}.rebase"), "true"])?;
        }
        Ok(())
    }
}

/// Look at everything that a push of `rev` from the repository at `folder` would send to `remote`, and
/// refuse if something in it is a credential or could not be looked at. `rev` is `HEAD`, for the branch that
/// is checked out, or the full name of a branch or tag. It gets the same name there.
pub fn check(folder: &Path, rev: &str, remote: &str) -> Result<Checked, OutgoingError> {
    check_with(&Git::new(folder, TIME_LIMIT), rev, remote)
}

/// Project-anchored [`check`] for a verified [`Checkout`] (never reads `<worktree>/.git`).
pub fn check_checkout(
    checkout: &Checkout,
    rev: &str,
    remote: &str,
) -> Result<Checked, OutgoingError> {
    let mut checked = check_with(&Git::for_checkout(checkout, TIME_LIMIT), rev, remote)?;
    checked.pinned = checkout.work_tree_pin().try_clone().ok();
    checked.folder = checkout.work_tree_path().to_path_buf();
    Ok(checked)
}

fn check_with(git: &Git<'_>, rev: &str, remote: &str) -> Result<Checked, OutgoingError> {
    let name = match rev {
        "HEAD" => git.branch()?.ok_or_else(no_branch)?,
        name if name.starts_with("refs/") => name.to_owned(),
        _ => {
            return Err(not_checked(&format!(
                "`{rev}` is not the full name of a branch"
            )));
        }
    };
    let id = git.id(&name)?;
    let checked = git.checked(remote, vec![Ref::new(id, &name)])?;
    Ok(checked.of(&name))
}

/// [`check`], for a commit that gets the name `branch` at `remote`. `rev` is its ID or the full name of a
/// local branch.
pub fn check_as(
    folder: &Path,
    rev: &str,
    branch: &str,
    remote: &str,
) -> Result<Checked, OutgoingError> {
    check_as_with(&Git::new(folder, TIME_LIMIT), rev, branch, remote)
}

/// Project-anchored [`check_as`] for a verified [`Checkout`] (never reads `<worktree>/.git`).
pub fn check_as_checkout(
    checkout: &Checkout,
    rev: &str,
    branch: &str,
    remote: &str,
) -> Result<Checked, OutgoingError> {
    let mut checked = check_as_with(
        &Git::for_checkout(checkout, TIME_LIMIT),
        rev,
        branch,
        remote,
    )?;
    checked.pinned = checkout.work_tree_pin().try_clone().ok();
    checked.folder = checkout.work_tree_path().to_path_buf();
    Ok(checked)
}

fn check_as_with(
    git: &Git<'_>,
    rev: &str,
    branch: &str,
    remote: &str,
) -> Result<Checked, OutgoingError> {
    let id = git.id(&format!("{rev}^{{commit}}"))?;
    let to = format!("{BRANCHES}{branch}");
    let checked = git.checked(remote, vec![Ref::new(id, &to)])?;
    Ok(checked.of(rev))
}

/// [`check`], for a repository that was made to be pushed to `address` as a whole and takes the place of what
/// is there. Nobody is asked what that is. What is in `public` does not count.
pub fn check_new(
    folder: &Path,
    name: &str,
    address: &str,
    public: &[Public],
) -> Result<Checked, OutgoingError> {
    let git = Git::new(folder, TIME_LIMIT);
    let id = git.id(name)?;
    let refs = vec![Ref {
        is_forced: true,
        ..Ref::new(id, name)
    }];
    git.look_at(&refs, &Goal::New(public))?;
    git.found_clean(address, refs)
}

/// [`check`], for a `git push` that names nothing. Git's settings say where it goes and what it sends.
pub fn check_default(folder: &Path) -> Result<Checked, OutgoingError> {
    let git = Git::new(folder, TIME_LIMIT);
    let head = git.branch()?;
    let branch = head.as_deref().and_then(|head| head.strip_prefix(BRANCHES));
    let own = match branch {
        Some(branch) => git.setting(&format!("branch.{branch}.remote"))?,
        None => None,
    };
    let fetched = match own {
        Some(remote) => remote,
        None => match git.answer(&["remote"])?.as_slice() {
            [only] => only.clone(),
            _ => "origin".to_owned(),
        },
    };
    let pushed = match branch {
        Some(branch) => git.setting(&format!("branch.{branch}.pushRemote"))?,
        None => None,
    };
    let remote = match pushed {
        Some(remote) => Some(remote),
        None => git.setting("remote.pushDefault")?,
    };
    let remote = remote.unwrap_or_else(|| fetched.clone());

    let rule = git.setting("push.default")?;
    let is_mirror = git.is_set(&format!("remote.{remote}.mirror"))?;
    let is_named = !git
        .answer(&["config", "--get-all", &format!("remote.{remote}.push")])?
        .is_empty();
    if is_mirror
        || is_named
        || rule.as_deref() == Some("matching")
        || git.has_old_settings(&remote)?
    {
        let refs = git.listed_by_push(&remote)?;
        let checked = git.checked(&remote, refs)?;
        return Ok(Checked {
            is_mirror,
            ..checked
        });
    }

    let (Some(head), Some(branch)) = (&head, branch) else {
        return Err(no_branch());
    };
    let goal = Rule {
        head,
        branch,
        remote: &remote,
        is_same: remote == fetched,
        merges: git.answer(&["config", "--get-all", &format!("branch.{branch}.merge")])?,
        sets_upstream: git.is_set("push.autoSetupRemote")?,
    };
    let (to, is_new) = goal.name_there(rule.as_deref())?;
    let id = git.id(head)?;
    let checked = git.checked(&remote, vec![Ref::new(id, &to)])?.of(head);
    Ok(Checked {
        follows: is_new,
        ..checked
    })
}

fn no_branch() -> OutgoingError {
    OutgoingError::NoBranch("no branch is checked out. Check one out and try again".to_owned())
}

/// What decides where a `git push` that names nothing puts the branch that is checked out.
struct Rule<'a> {
    /// The full name of the branch.
    head: &'a str,
    branch: &'a str,
    remote: &'a str,
    /// The push goes to the remote that the branch is fetched from.
    is_same: bool,
    merges: Vec<String>,
    /// `push.autoSetupRemote`: a branch that follows nothing is made to follow the one it is pushed to.
    sets_upstream: bool,
}

impl Rule<'_> {
    /// The name that the branch gets there, as `push.default` says, and whether it is to follow that one.
    fn name_there(&self, rule: Option<&str>) -> Result<(String, bool), OutgoingError> {
        let is_new = self.sets_upstream && self.merges.is_empty();
        let own = (self.head.to_owned(), is_new);
        match rule.unwrap_or("simple") {
            "current" => Ok(own),
            "simple" if !self.is_same => Ok(own),
            "simple" => match self.upstream(is_new)? {
                name if name == self.head => Ok(own),
                name => Err(self.refused(&format!("follows `{name}`, which has another name"))),
            },
            "upstream" | "tracking" if !self.is_same => {
                Err(self.refused("follows a branch of another remote (push.default is `upstream`)"))
            }
            "upstream" | "tracking" => Ok((self.upstream(is_new)?, is_new)),
            "nothing" => Err(self.refused("is not pushed by itself (push.default is `nothing`)")),
            other => Err(not_checked(&format!(
                "Git does not know push.default `{other}`"
            ))),
        }
    }

    fn upstream(&self, is_new: bool) -> Result<String, OutgoingError> {
        match self.merges.as_slice() {
            [] if is_new => Ok(self.head.to_owned()),
            [] => Err(self.refused("follows no branch there yet")),
            [one] => Ok(one.clone()),
            _ => Err(self.refused("follows several branches")),
        }
    }

    fn refused(&self, why: &str) -> OutgoingError {
        let [branch, remote] = [self.branch, self.remote].map(|name| shown(name, MAX_NAME_CHARS));
        OutgoingError::NoBranch(format!(
            "the branch `{branch}` {why}. Say once where it goes: `git push -u {remote} {branch}`"
        ))
    }
}

impl Git<'_> {
    /// The full name of the branch that is checked out.
    fn branch(&self) -> Result<Option<String>, OutgoingError> {
        // The short name is `heads/main` when a tag is called `main` too.
        Ok(self.answer(&["symbolic-ref", "-q", "HEAD"])?.pop())
    }

    fn id(&self, rev: &str) -> Result<String, OutgoingError> {
        let named = ["rev-parse", "--verify", "--quiet", "--end-of-options", rev];
        let id = self.answer(&named)?.pop();
        // Git repeats an option that it does not know.
        let id = id.filter(|id| id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        id.ok_or_else(|| not_checked(&format!("there is no commit `{rev}`")))
    }

    fn setting(&self, name: &str) -> Result<Option<String>, OutgoingError> {
        Ok(self.answer(&["config", "--get-all", name])?.pop())
    }

    fn is_set(&self, name: &str) -> Result<bool, OutgoingError> {
        let value = self
            .answer(&["config", "--type=bool", "--get", name])?
            .pop();
        Ok(value.as_deref() == Some("true"))
    }

    fn set(&self, setting: &[&str]) -> Result<(), OutgoingError> {
        let command = self.command(&[&["config"], setting].concat());
        let end = self.run(command, String::new())?;
        end.map(|_| ()).map_err(|end| not_checked(&end.said))
    }

    /// Whether `remote` is described in a file of its own, as in 2005. It can say what is pushed.
    fn has_old_settings(&self, remote: &str) -> Result<bool, OutgoingError> {
        for folder in ["remotes", "branches"] {
            let file = format!("{folder}/{remote}");
            let file = self.line(&["rev-parse", WHOLE_PATH, "--git-path", &file])?;
            if self.folder.join(path_in(&file)).is_file() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// What a `git push` that names nothing would send to `remote`. Git says it itself, for settings with
    /// patterns or with branches that both sides have: it asks the remote and sends nothing.
    fn listed_by_push(&self, remote: &str) -> Result<Vec<Ref>, OutgoingError> {
        let asked = [
            "push",
            "--dry-run",
            "--porcelain",
            "--no-verify",
            "--recurse-submodules=no",
        ];
        let end = self.run_with_others(self.unattended(&asked)?)?;
        let listed = match end {
            Ok(listed) => listed,
            // It lists everything and fails when the remote has something newer. The push will say so too.
            Err(end) if !end.wrote.is_empty() => end.wrote,
            Err(end) => return Err(not_checked(&end.said)),
        };
        let listed = String::from_utf8_lossy(&listed);
        let mut places: Vec<Vec<Ref>> = Vec::new();
        for line in listed.lines() {
            if line.starts_with("To ") {
                places.push(Vec::new());
            }
            let mut parts = line.splitn(3, '\t');
            let (Some(flag), Some(names), Some(place)) =
                (parts.next(), parts.next(), places.last_mut())
            else {
                continue;
            };
            let Some((from, to)) = names.split_once(':') else {
                continue;
            };
            let id = match from {
                "" => None,
                from => Some(self.id(from)?),
            };
            let is_forced = flag == "+";
            place.push(Ref {
                id,
                to: to.to_owned(),
                is_forced,
            });
        }
        let remote = shown(remote, MAX_NAME_CHARS);
        if places.windows(2).any(|two| two[0] != two[1]) {
            let why =
                format!("`{remote}` has several addresses, and each would get something else");
            return Err(not_checked(&why));
        }
        match places.pop() {
            Some(refs) if !refs.is_empty() => Ok(refs),
            _ => Err(OutgoingError::NoBranch(format!(
                "Git's settings name nothing here that could go to `{remote}`"
            ))),
        }
    }

    /// What a push of `refs` to `remote` sends, if it may be sent.
    fn checked(&self, remote: &str, refs: Vec<Ref>) -> Result<Checked, OutgoingError> {
        self.look_at(&refs, &Goal::Remote(remote))?;
        self.found_clean(remote, refs)
    }

    fn look_at(&self, refs: &[Ref], goal: &Goal) -> Result<(), OutgoingError> {
        let sent = refs.iter().filter(|pushed| pushed.id.is_some());
        let names: Vec<_> = sent.map(|pushed| pushed.to.as_str()).collect();
        let ids: Vec<_> = refs.iter().filter_map(|pushed| pushed.id.clone()).collect();
        if ids.is_empty() {
            return Ok(());
        }
        look(self, &ids, &names, goal)
    }

    fn found_clean(&self, remote: &str, refs: Vec<Ref>) -> Result<Checked, OutgoingError> {
        Ok(Checked {
            folder: self.folder.to_path_buf(),
            pinned: None,
            git_dir: self.git_dir.map(Path::to_path_buf),
            work_tree_arg: self.work_tree_arg.map(Path::to_path_buf),
            remote: remote.to_owned(),
            refs,
            branch: None,
            follows: false,
            is_mirror: false,
            has_submodules: self.pushes_submodules()?,
        })
    }

    /// Whether a push would look after submodules. The last of two settings counts, as for Git itself.
    fn pushes_submodules(&self) -> Result<bool, OutgoingError> {
        let settings = self.settings(r"^(push\.recursesubmodules|submodule\.recurse)$")?;
        Ok(settings.last().is_some_and(|(_, value)| {
            let value = value.to_ascii_lowercase();
            // A name without a value is a yes, and is given as an empty one, as `name =` is.
            !["no", "false", "off", "0"].contains(&value.as_str())
        }))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use recode_core::Coded;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::thread;

    fn git(folder: &Path, arguments: &[&str]) {
        let git = Git::new(folder, TIME_LIMIT);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let unsigned = ["-c", "commit.gpgsign=false"];
        let arguments = [&who[..], &unsigned, arguments].concat();
        assert!(git.output(&arguments).unwrap().is_some(), "{arguments:?}");
    }

    #[test]
    fn a_push_that_does_not_end_is_stopped_with_all_that_it_started() {
        let top = tempfile::tempdir().unwrap();
        let [work, there] = ["work", "there.git"].map(|name| top.path().join(name));
        let address = there.to_str().unwrap();
        git(top.path(), &["init", "-q", "--bare", address]);
        git(top.path(), &["init", "-q", work.to_str().unwrap()]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let hook = work.join(".git/hooks/pre-push");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        // The second shell is what a test that a hook runs is to `git push`.
        let left = top.path().join("left");
        let script = format!("#!/bin/sh\nsh -c 'sleep 4; touch \"{}\"'\n", left.display());
        fs::write(&hook, script).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let checked = check(&work, "HEAD", address).unwrap();
        let error = checked.send_within(Duration::from_secs(1)).unwrap_err();
        assert_eq!(error.code(), "git_push_unknown");
        assert!(!error.retryable());
        let message = error.to_string();
        assert!(message.contains("stopped after 1 seconds"), "{message}");
        assert!(message.contains("not known"), "{message}");
        assert!(!message.contains("nothing was pushed"), "{message}");
        thread::sleep(Duration::from_secs(5));
        assert!(!left.exists(), "the hook went on");
        let there = Git::new(&there, TIME_LIMIT);
        let refs = there.answer(&["--git-dir", ".", "for-each-ref"]);
        assert!(refs.unwrap().is_empty());
    }
}
