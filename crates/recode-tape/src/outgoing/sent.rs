//! What the repository that a push goes to has already.
//!
//! Every address that a push goes to is asked (`git ls-remote`), with the same settings and credentials as
//! the push that follows. The commits that it names and that are here are there too. If it also names newer
//! ones, that are not here, it is asked which of ours it has (`git fetch --negotiate-only`): nothing is
//! fetched for that. This runs what the project names (`core.sshCommand`), so only [`Git::sent`], for a push,
//! does it.
//!
//! `refs/remotes/NAME` decides nothing about a push. Git does not note which address those branches came
//! from, so after `git remote set-url` they are the old one's, and `git svn` can keep its own there. A look,
//! which asks nobody, takes them ([`Git::seen`]).

use super::git::{Git, not_checked};
use super::push::BRANCHES;
use super::{MAX_ERROR_CHARS, MAX_NAME_CHARS, OutgoingError, shown};
use std::env;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// A repository that has not answered by then, to one question or to both, counts as one that cannot be
/// asked. It gets no more than this part of the time either, so that enough is left to look at everything.
const ASK_LIMIT: Duration = Duration::from_secs(20);
const ASK_PART: u32 = 6;
const SSH_WITHOUT_QUESTIONS: &str = "-o BatchMode=yes -o ConnectTimeout=10";
const NO_QUESTIONS: [&str; 2] = ["-c", "credential.interactive=false"];

/// What one repository has, as far as is known here.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Sent {
    /// The commits that `git rev-list` calls so: the branches as Git last saw them. For a look only.
    Branches(String),
    /// These commits and tags, which are here too, and what they are made of. If it can have more of what is
    /// here, there is a reason, as in [`Self::Nothing`].
    Commits(Vec<String>, Option<String>),
    /// Nothing. The text ends a sentence that starts with the name of the repository, unless it is no news.
    Nothing(Option<String>),
}

impl Sent {
    /// What a `git rev-list` is given to list these commits: arguments, and lines to read.
    pub(super) fn listed(&self) -> (Vec<&str>, String) {
        match self {
            Self::Branches(name) => (vec![name], String::new()),
            Self::Commits(ids, _) => (vec!["--stdin"], in_lines(ids, "")),
            Self::Nothing(_) => (Vec::new(), String::new()),
        }
    }

    /// [`Self::listed`], to leave these commits out.
    pub(super) fn left_out(&self) -> (Vec<&str>, String) {
        match self {
            Self::Branches(name) => (vec!["--not", name], String::new()),
            Self::Commits(ids, _) => (vec!["--stdin"], in_lines(ids, "^")),
            Self::Nothing(_) => (Vec::new(), String::new()),
        }
    }

    /// Why something that `place` has already can count as new, if that is news. `all` says what counts when
    /// it has nothing of what is here.
    pub(super) fn doubt(&self, place: &str, all: &str) -> Option<String> {
        let (what, why) = match self {
            Self::Nothing(Some(why)) => (all, why),
            Self::Commits(_, Some(why)) => ("Something that it has already can be among this", why),
            _ => return None,
        };
        let place = shown(place, MAX_NAME_CHARS);
        Some(format!(
            "{what}, because the place that `{place}` is pushed to {why}"
        ))
    }

    fn unasked(why: &str) -> Self {
        let why = shown(why, MAX_ERROR_CHARS);
        Self::Nothing(Some(format!("could not be asked what it has ({why})")))
    }
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn in_lines(ids: &[String], before: &str) -> String {
    ids.iter().map(|id| format!("{before}{id}\n")).collect()
}

impl Git<'_> {
    /// What `remote` had when Git last saw it. Nobody is asked, and if those branches are from another
    /// address, that is not noticed: this is for a look that decides nothing about a push.
    pub(super) fn seen(&self, remote: &str) -> Result<Sent, OutgoingError> {
        let settings = self.settings(r"^(remote|svn-remote)\.")?;
        Ok(if self.has_branches_of(remote, &settings)? {
            Sent::Branches(format!("--remotes={remote}"))
        } else {
            Sent::Nothing(None)
        })
    }

    /// Whether there are branches in `refs/remotes/REMOTE` that a fetch from `remote` puts there, and nothing
    /// else does.
    fn has_branches_of(
        &self,
        remote: &str,
        settings: &[(String, String)],
    ) -> Result<bool, OutgoingError> {
        let fetch = format!("remote.{remote}.fetch");
        let (own, others): (Vec<_>, Vec<_>) = settings.iter().partition(|(name, _)| *name == fetch);
        if !own.iter().any(|(_, rule)| fills_branches_of(remote, rule))
            || others.iter().any(|(name, value)| {
                name.starts_with(&format!("remote.{remote}/")) || fills_branches_of(remote, value)
            })
            || remote.contains(['*', '?', '[', '\\'])
        {
            return Ok(false);
        }
        let branches = format!("refs/remotes/{remote}/");
        let first = self.answer(&["for-each-ref", "--count=1", &branches])?;
        Ok(!first.is_empty())
    }

