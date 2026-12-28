//! What a run does when someone ends it without Ctrl-C: it stops the command it runs, and then ends.
#![cfg(unix)]

mod common;

#[cfg(feature = "acp")]
use serde_json::Value;
use serde_json::json;
#[cfg(feature = "acp")]
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(30);

struct Run {
    _top: tempfile::TempDir,
    top: PathBuf,
}

impl Run {
    /// A model that runs `line` and then says it is done.
    fn of(line: &str) -> Run {
        Run::saying(line, "Done.")
    }

    /// A model that runs `line` and then says `text`.
    fn saying(line: &str, text: &str) -> Run {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        std::fs::create_dir(top.join("project")).unwrap();
        let steps = json!([
            {"tool_calls": [{"name": "execute_command", "input": {"command": line}}]},
            {"text": text}
        ]);
        let script = json!({"format": "recode-mock@v1", "steps": steps});
        std::fs::write(top.join("script.json"), script.to_string()).unwrap();
        Run { _top: dir, top }
    }

    fn project(&self) -> PathBuf {
        self.top.join("project")
    }

    fn start(&self, program: &mut Command) -> Child {
        self.start_with(program, Stdio::null())
    }

    fn start_with(&self, program: &mut Command, input: Stdio) -> Child {
        program
            .current_dir(self.project())
            .env_clear()
            .envs(common::home(&self.top))
            .env("RECODE_HOME", self.top.join("state"))
            .env("PATH", "/usr/bin:/bin")
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// Runs `line` before each tool of the model.
    fn with_hook(self, line: &str) -> Run {
        let folder = self.top.join("state/config");
        std::fs::create_dir_all(&folder).unwrap();
        let hooks = json!([{"event": "PreToolUse", "command": line}]);
        let settings = json!({"gate": {"hooks": hooks}});
        std::fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
        self
    }

    fn arguments(&self) -> Vec<String> {
        let script = self.top.join("script.json").display().to_string();
        let args = ["--mock", &script, "--gate", "free", "--booth", "off"];
        args.iter()
            .chain(&["--no-save", "-x", "go"])
            .map(|arg| (*arg).to_owned())
            .collect()
    }

    fn turn(&self) -> Child {
        self.start(Command::new(env!("CARGO_BIN_EXE_recode")).args(self.arguments()))
    }

    fn wait_for(&self, name: &str) {
        wait_for(&self.project().join(name));
    }
}

fn wait_for(file: &Path) {
    let deadline = Instant::now() + LONG;
    while !file.exists() {
        assert!(Instant::now() < deadline, "no {}", file.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn signal(run: &Child, name: &str) {
    let sent = Command::new("kill")
        .args([&format!("-{name}"), &run.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

fn end(run: Child) -> Output {
    run.wait_with_output().unwrap()
}

/// Nothing of the command is left that could write `finished`.
const SLOW: &str = "touch started; sleep 3; touch finished";

#[test]
fn a_command_does_not_outlive_a_run_that_is_asked_to_end() {
    for (name, code) in [("TERM", 143), ("HUP", 129)] {
        let run = Run::of(SLOW);
        let turn = run.turn();
        run.wait_for("started");
        let from = Instant::now();
        signal(&turn, name);
        let output = end(turn);
        let took = from.elapsed();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{name}: {said}");
        assert!(took < Duration::from_secs(3), "{name}: {took:?}");
        assert!(said.contains("asked to end"), "{name}: {said}");
        std::thread::sleep(Duration::from_millis(3500));
        assert!(!run.project().join("finished").exists(), "{name}: {said}");
    }
}

#[test]
fn a_run_that_was_started_to_ignore_a_closed_terminal_goes_on() {
    let run = Run::of("touch started; sleep 1; touch finished");
    let mut program = Command::new("sh");
    program
        .args(["-c", "trap '' HUP; exec \"$0\" \"$@\""])
        .arg(env!("CARGO_BIN_EXE_recode"))
        .args(run.arguments());
    let turn = run.start(&mut program);
    run.wait_for("started");
    signal(&turn, "HUP");
    let output = end(turn);
    assert!(output.status.success(), "{output:?}");
    assert!(run.project().join("finished").exists());
}

/// The text goes to a pipe that is full, and so does what the program says about its end.
#[test]
fn a_run_whose_output_nobody_reads_ends_when_it_is_asked_to() {
    let run = Run::saying("touch started", &"long ".repeat(200_000));
    let (reader, writer) = std::io::pipe().unwrap();
    let mut program = Command::new(env!("CARGO_BIN_EXE_recode"));
    program.args(run.arguments()).current_dir(run.project());
    program.env_clear().envs(common::home(&run.top));
    program.env("RECODE_HOME", run.top.join("state"));
    program.env("PATH", "/usr/bin:/bin").stdin(Stdio::null());
    program.stdout(writer.try_clone().unwrap()).stderr(writer);
    let mut turn = program.spawn().unwrap();
    drop(program);
    run.wait_for("started");
    std::thread::sleep(Duration::from_secs(1));
    assert!(turn.try_wait().unwrap().is_none(), "the pipe is not full");
    signal(&turn, "TERM");
    let deadline = Instant::now() + Duration::from_secs(8);
    let ended = loop {
        if let Some(ended) = turn.try_wait().unwrap() {
            break ended;
        }
        if Instant::now() > deadline {
            turn.kill().unwrap();
            panic!("it goes on");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(ended.code(), Some(143));
    drop(reader);
}

/// It does not listen when it is asked to end.
const DEAF: &str = "trap '' TERM INT; touch started; sleep 7; touch finished";

#[test]
fn a_hook_that_does_not_listen_does_not_outlive_the_run() {
    for (name, code) in [("TERM", 143), ("INT", 1)] {
        let run = Run::of("touch model-ran").with_hook(DEAF);
        let turn = run.turn();
        run.wait_for("started");
        signal(&turn, name);
        let output = end(turn);
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{name}: {said}");
        std::thread::sleep(Duration::from_millis(7500));
        assert!(!run.project().join("finished").exists(), "{name}: {said}");
        assert!(!run.project().join("model-ran").exists(), "{name}: {said}");
    }
}

/// The model looks at a page with a browser that starts another process, as a real one does, and never answers.
#[test]
fn a_browser_does_not_outlive_the_run() {
    let run = Run::of("true");
    let steps = json!([
        {"tool_calls": [{"name": "verify_ui", "input": {
            "target": "index.html",
            "steps": [{"action": "screenshot"}]
        }}]},
        {"text": "Done."}
    ]);
    let script = json!({"format": "recode-mock@v1", "steps": steps});
    std::fs::write(run.top.join("script.json"), script.to_string()).unwrap();
    std::fs::write(run.project().join("index.html"), "<h1>Hello</h1>").unwrap();
    let browser = run.top.join("browser");
    let lines = format!(
        "#!/bin/sh\nsh -c 'cd \"{}\"; {DEAF}'\n",
        run.project().display()
    )
    .replace("trap '' TERM INT", "trap \"\" TERM INT");
    std::fs::write(&browser, lines).unwrap();
    std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut program = Command::new("env");
    program
        .arg(format!("RECODE_CHROME_BIN={}", browser.display()))
        .arg(env!("CARGO_BIN_EXE_recode"))
        .args(run.arguments());
    let turn = run.start(&mut program);
    run.wait_for("started");
    signal(&turn, "TERM");
    let output = end(turn);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(143), "{said}");
    std::thread::sleep(Duration::from_millis(7500));
    assert!(!run.project().join("finished").exists(), "{said}");
}

/// The browser is there and never answers, which the page check would wait for much longer.
#[test]
fn a_page_check_stops_when_it_is_interrupted() {
    let run = Run::of("true");
    let input = json!({"target": "index.html", "steps": [{"action": "screenshot"}]});
    let steps = json!([
        {"tool_calls": [{"name": "verify_ui", "input": input}]},
        {"text": "Done."}
    ]);
    let script = json!({"format": "recode-mock@v1", "steps": steps});
    std::fs::write(run.top.join("script.json"), script.to_string()).unwrap();
    std::fs::write(run.project().join("index.html"), "<h1>Hello</h1>").unwrap();
    let browser = run.top.join("browser");
    let started = run.project().join("started");
    let lines = format!(
        "#!/bin/sh\nfor a; do case \"$a\" in --user-data-dir=*) echo \"${{a#*=}}\" > new;; esac; done\n\
         mv new '{}'\nexec sleep 60\n",
        started.display()
    );
    std::fs::write(&browser, lines).unwrap();
    std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut program = Command::new("env");
    program
        .arg(format!("RECODE_CHROME_BIN={}", browser.display()))
        .arg(env!("CARGO_BIN_EXE_recode"))
        .args(run.arguments());
    let turn = run.start(&mut program);
    run.wait_for("started");
    let profile = std::fs::read_to_string(started).unwrap();
    let profile = Path::new(profile.trim());
    // Not where a command can write.
    let kept = run.top.join("state/data");
    assert!(profile.starts_with(kept), "{}", profile.display());
    assert!(profile.is_dir());
    let from = Instant::now();
    signal(&turn, "INT");
    let output = end(turn);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(from.elapsed() < Duration::from_secs(3), "{said}");
    assert!(!output.status.success(), "{said}");
    assert!(!profile.exists(), "{said}");
}

/// Nothing of a hook can hear Ctrl-C, which goes to the programs of the terminal's own group.
#[test]
fn worktree_tasks_stop_when_they_are_interrupted() {
    let top = tempfile::tempdir().unwrap();
    let marks = top.path().canonicalize().unwrap();
    let begun = marks.join("begun");
    let late = marks.join("late");
    let hook = format!(
        "touch '{}'; sleep 3; touch '{}'",
        begun.display(),
        late.display()
    );
    let run = Run::of("true").with_hook(&hook);
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    ] {
        let done = Command::new("git")
            .args(args)
            .current_dir(run.project())
            .status();
        assert!(done.unwrap().success());
    }
    let script = run.top.join("script.json");
    let mut program = Command::new(env!("CARGO_BIN_EXE_recode"));
    program
        .arg("--mock")
        .arg(script)
        .args(["--gate", "free", "--booth", "off"]);
    program.args(["--worktree-task", "go", "--worktree-task", "go"]);
    let tasks = run.start(&mut program);
    wait_for(&begun);
    signal(&tasks, "INT");
    let output = end(tasks);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{said}");
    std::thread::sleep(Duration::from_millis(3500));
    assert!(!late.exists(), "{said}");
}

/// Starts the program on a terminal of its own and, while it runs a command, closes that terminal or sends SIGTERM.
/// Prints how the program ended, and whether it left the screen as it found it.
const ON_A_TERMINAL: &str = r#"
import fcntl, json, os, pty, select, signal, struct, sys, termios, time
top, how = sys.argv[1:3]
args = sys.argv[3:]
project = top + '/project'
child, master = pty.fork()
if child == 0:
    os.chdir(project)
    env = {'HOME': top, 'RECODE_HOME': top + '/state', 'TERM': 'xterm-256color', 'PATH': '/usr/bin:/bin'}
    if 'TMPDIR' in os.environ: env['TMPDIR'] = os.environ['TMPDIR']
    os.execve(args[0], args, env)
fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
seen = b''
def read(seconds):
    global seen
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if select.select([master], [], [], 0.05)[0]:
            try: seen += os.read(master, 65536)
            except OSError: return
def until(done):
    end = time.monotonic() + 30
    while not done():
        assert time.monotonic() < end, seen[-2000:]
        read(0.05)
if '--no-tui' not in args:
    until(lambda: b'RECODEING' in seen)
    read(0.5)
else:
    until(lambda: b'recode>' in seen)
os.write(master, b'go\r')
until(lambda: os.path.exists(project + '/started'))
if how == 'close':
    os.close(master)
else:
    os.kill(child, signal.SIGTERM)
end = time.monotonic() + 20
while True:
    done, ended = os.waitpid(child, os.WNOHANG)
    if done: break
    assert time.monotonic() < end, 'it did not end'
    if how != 'close': read(0.05)
    else: time.sleep(0.05)
if how != 'close': read(0.3)
print(json.dumps({'code': os.waitstatus_to_exitcode(ended), 'left': b'\x1b[?1049l' in seen}))
"#;

#[test]
fn a_command_does_not_outlive_the_terminal_it_was_started_in() {
    for (how, more, code, left) in [
        ("close", &[][..], 129, None),
        ("close", &["--no-tui"][..], 129, None),
        ("term", &[][..], 143, Some(true)),
    ] {
        let run = Run::of(SLOW);
        let args = run.arguments();
        let kept = args
            .iter()
            .filter(|arg| !["-x", "go"].contains(&arg.as_str()));
        let output = Command::new("python3")
            .args(["-c", ON_A_TERMINAL])
            .arg(&run.top)
            .args([how, env!("CARGO_BIN_EXE_recode")])
            .args(kept)
            .args(more)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{how} {more:?}: {said}");
        let ended: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(ended["code"], code, "{how} {more:?}: {ended}");
        if let Some(left) = left {
            assert_eq!(ended["left"], left, "{how} {more:?}: {ended}");
        }
        std::thread::sleep(Duration::from_millis(3500));
        assert!(!run.project().join("finished").exists(), "{how} {more:?}");
    }
}

/// One line of JSON-RPC, as an editor sends it.
#[cfg(feature = "acp")]
fn ask(input: &mut impl Write, id: u32, method: &str, params: &Value) {
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    writeln!(input, "{request}").unwrap();
}

/// What the answer to the request `id` holds.
#[cfg(feature = "acp")]
fn answer(output: &mut impl BufRead, id: u32) -> Value {
    loop {
        let mut line = String::new();
        assert!(
            output.read_line(&mut line).unwrap() > 0,
            "no answer to {id}"
        );
        let message: Value = serde_json::from_str(&line).unwrap();
        if message["id"] == id {
            return message["result"].clone();
        }
    }
}

#[cfg(feature = "acp")]
#[test]
fn a_command_does_not_outlive_an_editor_server_that_is_asked_to_end() {
    for name in ["TERM", "HUP"] {
        let run = Run::of(SLOW);
        let script = run.top.join("script.json");
        let mut recode = Command::new(env!("CARGO_BIN_EXE_recode"));
        recode.args(["acp", "--gate", "free", "--booth", "off", "--no-save"]);
        recode.arg("--mock").arg(script);
        let mut server = run.start_with(&mut recode, Stdio::piped());
        let mut input = server.stdin.take().unwrap();
        let mut output = BufReader::new(server.stdout.take().unwrap());
        ask(&mut input, 1, "initialize", &json!({"protocolVersion": 1}));
        answer(&mut output, 1);
        let folder = json!({"cwd": run.project(), "mcpServers": []});
        ask(&mut input, 2, "session/new", &folder);
        let session = answer(&mut output, 2)["sessionId"].clone();
        let prompt = json!({"sessionId": session, "prompt": [{"type": "text", "text": "go"}]});
        ask(&mut input, 3, "session/prompt", &prompt);
        run.wait_for("started");

        signal(&server, name);

        // The editor is still there: its end of the line stays open.
        let ended = end(server);
        let said = String::from_utf8_lossy(&ended.stderr);
        assert_eq!(ended.status.code(), Some(0), "{name}: {said}");
        std::thread::sleep(Duration::from_millis(3500));
        assert!(!run.project().join("finished").exists(), "{name}: {said}");
        drop(input);
    }
}
