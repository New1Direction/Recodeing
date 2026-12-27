//! A push sends the commit that was looked at and nothing else, asks nobody anything, and says what became
//! of it.
#![cfg(unix)]

mod outgoing_repo;

use outgoing_repo::{Repo, git, setting};
use recode_core::Coded;
use recode_tape::outgoing::{check, check_default};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

fn there(repo: &Repo, name: &str) -> String {
    let format = "--format=%(objectname)";
    git(
        &repo.top.path().join("origin.git"),
        &["for-each-ref", format, name],
    )
}

/// A repository with another one in its folder `sub`, which has a commit with a key that is nowhere else.
struct WithSubmodule {
    repo: Repo,
    sub: PathBuf,
    its_origin: PathBuf,
}

impl WithSubmodule {
    fn new() -> Self {
        let repo = Repo::new();
        let its_origin = repo.top.path().join("sub.git");
        let source = repo.top.path().join("source");
        let [bare, first] = [&its_origin, &source].map(|path| path.to_str().unwrap());
        repo.git(&["init", "-q", "--bare", "-b", "main", bare]);
        repo.git(&["init", "-q", "-b", "main", first]);
        commit(&source, "one.txt", "one\n");
        git(&source, &["push", "-q", bare, "main"]);
        let allowed = ["-c", "protocol.file.allow=always"];
        let add = ["submodule", "add", "-q", bare, "sub"];
        repo.git(&[&allowed[..], &add].concat());
        repo.commit("with a submodule");
        repo.git(&["push", "-q", "origin", "main"]);
        let sub = repo.work.join("sub");
        commit(&sub, "k.js", &setting());
        repo.commit("a newer one");
        Self {
            repo,
            sub,
            its_origin,
        }
    }

    fn has_key(&self) -> bool {
        git(&self.its_origin, &["ls-tree", "--name-only", "main"]).contains("k.js")
    }
}

fn commit(folder: &Path, name: &str, text: &str) {
    for setting in [
        ["user.name", "t"],
        ["user.email", "t@example.invalid"],
        ["commit.gpgsign", "false"],
    ] {
        git(folder, &["config", setting[0], setting[1]]);
    }
    fs::write(folder.join(name), text).unwrap();
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", "work"]);
}

#[test]
fn a_submodule_that_git_would_push_along_is_named_and_not_pushed() {
    for (name, value) in [
        ("push.recurseSubmodules", "on-demand"),
        ("push.recurseSubmodules", "only"),
        ("push.recurseSubmodules", "check"),
        ("submodule.recurse", "true"),
    ] {
        let with = WithSubmodule::new();
        let repo = &with.repo;
        let before = there(repo, "refs/heads/main");
        repo.git(&["config", name, value]);
        for look in [repo.check(), check_default(&repo.work)] {
            let error = look.unwrap().send().unwrap_err();
            assert_eq!(error.code(), "git_push_failed");
            let message = error.to_string();
            assert!(message.contains("the submodule `sub`"), "{name}: {message}");
        }
        assert_eq!(there(repo, "refs/heads/main"), before);
        assert!(!with.has_key(), "{name}={value}");

        // When it is there, the commit that names it goes out.
        git(&with.sub, &["push", "-q", "origin", "HEAD:main"]);
        repo.check().unwrap().send().unwrap();
        assert_eq!(
            there(repo, "refs/heads/main"),
            repo.git(&["rev-parse", "HEAD"])
        );
    }
}

#[test]
fn a_submodule_is_looked_after_only_where_git_would_do_so() {
    for settings in [
        &[["submodule.recurse", "false"]][..],
        &[["push.recurseSubmodules", "no"]],
        &[
            ["submodule.recurse", "true"],
            ["push.recurseSubmodules", "no"],
        ],
    ] {
        let with = WithSubmodule::new();
        for [name, value] in settings {
            with.repo.git(&["config", name, value]);
        }
        with.repo.check().unwrap().send().unwrap();
        let sent = there(&with.repo, "refs/heads/main");
        assert_eq!(sent, with.repo.git(&["rev-parse", "HEAD"]), "{settings:?}");
        assert!(!with.has_key(), "{settings:?}");
    }
}