    /// What each repository has that a push of `ids` to `remote` goes to. `remote` is a name or an address.
    pub(super) fn sent(&self, remote: &str, ids: &[String]) -> Result<Vec<Sent>, OutgoingError> {
        let question = ["remote", "get-url", "--all", "--push", "--", remote];
        let mut pushed = self.lines(&question)?.unwrap_or_default();
        pushed.sort_unstable();
        pushed.dedup();
        if pushed.is_empty() {
            return Ok(vec![self.ask_unnamed(remote, ids)?]);
        }

        let settings = self.settings(r"^remote\.")?;
        let is_own = |name: &str| *name == format!("remote.{remote}.vcs");
        if settings.iter().any(|(name, _)| is_own(name)) {
            // A push starts that helper, and with an address Git would start another one.
            let why = "it is reached through a helper of its own";
            return Ok(vec![Sent::unasked(why)]);
        }
        let sent = pushed.iter().map(|address| {
            // The longest rule wins, so with this one the address stays as it is.
            let rule = format!("url.{address}.insteadOf={address}");
            // With a `=` in it Git would read another rule.
            let rule = ["-c", rule.as_str()];
            let rule = if address.contains('=') {
                &[]
            } else {
                &rule[..]
            };
            self.ask(rule, address, address, ids)
        });
        sent.collect()
    }

    /// [`Self::ask`], for a push to an address that no remote is configured for.
    fn ask_unnamed(&self, address: &str, ids: &[String]) -> Result<Sent, OutgoingError> {
        let rules = self.settings(r"^url\..*\.pushinsteadof$")?;
        if rules.iter().any(|(_, start)| address.starts_with(start)) {
            return Ok(Sent::unasked("its address is another one for a push"));
        }
        let Some(goes_to) = self.lines(&["ls-remote", "--get-url", "--", address])? else {
            return Ok(Sent::unasked("Git does not know its address"));
        };
        self.ask(&[], address, &goes_to.concat(), ids)
    }

    /// Ask the repository at `address` what it has of `ids` and what is before them. Only the one at `goes_to`
    /// is asked: `address` can also be the name of a remote, or be rewritten once more.
    fn ask(
        &self,
        rule: &[&str],
        address: &str,
        goes_to: &str,
        ids: &[String],
    ) -> Result<Sent, OutgoingError> {
        let asking = Git::new(self.folder, ASK_LIMIT.min(self.left()? / ASK_PART));
        let answer = asking.heads_and_tags(rule, address, goes_to);
        // The time for everything can be up now, and then this is no answer either.
        self.left()?;
        let listed = match answer {
            Ok(listed) => listed,
            Err(OutgoingError::NotChecked(why)) => return Ok(Sent::unasked(&why)),
            Err(OutgoingError::TooLong(seconds)) => {
                let why = format!("no answer within {seconds} seconds");
                return Ok(Sent::unasked(&why));
            }
            Err(error) => return Err(error),
        };
        let listed = String::from_utf8_lossy(&listed);
        let there = listed.lines().filter_map(|line| line.split('\t').next());
        let there: Vec<_> = there.filter(|id| is_id(id)).map(str::to_owned).collect();
        let mut known = self.known(&there)?;
        let mut doubt = None;
        if known.len() < there.len() {
            match asking.in_common(rule, address, ids) {
                Some(common) => known.extend(self.known(&common)?),
                None => {
                    let why = "has newer commits that are not here, and could not say which of those that are here it has. `git fetch` brings them";
                    doubt = Some(why.to_owned());
                }
            }
            self.left()?;
        }
        if known.is_empty() {
            let why = doubt.unwrap_or_else(|| "has none of the commits that are here".to_owned());
            return Ok(Sent::Nothing(Some(why)));
        }
        Ok(Sent::Commits(known, doubt))
    }

