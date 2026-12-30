//! One choice of how much the agent may do without asking, for the terminal and the dashboard.
#![cfg(unix)]

#[path = "common/dashboard.rs"]
mod dashboard;

use dashboard::Dashboard;
use serde_json::json;
use std::path::Path;
use std::process::{Command, Output};

/// A home with a project, and a scripted model that writes a file beside the project. That needs an
/// answer unless the agent has full access.
struct Home(tempfile::TempDir);

/// A folder that commands in the sandbox may not write. They may write in `/tmp`.
fn outside_the_sandbox() -> tempfile::TempDir {
    tempfile::tempdir_in("/var/tmp").unwrap()
}

impl Home {
    fn new() -> Self {
        let home = outside_the_sandbox();
        std::fs::create_dir(home.path().join("project")).unwrap();
        let outside = home.path().join("outside.txt");
        let command = format!("echo hello > {}", outside.display());
        let call = json!({"name": "execute_command", "input": {"command": command}});
        let steps = json!([{"tool_calls": [call]}, {"text": "Done-it."}]);
        let script = json!({"format": "recode-mock@v1", "steps": steps});
        std::fs::write(home.path().join("script.json"), script.to_string()).unwrap();
        Self(home)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        let top = self.0.path();
        command.current_dir(top.join("project")).env_clear();
        command.env("PATH", "/usr/bin:/bin").env("HOME", top);
        command.env("RECODE_HOME", top.join("state"));
        command
    }

