//! `recode ci fix --push`: what cannot be committed is said before a model is paid. `gh` is a script here.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

use serde_json::json;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use test_server::{Reply, TestServer};

/// One failed run, whose log says why.
const GH: &str = "#!/bin/sh
case \"$1 $2\" in
  'run view') printf 'test\\tRun\\terror: expected 2, found 1\\n' ;;
esac
";

struct Project {
    top: tempfile::TempDir,
}

impl Project {
    fn new() -> Self {
        let top = tempfile::tempdir().unwrap();
        for folder in ["bin", "home", "project"] {
            fs::create_dir(top.path().join(folder)).unwrap();
        }
        let gh = top.path().join("bin/gh");
        fs::write(&gh, GH).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let project = Self { top };
        project.git(".", &["init", "-q", "-b", "main"]);
        fs::write(project.folder().join("app.js"), "start()\n").unwrap();
        project.git(".", &["add", "-A"]);
        project.git(".", &["commit", "-q", "-m", "first"]);
        project
    }

    fn folder(&self) -> std::path::PathBuf {
        self.top.path().join("project")
    }

    fn git(&self, folder: &str, args: &[&str]) {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let mut git = Command::new("git");
        git.args(who)
            .args(["-c", "commit.gpgsign=false"])
            .args(args);
        let done = git
            .current_dir(self.folder().join(folder))
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}");
    }

    /// Without a key, so that a repair that does begin ends before it reaches a provider.
    fn fix(&self, options: &[&str]) -> Output {
        self.command(options).output().unwrap()
    }

    fn command(&self, options: &[&str]) -> Command {
        let home = self.top.path().join("home");
        let bin = self.top.path().join("bin");
        let search = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut recode = Command::new(env!("CARGO_BIN_EXE_recode"));
        recode.env_clear().env("PATH", search);
        recode
            .env("HOME", &home)
            .env("RECODE_HOME", home.join("recode"));
        recode.args(["ci", "fix", "--run", "7"]).args(options);
        recode.current_dir(self.folder());
        recode
    }
}

fn begins(done: &Output) -> bool {
    String::from_utf8_lossy(&done.stdout).contains("Repairing failed CI run #7")
}

fn start_inside(project: &Path) {
    fs::create_dir(project.join("site")).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.join("site"))
        .status();
    assert!(init.unwrap().success());
    fs::write(project.join("site/page.html"), "work\n").unwrap();
}

#[test]
fn a_repair_that_could_not_be_committed_is_not_begun() {
    let project = Project::new();
    start_inside(&project.folder());
    let done = project.fix(&["--push"]);
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(!done.status.success());
    assert!(said.contains("nothing was repaired"), "{said}");
    assert!(said.contains("`site`"), "{said}");
    assert!(!begins(&done), "{said}");
    // Without `--push` nothing is committed, so nothing is in the way.
    assert!(begins(&project.fix(&[])));
}

#[test]
fn the_worktrees_of_recodeing_do_not_stop_a_repair() {
    let project = Project::new();
    let thread = ".recode/worktrees/one";
    project.git(".", &["worktree", "add", "-q", "-b", "one", thread]);
    let done = project.fix(&["--push"]);
    assert!(begins(&done), "{}", String::from_utf8_lossy(&done.stderr));
}

/// The repair is another program, which a signal to this one does not reach. It would go on to spend and to edit.
#[test]
fn a_repair_does_not_outlive_the_command_that_began_it() {
    let project = Project::new();
    let marks = ["begun", "late"].map(|name| project.top.path().join(name));
    let hook = format!(
        "touch '{}'; sleep 3; touch '{}'",
        marks[0].display(),
        marks[1].display()
    );
    let config = project.top.path().join("home/recode/config");
    fs::create_dir_all(&config).unwrap();
    let hooks = json!([{"event": "UserPromptSubmit", "command": hook}]);
    let settings = json!({"gate": {"hooks": hooks}}).to_string();
    fs::write(config.join("settings.json"), settings).unwrap();
    let mut command = project.command(&["--provider", "anthropic", "--model", "m"]);
    command
        .env("ANTHROPIC_API_KEY", "not-a-real-key")
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let repair = command.spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    while !marks[0].exists() {
        assert!(Instant::now() < until, "the repair did not begin");
        std::thread::sleep(Duration::from_millis(20));
    }
    ask_to_end(&repair);
    let done = repair.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&done.stderr);
    assert_eq!(done.status.code(), Some(143), "{said}");
    std::thread::sleep(Duration::from_millis(3500));
    assert!(!marks[1].exists(), "{said}");
}

fn ask_to_end(program: &std::process::Child) {
    let id = program.id().to_string();
    let sent = Command::new("kill").args(["-TERM", &id]).status();
    assert!(sent.unwrap().success());
}

/// The repair is paid and proved. Asked to end while Git takes its time, `recode` commits nothing any more, and nothing
/// that it leaves behind does.
#[tokio::test]
async fn a_repair_is_not_committed_after_the_end_was_asked_for() {
    let slow_add = "case \"$*\" in *'add -A'*) touch \"$MARK\"; sleep 2 ;; esac";
    for (name, git, hook) in [
        ("add", slow_add, ""),
        ("hook", "", "touch \"$MARK\"; sleep 7"),
    ] {
        let message = json!({"role": "assistant", "content": "Done."});
        let body = json!({"model": "m",
            "choices": [{"index": 0, "finish_reason": "stop", "message": message}]});
        let reply = || Reply::json(200, &body.to_string());
        let server = TestServer::start(vec![reply(), reply()]).await;
        let project = Project::new();
        fs::write(project.folder().join("app.js"), "start(1)\n").unwrap();
        let mark = project.top.path().join("mark");
        let own = |file: &Path, line: &str| {
            fs::write(file, format!("#!/bin/sh\n{line}\n")).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let line = format!("{git}\nexec /usr/bin/git \"$@\"");
        own(&project.top.path().join("bin/git"), &line);
        own(&project.folder().join(".git/hooks/pre-commit"), hook);
        let options = ["--provider", "local", "--model", "m", "--verify", "true"];
        let mut command = project.command(&[&options[..], &["--push"]].concat());
        command
            .env("MARK", &mark)
            .env("RECODE_LOCAL_CHAT_URL", format!("{}/v1", server.url()))
            .envs(
                ["AUTHOR", "COMMITTER"]
                    .map(|who| (format!("GIT_{who}_EMAIL"), "t@example.invalid")),
            )
            .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_NAME"), "t")))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let commits = || {
            let count = Command::new("git")
                .args(["rev-list", "--count", "HEAD"])
                .current_dir(project.folder())
                .output();
            String::from_utf8(count.unwrap().stdout).unwrap()
        };
        let mut repair = command.spawn().unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while !mark.exists() {
            let ended = repair.try_wait().unwrap();
            assert!(ended.is_none() && Instant::now() < until, "{name}: {:?}", {
                repair.wait_with_output()
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ask_to_end(&repair);
        let done = tokio::task::spawn_blocking(move || repair.wait_with_output());
        let done = done.await.unwrap().unwrap();
        let said = String::from_utf8_lossy(&done.stderr);
        assert_eq!(done.status.code(), Some(143), "{name}: {said}");
        assert_eq!(commits(), "1\n", "{name}: {said}");
        tokio::time::sleep(Duration::from_secs(7)).await;
        assert_eq!(commits(), "1\n", "{name}, later: {said}");
    }
}