    /// Those of `ids` that are a commit or a tag here.
    fn known(&self, ids: &[String]) -> Result<Vec<String>, OutgoingError> {
        let known = self.command(&["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
        let known = self.run(known, in_lines(ids, ""))?;
        let known = known.map_err(|end| not_checked(&end.said))?;
        let known = String::from_utf8_lossy(&known);
        let known = known.lines().filter_map(|line| {
            let (id, kind) = line.split_once(' ')?;
            ["commit", "tag"].contains(&kind).then(|| id.to_owned())
        });
        Ok(known.collect())
    }

    /// The last commits up to `ids` that the repository at `address` has as well, by its own word. `None` if
    /// it cannot say so: that needs Git 2.32 on both sides, and the second version of its protocol.
    fn in_common(&self, rule: &[&str], address: &str, ids: &[String]) -> Option<Vec<String>> {
        // Others leave commits out, or say nothing at all.
        let all = ["-c", "fetch.negotiationAlgorithm=consecutive"];
        let asked = ["fetch", "--negotiate-only", "--recurse-submodules=no"];
        let tips = ids.iter().map(|id| format!("--negotiation-tip={id}"));
        let tips: Vec<_> = tips.collect();
        let tips: Vec<_> = tips.iter().map(String::as_str).collect();
        let asked = [rule, &NO_QUESTIONS, &all, &asked, &tips, &["--", address]];
        let command = self.unattended(&asked.concat()).ok()?;
        // Whatever went wrong, it did not say it, and then what is there counts as new.
        let answer = self.run_with_others(command).ok()?.ok()?;
        let common = String::from_utf8_lossy(&answer);
        let common = common.lines().filter(|line| is_id(line));
        Some(common.map(str::to_owned).collect())
    }

    fn heads_and_tags(
        &self,
        rule: &[&str],
        address: &str,
        goes_to: &str,
    ) -> Result<Vec<u8>, OutgoingError> {
        let asked = [rule, &["ls-remote", "--get-url", "--", address]].concat();
        if self.lines(&asked)?.unwrap_or_default().concat() != goes_to {
            return Err(not_checked("Git would ask another address"));
        }
        let asked = ["ls-remote", "--heads", "--tags", "--", address];
        let command = self.unattended(&[rule, &NO_QUESTIONS, &asked].concat())?;
        let answer = self.run_with_others(command)?;
        answer.map_err(|end| match end.said.as_str() {
            "" => not_checked("Git did not say why"),
            said => not_checked(said),
        })
    }

    /// Where Git pushes when it is told `address`, if that is another place than the one it reads from.
    fn moved_for_a_push(&self, address: &str) -> Result<Option<String>, OutgoingError> {
        let rules = self.settings(r"^url\..*\.pushinsteadof$")?;
        let matching = rules.iter().rev().filter_map(|(name, start)| {
            let to = name.strip_prefix("url.")?.strip_suffix(".pushinsteadof")?;
            let rest = address.strip_prefix(start.as_str())?;
            Some((start.len(), format!("{to}{rest}")))
        });
        // The longest rule wins, and of two the first.
        let longest = matching.max_by_key(|(length, _)| *length);
        Ok(longest.map(|(_, place)| place))
    }

    fn newest_at(&self, address: &str, name: &str) -> Result<Option<String>, OutgoingError> {
        let moved = self.moved_for_a_push(address)?;
        // Without this rule Git could read from yet another place. With a `=` in it Git would read another rule.
        let named = moved.iter().filter(|to| !to.contains('='));
        let rule = named.map(|to| format!("url.{to}.insteadOf={to}"));
        let rule: Vec<_> = rule.collect();
        let rule = rule.iter().flat_map(|rule| ["-c", rule.as_str()]);
        let address = moved.as_deref().unwrap_or(address);
        let asked: Vec<_> = rule.chain(["ls-remote", "--", address, name]).collect();
        // As the push: a program that gives it the login gives it here too.
        let mut command = self.command(&asked);
        self.without_terminal(&mut command)?;
        let answer = self.run_with_others(command)?;
        let listed = answer.map_err(|end| not_checked(&end.said))?;
        let listed = String::from_utf8_lossy(&listed);
        // Git also lists names that only end like this one.
        let mut listed = listed.lines().filter_map(|line| line.split_once('\t'));
        let found = listed.find(|(id, of)| *of == name && is_id(id));
        Ok(found.map(|(id, _)| id.to_owned()))
    }

    /// A command that reaches a remote. Saved credentials are used, as the push does. Whatever would ask a
    /// person fails instead.
    pub(super) fn unattended(&self, arguments: &[&str]) -> Result<Command, OutgoingError> {
        let mut command = self.command(arguments);
        command
            .env("GIT_ASKPASS", "")
            .env("GCM_INTERACTIVE", "never");
        self.without_terminal(&mut command)?;
        Ok(command)
    }

    /// `command` asks nothing in a terminal, where nobody may be. A window of a credential helper can open.
    pub(super) fn without_terminal(&self, command: &mut Command) -> Result<(), OutgoingError> {
        command.env("GIT_TERMINAL_PROMPT", "0");
        if let Some(ssh) = self.ssh()? {
            command.env("GIT_SSH_COMMAND", ssh);
        }
        Ok(())
    }

    /// The `ssh` that a push starts, told to ask nothing. A program of another name may not know how, and
    /// is started as it is.
    fn ssh(&self) -> Result<Option<String>, OutgoingError> {
        let set = env::var("GIT_SSH_COMMAND").ok();
        let ssh = match set {
            Some(ssh) => ssh,
            None => match self.answer(&["config", "--get", "core.sshCommand"])?.pop() {
                Some(ssh) => ssh,
                None if env::var_os("GIT_SSH").is_some() => return Ok(None),
                None => "ssh".to_owned(),
            },
        };
        Ok(without_questions(&ssh))
    }

    /// The settings whose name matches `pattern`, each with its value.
    pub(super) fn settings(&self, pattern: &str) -> Result<Vec<(String, String)>, OutgoingError> {
        let settings = self.command(&["config", "-z", "--get-regexp", pattern]);
        let settings = match self.run(settings, String::new())? {
            Ok(settings) => settings,
            // There is none.
            Err(end) if end.code == Some(1) => Vec::new(),
            Err(end) => return Err(not_checked(&end.said)),
        };
        let settings = settings.split(|byte| *byte == 0);
        let settings = settings
            .filter(|setting| !setting.is_empty())
            .map(|setting| {
                let setting = String::from_utf8_lossy(setting);
                let (name, value) = setting.split_once('\n').unwrap_or((&setting, ""));
                (name.to_owned(), value.to_owned())
            });
        Ok(settings.collect())
    }
}

/// The commit that `branch` is at now in the repository at the address `remote`, or `None` if there is no such
/// branch. It is asked as a push asks, with the same login and without a question in a terminal, and for no
/// longer than [`ASK_LIMIT`]. Git's settings are those of `folder`, which need not be a repository.
pub fn newest_at(
    folder: &Path,
    remote: &str,
    branch: &str,
) -> Result<Option<String>, OutgoingError> {
    Git::new(folder, ASK_LIMIT).newest_at(remote, &format!("{BRANCHES}{branch}"))
}

fn without_questions(ssh: &str) -> Option<String> {
    let program = ssh.split_whitespace().next()?.trim_matches(['"', '\'']);
    let program = Path::new(program).file_stem()?;
    (program == "ssh").then(|| format!("{ssh} {SSH_WITHOUT_QUESTIONS}"))
}

/// Whether the setting `value`, such as `+refs/heads/*:refs/remotes/origin/*`, puts something among the
/// branches of `remote`.
fn fills_branches_of(remote: &str, value: &str) -> bool {
    let to = value.split_once(':').map_or("", |(_, to)| to);
    let (start, is_open) = to
        .split_once('*')
        .map_or((to, false), |(start, _)| (start, true));
    let branches = format!("refs/remotes/{remote}/");
    start.starts_with(&branches) || (is_open && branches.starts_with(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_place_that_does_not_answer_is_not_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_secs(12));
        let silent = ["config", "core.sshCommand", "sleep 30;"];
        for command in [
            &["init", "-q"][..],
            &silent,
            &["config", "ssh.variant", "simple"],
        ] {
            assert!(git.output(command).unwrap().is_some(), "{command:?}");
        }
        let sent = git.sent("ssh://host.invalid/repository", &[]).unwrap();
        let [Sent::Nothing(Some(why))] = sent.as_slice() else {
            panic!("{sent:?}");
        };
        assert!(why.contains("could not be asked"), "{why}");
        assert!(why.contains("no answer within"), "{why}");
        assert!(git.left().unwrap() > Duration::from_secs(5));
    }

    #[test]
    fn a_branch_is_found_by_its_whole_name() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_secs(20));
        let said = |arguments: &[&str]| git.answer(arguments).unwrap().concat();
        said(&["init", "-q", "there"]);
        let person = ["-C", "there", "-c", "user.name=t", "-c", "user.email=t@t"];
        said(&[&person[..], &["commit", "-q", "--allow-empty", "-m", "one"]].concat());
        let commit = said(&["-C", "there", "rev-parse", "HEAD"]);
        for name in ["refs/heads/agent/one", "refs/other/refs/heads/two"] {
            said(&["-C", "there", "update-ref", name, "HEAD"]);
        }
        let there = |branch| newest_at(folder.path(), "there", branch).unwrap();
        assert_eq!(there("agent/one"), Some(commit));
        assert_eq!((there("one"), there("two")), (None, None));
        let gone = newest_at(folder.path(), "nowhere", "one").unwrap_err();
        assert_eq!(recode_core::Coded::code(&gone), "outgoing_not_checked");
    }