    fn recode(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn access(&self, args: &[&str]) -> String {
        let done = self.recode(&[&["access"], args].concat());
        assert!(done.status.success(), "{done:?}");
        String::from_utf8(done.stdout).unwrap()
    }

    /// Run the script. Returns whether the agent wrote the file, and what was said beside the output.
    fn writes_outside(&self, args: &[&str]) -> (bool, String) {
        let file = self.0.path().join("outside.txt");
        let _ = std::fs::remove_file(&file);
        let script = self.0.path().join("script.json");
        let run = [args, &["--mock", script.to_str().unwrap(), "-x", "go"]].concat();
        let done = self.recode(&run);
        (file.exists(), String::from_utf8(done.stderr).unwrap())
    }
}

#[test]
fn full_access_is_kept_until_another_level_is_chosen() {
    let home = Home::new();
    let (wrote, said) = home.writes_outside(&[]);
    assert!(!wrote, "{said}");
    assert!(home.access(&[]).contains("else project"));

    assert!(home.access(&["full"]).contains("no sandbox"));
    for _ in 0..2 {
        let (wrote, said) = home.writes_outside(&[]);
        assert!(wrote, "{said}");
        assert!(
            said.contains("command sandbox: off (your settings)"),
            "{said}"
        );
    }
    assert!(home.access(&[]).starts_with("Access: full"));

    home.access(&["project"]);
    let (wrote, said) = home.writes_outside(&[]);
    assert!(!wrote, "{said}");
}

#[test]
fn full_access_for_one_run_is_not_kept() {
    let home = Home::new();
    assert!(home.writes_outside(&["--full-access"]).0);
    assert!(!home.writes_outside(&[]).0);
}

#[test]
fn a_project_cannot_give_itself_full_access() {
    let home = Home::new();
    let file = home.0.path().join("project/.recode/settings.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let full = json!({"gate": {"mode": "free"}, "booth": {"mode": "off"}});
    std::fs::write(file, full.to_string()).unwrap();
    let (wrote, said) = home.writes_outside(&[]);
    assert!(!wrote, "{said}");
}

const DRIVER: &str = r#"
import fcntl, os, pty, re, select, struct, subprocess, sys, termios, time

binary, top = sys.argv[1:]
outside = top + '/outside.txt'
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 45, 150, 0, 0))
env = dict(os.environ, HOME=top, RECODE_HOME=top + '/state', TERM='xterm-256color')
child = subprocess.Popen([binary, '--mock', top + '/script.json'], cwd=top + '/project', env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
seen = bytearray()

def screen(start):
    text = seen[start:].decode('utf-8', 'replace')
    return re.sub(r'\x1b\[[0-9;?]*[A-Za-z]|\x1b[=>]|\x1b\][^\x07]*\x07', '', text).replace(' ', '')

def send(keys, what):
    start = len(seen)
    if keys:
        os.write(master, keys.encode())
    deadline = time.monotonic() + 20
    while what.replace(' ', '') not in screen(start):
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %r in:\n%s' % (what, screen(start)[-3000:]))
        if select.select([master], [], [], 0.1)[0]:
            seen.extend(os.read(master, 65536))
    return screen(start)

try:
    send('', 'RECODEING')
    send('/access\r', 'Permissions: workspace; sandbox: required')
    send('/access full\r', 'no questions and no sandbox')
    send('go\r', 'Done-it.')
    assert os.path.exists(outside)
    send('/access project\r', 'works freely in the project')
    send('/access\r', 'sandbox: required')
finally:
    child.kill()
    child.wait()
    os.close(master)
"#;

#[test]
fn the_terminal_changes_it_in_the_middle_of_a_session() {
    let home = Home::new();
    let top = home.0.path().canonicalize().unwrap();
    let out = Command::new("python3")
        .args(["-c", DRIVER, env!("CARGO_BIN_EXE_recode")])
        .arg(&top)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(home.access(&[]).starts_with("Access: project"));
}

#[tokio::test]
async fn no_questions_does_not_mean_no_sandbox() {
    let mut dash = Dashboard::with(|top, _| {
        let file = top.join("state/config/settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, r#"{"gate": {"mode": "free"}}"#).unwrap();
    })
    .await;
    let shown = dash.get("permissions").await;
    assert_ne!(shown["label"], "Full access", "{shown}");
    let outside = outside_the_sandbox();
    let left = outside.path().join("left.txt");
    let leave = format!("please touch {}", left.display());
    // Another choice on the page does not take the sandbox away.
    let (status, _) = dash.call("permissions", json!({"ultraspeed": true})).await;
    assert_eq!(status, 200);
    dash.turn(&leave).await;
    assert!(!left.exists());

    // To choose it does, though the agent was not asking before either.
    let full = json!({"gate_mode": "free", "confirm_full_access": true});
    let (_, shown) = dash.call("permissions", full).await;
    assert_eq!(shown["label"], "Full access", "{shown}");
    dash.turn(&leave).await;
    assert!(left.exists());
}

/// What the person's settings file says, as text.
fn settings(top: &Path) -> String {
    std::fs::read_to_string(top.join("state/config/settings.json")).unwrap_or_default()
}

#[tokio::test]
async fn the_dashboard_keeps_the_choice_and_starts_with_it() {
    let dash = Dashboard::new().await;
    let choose = async |level: &str| {
        let ask = json!({"gate_mode": level, "confirm_full_access": true});
        let (status, answer) = dash.call("permissions", ask).await;
        assert_eq!(status, 200, "{answer}");
        answer["kept"].as_bool().unwrap()
    };
    assert!(choose("free").await);
    let kept = settings(dash.top.path());
    assert!(
        kept.contains("\"free\"") && kept.contains("\"off\""),
        "{kept}"
    );
    // These two are not in the settings file, so they do not change what is.
    assert!(!choose("dev").await && !choose("full_auto").await);
    assert_eq!(settings(dash.top.path()), kept);

    // Another dashboard starts with it, and its chat works outside the sandbox.
    let copy = kept.clone();
    let mut second = Dashboard::with(move |top, _| {
        let file = top.join("state/config/settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, copy).unwrap();
    })
    .await;
    assert_eq!(second.get("permissions").await["gate_mode"], "free");
    let outside = outside_the_sandbox();
    let left = outside.path().join("left.txt");
    second
        .turn(&format!("please touch {}", left.display()))
        .await;
    assert!(left.exists());

    assert!(choose("workspace").await);
    let kept = settings(dash.top.path());
    assert!(
        kept.contains("\"workspace\"") && !kept.contains("\"off\""),
        "{kept}"
    );
}
