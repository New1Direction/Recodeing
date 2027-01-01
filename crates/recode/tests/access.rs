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

/// Commands may write in the system temp folder. The fixture must be outside it, and
/// the dashboard's mock `please touch` command needs a single shell-safe path.
fn fixture_parent<'a>(target: &'a Path, temp: &Path) -> &'a Path {
    let plain = target
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(b));
    if plain
        && !target.starts_with(temp)
        && !target.starts_with("/tmp")
        && !target.starts_with("/private/tmp")
    {
        target
    } else {
        Path::new("/var/tmp")
    }
}

#[test]
fn outside_fixture_uses_cargo_but_never_a_command_temp_folder_or_a_shell_fragment() {
    let temp = Path::new("/build/scratch");
    let cargo = Path::new("/build/target/tmp");
    assert_eq!(fixture_parent(cargo, temp), cargo);
    for folder in [
        "/tmp/test",
        "/private/tmp/test",
        "/build/scratch/target",
        "/a b",
        "/a$var",
    ] {
        assert_eq!(
            fixture_parent(Path::new(folder), temp),
            Path::new("/var/tmp")
        );
    }
}

fn outside_the_sandbox() -> tempfile::TempDir {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"));
    tempfile::tempdir_in(fixture_parent(target, &std::env::temp_dir())).unwrap()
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
    send('/perm network on\r', 'may use the network now')
    send('/perm\r', 'network for commands: on')
    send('/access network off\r', 'have no network now')
    send('/perm network maybe\r', 'Use /access network on')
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

#[tokio::test]
async fn the_page_turns_the_network_of_a_folder_on_and_off() {
    let mut dash = Dashboard::new().await;
    let file = dash.top.path().join("state/data/sandbox-network.json");
    let project = dash.top.path().join("project").canonicalize().unwrap();
    let project = project.to_str().unwrap();
    let choose = |choice: &str| json!({"network": choice, "network_folder": project});
    let off = json!({"commands": "deny", "from": "default", "folder": project});
    assert_eq!(dash.get("permissions").await["network"], off);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let connect = format!("please add to /dev/tcp/127.0.0.1/{port}");
    dash.turn(&connect).await;
    assert!(listener.accept().is_err(), "the network is off");

    // Another window can have opened a different folder: an answer is only for the one that it names.
    let other = json!({"network": "folder_on", "network_folder": dash.top.path()});
    let (status, answer) = dash.call("permissions", other).await;
    assert_eq!(
        (status, &answer["code"]),
        (409, &json!("folder_network_other_folder")),
        "{answer}"
    );
    let unnamed = json!({"network": "folder_on"});
    assert_eq!(dash.call("permissions", unnamed).await.0, 400);
    assert_eq!(dash.get("permissions").await["network"], off);
    assert!(!file.exists(), "nothing was kept");

    let (status, shown) = dash.call("permissions", choose("folder_on")).await;
    assert_eq!(status, 200, "{shown}");
    let on = json!({"commands": "allow", "from": "folder", "folder": project});
    assert_eq!(
        (&shown["network"], &shown["restarted"]),
        (&on, &json!(true))
    );
    assert_eq!(dash.get("permissions").await["network"], on);
    let kept: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(kept["projects"][project], "allow");
    // The agent that was running has it, too.
    dash.turn(&connect).await;
    assert!(listener.accept().is_ok(), "the network is on");

    // The same answer again starts nothing anew, and a word that is no answer changes nothing.
    let (_, shown) = dash.call("permissions", choose("folder_on")).await;
    assert_eq!(shown["restarted"], false);
    let unknown = json!({"network": "everywhere", "ultraspeed": true});
    let (status, _) = dash.call("permissions", unknown).await;
    assert_eq!(status, 400);
    assert_eq!(dash.get("permissions").await["ultraspeed"], false);

    // Also when it was off already: an agent can have an answer that was only for its conversation.
    for _ in 0..2 {
        let (_, shown) = dash.call("permissions", choose("folder_off")).await;
        assert_eq!(
            (&shown["network"], &shown["restarted"]),
            (&off, &json!(true))
        );
    }
    dash.turn(&connect).await;
    assert!(listener.accept().is_err());

    // A file that cannot be read is left alone, and the page is told.
    std::fs::write(&file, "{ not json").unwrap();
    let (status, answer) = dash.call("permissions", choose("folder_on")).await;
    assert_eq!(status, 500, "{answer}");
    assert_eq!(answer["code"], "state_file_damaged", "{answer}");
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .contains("sandbox-network.json")
    );
    let shown = dash.get("permissions").await["network"].clone();
    assert_eq!(shown["commands"], "deny");
    assert!(
        shown["problem"]
            .as_str()
            .unwrap()
            .contains("could not be read")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
}

#[tokio::test]
async fn the_projects_own_limit_stands_above_the_page() {
    let dash = Dashboard::with(|top, _| {
        let folder = top.join("project/.recode");
        std::fs::create_dir(&folder).unwrap();
        let settings = r#"{"booth": {"network": "deny"}}"#;
        std::fs::write(folder.join("settings.json"), settings).unwrap();
    })
    .await;
    let project = dash.top.path().join("project").canonicalize().unwrap();
    let choice = json!({"network": "folder_on", "network_folder": project});
    let (status, shown) = dash.call("permissions", choice).await;
    assert_eq!(status, 200);
    let held = json!({"commands": "deny", "from": "project", "folder": project});
    assert_eq!(
        (&shown["network"], &shown["restarted"]),
        (&held, &json!(false))
    );
}