    /// Many read from an `https` address and push to the same place over `ssh`.
    #[test]
    fn a_remote_is_asked_where_a_push_goes() {
        let folder = tempfile::tempdir().unwrap();
        let git = Git::new(folder.path(), Duration::from_secs(20));
        let said = |arguments: &[&str]| git.answer(arguments).unwrap().concat();
        said(&["init", "-q"]);
        let person = [
            "-C",
            "pushed/one",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
        ];
        for name in ["read/one", "pushed/one", "other/one"] {
            said(&["init", "-q", name]);
        }
        said(&[&person[..], &["commit", "-q", "--allow-empty", "-m", "one"]].concat());
        said(&["-C", "pushed/one", "branch", "new"]);
        for (to, from) in [("other/", "re"), ("pushed/", "read/")] {
            said(&["config", &format!("url.{to}.pushInsteadOf"), from]);
        }
        // For what is read. A push does not follow it any more.
        said(&["config", "url.other/.insteadOf", "pushed/"]);

        let commit = said(&["-C", "pushed/one", "rev-parse", "HEAD"]);
        let there = |address| newest_at(folder.path(), address, "new").unwrap();
        assert_eq!(there("read/one"), Some(commit.clone()));
        // Git takes no rule with a `=` in its name on a command line.
        said(&["config", "url.pushed/one.pushInsteadOf", "a=b"]);
        said(&["config", "url.pushed/=/../one.pushInsteadOf", "c"]);
        said(&["config", "--unset", "url.other/.insteadOf"]);
        std::fs::create_dir(folder.path().join("pushed/=")).unwrap();
        assert_eq!(
            (there("a=b"), there("c")),
            (Some(commit.clone()), Some(commit))
        );
    }

