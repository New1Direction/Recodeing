//! The push of a remote agent that a person approved, made on the computer that `orbd` runs on.
//!
//! What it would send is looked at for credentials first ([`recode_tape::outgoing`], with its limits). That
//! is after the approval, so a person can approve a push that is refused then.
//!
//! A push that broke off may have arrived all the same, so the remote is asked then.
//!
//! # Limits
//!
//! - The remote is asked for the newest commit of the branch. If somebody pushed another one on top in the
//!   meantime, the approved one counts as not there.
//! - A push that the remote still works on after the connection broke counts as failed.
//! - When the remote cannot be asked, a person has to say what became of the push, even if it failed for the
//!   same reason, such as a login that is missing. So it is after a restart without a network, too.

use crate::util::sha256_file;
use anyhow::{Context, Result, bail};
use recode_tape::checkout::git_command;
use recode_tape::outgoing::{self, OutgoingError};
use serde_json::Value;
use std::path::Path;

const PUSHED: &str = "refs/orbd/push";

/// What is kept as the result of something that a person wants to have again, until it is tried.
pub(crate) const ASKED_AGAIN: &str = "a person asked for it again";

/// What became of something that a person approved, with what to tell about it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It happened.
    Done(String),
    /// It did not happen, and it will not.
    Failed(String),
    /// Nobody can say. A person has to look.
    Unknown(String),
}

impl Outcome {
    /// What was `found` out about something that may have happened. Nobody can say if that failed.
    pub(crate) fn of(found: Result<Self>) -> Self {
        found.unwrap_or_else(|why| Self::Unknown(format!("nobody can be asked: {why:#}")))
    }
}

/// Pushes the commit that `approved` names from its bundle, by way of a repository in `run_dir`.
pub(crate) fn send(run_dir: &Path, approved: &Value) -> Result<Outcome> {
    let named = |name: &'static str| approved[name].as_str().context(name);
    let mirror = run_dir.join("push.git");
    let shown = mirror.to_string_lossy();
    if !mirror.exists() {
        git(&["init", "-q", "--bare", &shown])?;
    }
    name_itself(&mirror)?;
    let bundle = named("bundle")?;
    if sha256_file(Path::new(bundle))? != named("bundle_sha256")? {
        bail!("push bundle changed after approval");
    }
    let fetched = format!("+{PUSHED}:{PUSHED}");
    git(&["-C", &shown, "fetch", "-q", bundle, &fetched])?;
    let commit = named("commit")?;
    if git(&["-C", &shown, "rev-parse", PUSHED])? != commit {
        bail!("bundle does not contain the approved commit");
    }
    let (remote, branch) = (named("remote")?, named("branch")?);
    let sent =
        outgoing::check_as(&mirror, commit, branch, remote).and_then(|checked| checked.send());
    let done = format!("pushed {commit} to {remote} {branch}");
    Ok(match sent {
        Ok(()) => Outcome::Done(done),
        Err(error @ (OutgoingError::Failed(_) | OutgoingError::Unknown(_))) => {
            let is_unknown = matches!(error, OutgoingError::Unknown(_));
            let now = look(run_dir, approved);
            broken_off(now, &done, &error.to_string(), is_unknown)
        }
        Err(refused) => Outcome::Failed(told(&refused)),
    })
}

/// Git uses a bare repository only where something names it ([`git_command`]), as this file in the one of a push does.
fn name_itself(mirror: &Path) -> Result<()> {
    let name = mirror.join(".git");
    std::fs::write(&name, "gitdir: .\n").with_context(|| name.display().to_string())
}

/// What became of a push that `error` ended, by what the remote says now.
fn broken_off(now: Result<Outcome>, done: &str, error: &str, is_unknown: bool) -> Outcome {
    match now {
        Ok(Outcome::Done(_)) => {
            Outcome::Done(format!("{done}. The remote has it, although {error}"))
        }
        Ok(_) if is_unknown => {
            Outcome::Unknown(format!("{error}. The remote does not have it yet"))
        }
        Ok(_) => Outcome::Failed(error.to_string()),
        Err(why) => Outcome::Unknown(format!("{error}. The remote cannot be asked: {why:#}")),
    }
}