#[test]
fn a_tag_that_git_would_push_along_stays() {
    let repo = Repo::new();
    repo.write("work.txt", "work\n");
    repo.commit("work");
    repo.git(&["tag", "-a", "v1", "-m", &setting()]);
    repo.git(&["config", "push.followTags", "true"]);
    repo.check().unwrap().send().unwrap();
    assert_eq!(
        there(&repo, "refs/heads/main"),
        repo.git(&["rev-parse", "HEAD"])
    );
    assert_eq!(there(&repo, "refs/tags"), "");

    // Where Git itself says what a plain push sends, the tag is part of it, and looked at.
    repo.git(&["config", "push.default", "matching"]);
    repo.write("work.txt", "more\n");
    repo.commit("more");
    let refused = check_default(&repo.work).unwrap_err();
    assert_eq!(refused.code(), "outgoing_credential");
    assert!(refused.to_string().contains("tag"), "{refused}");
}

/// A server that wants a login and then lets nobody in. It gives the first line and the login of each request.
fn server() -> (u16, std::sync::mpsc::Receiver<(String, Option<String>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (send, asked) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            let mut login = None;
            for line in lines.map_while(Result::ok) {
                if line.is_empty() {
                    break;
                }
                if let Some(given) = line.strip_prefix("Authorization: ") {
                    login = Some(given.to_owned());
                }
            }
            let answer = match login {
                None => "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"",
                Some(_) => "403 Forbidden",
            };
            let end = "Content-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = write!(stream, "HTTP/1.1 {answer}\r\n{end}");
            if send.send((first, login)).is_err() {
                return;
            }
        }
    });
    (port, asked)
}

#[test]
fn a_saved_login_is_used_and_nobody_is_asked_for_one() {
    let repo = Repo::new();
    let (port, asked) = server();
    let address = format!("http://127.0.0.1:{port}/x.git");
    repo.git(&["config", "remote.origin.url", &address]);
    let push = || {
        let error = repo.check().unwrap().send().unwrap_err();
        assert_eq!(error.code(), "git_push_failed");
        error.to_string()
    };
    // Whatever helper the person who runs this has stays out of it.
    repo.git(&["config", "credential.helper", ""]);
    let message = push();
    assert!(message.contains("terminal prompts disabled"), "{message}");
    assert!(asked.try_iter().all(|(_, login)| login.is_none()));

    let helper = "!f() { echo username=someone; echo password=saved; }; f";
    repo.git(&["config", "--add", "credential.helper", helper]);
    let message = push();
    assert!(message.contains("403"), "{message}");
    assert!(!message.contains("saved"), "{message}");
    let is_push = |line: &str| line.contains("git-receive-pack");
    let logins = asked.try_iter().filter(|(line, _)| is_push(line));
    assert!(logins.filter_map(|(_, login)| login).count() > 0);
}

#[test]
fn a_hook_that_wants_to_ask_is_told_that_it_cannot() {
    let repo = Repo::new();
    let hook = repo.work.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let told = repo.top.path().join("told");
    let script = format!(
        "#!/bin/sh\necho \"$GIT_TERMINAL_PROMPT $GIT_SSH_COMMAND\" > '{}'\n",
        told.display()
    );
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    repo.write("work.txt", "work\n");
    repo.commit("work");
    repo.check().unwrap().send().unwrap();
    let told = fs::read_to_string(told).unwrap();
    assert!(told.starts_with("0 "), "{told}");
    assert!(told.contains("BatchMode=yes"), "{told}");
}

#[test]
fn a_push_is_over_when_git_is_whatever_a_hook_left_running() {
    let repo = Repo::new();
    let hook = repo.work.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    // As a build tool does that keeps a server of its own.
    fs::write(&hook, "#!/bin/sh\nsleep 25 &\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    repo.write("work.txt", "work\n");
    repo.commit("work");
    let checked = repo.check().unwrap();
    let started = Instant::now();
    checked.send().unwrap();
    assert!(started.elapsed() < Duration::from_secs(15));

    fs::write(&hook, "#!/bin/sh\nsleep 25 &\necho no >&2\nexit 1\n").unwrap();
    repo.write("work.txt", "more\n");
    repo.commit("more");
    let checked = repo.check().unwrap();
    let started = Instant::now();
    let error = checked.send().unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(error.code(), "git_push_failed");
    assert!(error.to_string().contains("no "), "{error}");
}

#[test]
fn a_submodule_is_named_from_a_folder_of_the_repository_too() {
    let with = WithSubmodule::new();
    with.repo.write("app/one.txt", "one\n");
    with.repo.commit("a folder");
    with.repo
        .git(&["config", "push.recurseSubmodules", "check"]);
    let checked = check(&with.repo.work.join("app"), "HEAD", "origin").unwrap();
    let message = checked.send().unwrap_err().to_string();
    assert!(message.contains("the submodule `sub`"), "{message}");
}