    /// A repository behind a password, as Git reads one from a server that knows nothing of Git.
    fn behind_a_password(commit: String) -> String {
        use std::io::{BufRead as _, BufReader, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/there", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let asked: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
                let has_login = asked
                    .iter()
                    .any(|line| line.starts_with("Authorization: Basic"));
                let (status, body) = match asked.first() {
                    _ if !has_login => ("401 No", String::new()),
                    Some(first) if first.contains("/HEAD") => {
                        ("200 OK", "ref: refs/heads/one\n".into())
                    }
                    _ => ("200 OK", format!("{commit}\trefs/heads/one\n")),
                };
                let length = body.len();
                let head = "WWW-Authenticate: Basic realm=\"there\"\r\nConnection: close";
                let answer = format!(
                    "HTTP/1.1 {status}\r\n{head}\r\nContent-Length: {length}\r\n\r\n{body}"
                );
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        address
    }

    /// A push takes the login from the program that `core.askPass` names, so the question after it has to.
    #[cfg(unix)]
    #[test]
    fn a_remote_is_asked_with_the_login_that_a_push_uses() {
        use std::os::unix::fs::PermissionsExt as _;
        if env::var_os("GIT_ASKPASS").is_some() {
            // The terminal of an editor names a program of its own, which goes before the setting.
            let mut again = Command::new(env::current_exe().unwrap());
            again.arg("a_remote_is_asked_with_the_login_that_a_push_uses");
            assert!(again.env_remove("GIT_ASKPASS").status().unwrap().success());
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("login");
        std::fs::write(&program, "#!/bin/sh\necho secret\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let git = Git::new(folder.path(), Duration::from_secs(20));
        git.answer(&["init", "-q"]).unwrap();
        let program = program.to_string_lossy();
        git.answer(&["config", "core.askPass", &program]).unwrap();
        // The person's own helpers are not asked.
        git.answer(&["config", "credential.helper", ""]).unwrap();

        let commit = "1".repeat(40);
        let there = newest_at(folder.path(), &behind_a_password(commit.clone()), "one");
        assert_eq!(there.unwrap(), Some(commit));
    }

    #[test]
    fn only_ssh_itself_is_told_to_ask_nothing() {
        let told = |ssh: &str| without_questions(ssh).unwrap_or_default();
        for ssh in ["ssh", "/usr/bin/ssh -i key", "\"ssh\" -p 22"] {
            assert_eq!(
                told(ssh),
                format!("{ssh} -o BatchMode=yes -o ConnectTimeout=10")
            );
        }
        for other in ["plink -batch", "my-ssh", "", "sh -c ssh"] {
            assert_eq!(told(other), "", "{other}");
        }
    }
}