/// Asks the remote whether the newest commit of the branch is the one that `approved` names.
pub(crate) fn look(run_dir: &Path, approved: &Value) -> Result<Outcome> {
    let named = |name: &'static str| approved[name].as_str().context(name);
    let (remote, branch, commit) = (named("remote")?, named("branch")?, named("commit")?);
    let mirror = run_dir.join("push.git");
    // `orbd` can have ended before it made one.
    let folder = if mirror.exists() {
        name_itself(&mirror)?;
        &mirror
    } else {
        run_dir
    };
    // Nobody may be there to answer a question of Git, and the agent waits for this.
    let newest = outgoing::newest_at(folder, remote, branch)?;
    Ok(if newest.as_deref() == Some(commit) {
        Outcome::Done(format!("remote {branch} already at {commit}"))
    } else {
        Outcome::Failed(format!("remote {branch} is not at {commit}"))
    })
}

/// For the agent, which cannot push in another way.
fn told(refused: &OutgoingError) -> String {
    let why = refused.reason();
    match refused {
        OutgoingError::Credential { .. } => format!(
            "nothing was pushed, because {why}. What an earlier commit had is sent too, even if a later one removed it"
        ),
        _ => format!("nothing was pushed, because {why}"),
    }
}

pub(crate) fn git(args: &[&str]) -> Result<String> {
    let o = git_command().args(args).output()?;
    if !o.status.success() {
        let said = String::from_utf8_lossy(&o.stderr);
        bail!("git {}: {}", args.join(" "), said.trim());
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A project of an agent, the place it is pushed to, and the folder of the run.
    struct Fixture {
        top: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let fixture = Self {
                top: tempfile::tempdir().unwrap(),
            };
            git(&["init", "-q", "--bare", &fixture.path("remote.git")]).unwrap();
            git(&["init", "-q", &fixture.path("work")]).unwrap();
            std::fs::create_dir(fixture.path("run")).unwrap();
            fixture
        }

        fn path(&self, name: &str) -> String {
            self.top.path().join(name).display().to_string()
        }

        fn work(&self, args: &[&str]) -> String {
            let work = self.path("work");
            let person = ["-c", "user.name=t", "-c", "user.email=t@t"];
            git(&[&["-C", work.as_str()], &person[..], args].concat()).unwrap()
        }

        fn commit(&self, text: &str) {
            std::fs::write(self.path("work/settings.txt"), text).unwrap();
            self.work(&["add", "."]);
            self.work(&["commit", "-q", "-m", "work"]);
        }

        /// What the person approves: the newest commit, as the agent's workspace hands it over.
        fn approved(&self) -> Value {
            let bundle = self.path("push.bundle");
            self.work(&["update-ref", PUSHED, "HEAD"]);
            self.work(&["bundle", "create", "-q", &bundle, PUSHED]);
            json!({
                "remote": self.path("remote.git"), "branch": "agent/one",
                "commit": self.work(&["rev-parse", "HEAD"]),
                "bundle_sha256": sha256_file(Path::new(&bundle)).unwrap(), "bundle": bundle,
            })
        }

        fn send(&self) -> Outcome {
            send(Path::new(&self.path("run")), &self.approved()).unwrap()
        }

        /// Runs `script` at this moment of a push, in the repository `place`.
        fn hook(&self, place: &str, moment: &str, script: &str) {
            use std::os::unix::fs::PermissionsExt;
            let hooks = self.top.path().join(place).join("hooks");
            std::fs::create_dir_all(&hooks).unwrap();
            let hook = hooks.join(moment);
            std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn at_the_remote(&self) -> String {
            let remote = self.path("remote.git");
            git(&[
                "--git-dir",
                &remote,
                "for-each-ref",
                "--format=%(refname) %(objectname)",
            ])
            .unwrap()
        }
    }

    #[test]
    fn an_approved_push_gets_there_and_so_does_the_next_one() {
        let fixture = Fixture::new();
        for text in ["one", "two"] {
            fixture.commit(text);
            let outcome = fixture.send();
            assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
            let newest = fixture.work(&["rev-parse", "HEAD"]);
            let expected = format!("refs/heads/agent/one {newest}");
            assert_eq!(fixture.at_the_remote(), expected);
        }
    }

    #[test]
    fn a_push_with_a_key_that_a_later_commit_took_out_is_refused() {
        let fixture = Fixture::new();
        let key = format!("ghp_{}", "aB3dE5fG7h".repeat(4).split_at(36).0);
        fixture.commit(&format!("token = {key}"));
        fixture.commit("token = none");
        let Outcome::Failed(said) = fixture.send() else {
            panic!("a push with a key was not refused");
        };
        assert!(said.contains("settings.txt"), "{said}");
        assert!(!said.contains(&key), "the refusal has the key");
        assert_eq!(fixture.at_the_remote(), "");
    }

    #[test]
    fn a_push_that_git_refuses_is_told_in_the_words_of_git() {
        let fixture = Fixture::new();
        fixture.commit("one");
        assert!(matches!(fixture.send(), Outcome::Done(_)));
        // Another history, which would take the place of what is there.
        fixture.work(&["checkout", "-q", "--orphan", "other"]);
        fixture.commit("two");
        let outcome = fixture.send();
        let is_told = matches!(&outcome, Outcome::Failed(said) if said.contains("rejected"));
        assert!(is_told, "{outcome:?}");
    }

    /// The side that takes the push dies when the commit is there and before it says so.
    #[test]
    fn a_push_that_arrived_is_done_even_if_git_says_that_it_failed() {
        let fixture = Fixture::new();
        fixture.commit("one");
        fixture.hook("remote.git", "post-update", "kill -9 $PPID");
        let outcome = fixture.send();
        let newest = fixture.work(&["rev-parse", "HEAD"]);
        let expected = format!("refs/heads/agent/one {newest}");
        assert_eq!(fixture.at_the_remote(), expected);
        assert!(matches!(outcome, Outcome::Done(_)), "{outcome:?}");
    }

    #[test]
    fn a_push_that_the_remote_did_not_take_has_failed() {
        let fixture = Fixture::new();
        fixture.commit("one");
        fixture.hook(
            "remote.git",
            "pre-receive",
            "echo no such thing >&2; exit 1",
        );
        let outcome = fixture.send();
        let is_told = matches!(&outcome, Outcome::Failed(said) if said.contains("no such thing"));
        assert!(is_told, "{outcome:?}");
    }

    /// A place that takes a connection and never says a word, as one that waits for a login does.
    #[test]
    fn a_remote_that_does_not_answer_is_not_waited_for_without_end() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/work.git", silent.local_addr().unwrap());
        let approved = json!({ "remote": address, "branch": "agent/one", "commit": "0" });
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(look(Path::new("."), &approved).is_err()));
        let is_error = told.recv_timeout(std::time::Duration::from_secs(60));
        assert!(is_error.expect("still waiting after a minute"));
    }

    /// The settings of the repository that a push was made from can send it to another address.
    #[test]
    fn a_remote_is_asked_with_the_settings_of_the_push() {
        let fixture = Fixture::new();
        fixture.commit("one");
        assert!(matches!(fixture.send(), Outcome::Done(_)));
        let commit = fixture.work(&["rev-parse", "HEAD"]);
        let approved = json!({ "remote": "short:", "branch": "agent/one", "commit": commit });
        let run = fixture.path("run");
        let now = || look(Path::new(&run), &approved);
        assert!(now().is_err());
        let rule = format!("url.{}.pushInsteadOf", fixture.path("remote.git"));
        git(&[
            "-C",
            &fixture.path("run/push.git"),
            "config",
            &rule,
            "short:",
        ])
        .unwrap();
        assert!(matches!(now().unwrap(), Outcome::Done(_)));
    }

    #[test]
    fn a_push_is_unknown_when_nobody_can_say_whether_it_arrived() {
        // It was stopped on its way, and the remote does not have the commit yet.
        let fixture = Fixture::new();
        fixture.commit("one");
        assert!(matches!(fixture.send(), Outcome::Done(_)));
        fixture.commit("two");
        fixture.hook("run/push.git", "pre-push", "kill -9 $PPID");
        let outcome = fixture.send();
        assert!(matches!(outcome, Outcome::Unknown(_)), "{outcome:?}");

        // It broke off, and the remote cannot be asked any more.
        let fixture = Fixture::new();
        fixture.commit("one");
        let away = "cd ..; mv remote.git away.git; kill -9 $PPID";
        fixture.hook("remote.git", "post-update", away);
        let outcome = fixture.send();
        assert!(matches!(outcome, Outcome::Unknown(_)), "{outcome:?}");
    }
}
