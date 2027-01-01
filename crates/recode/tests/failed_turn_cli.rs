//! A turn that fails in the real program, on a real terminal and from a script: a person can write on, and a script
//! stops there.
#![cfg(unix)]

#[path = "common/project.rs"]
mod project;

use project::{OPEN, Project, said};
use recode_core::{Message, MessageKind};
use serde_json::{Value, json};
use std::io::Write as _;
use std::process::{Command, Stdio};

/// Runs the program with its arguments on a terminal of 40 rows and 120 columns. `wait_for` reads what it says.
const TERMINAL: &str = concat!(
    include_str!("common/screen.py"),
    r#"
import fcntl, json, os, pty, select, signal, struct, subprocess, sys, termios, time

command = json.loads(sys.argv[1])
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
child = subprocess.Popen(command, env=dict(os.environ, TERM='xterm-256color'), stdin=slave, stdout=slave,
    stderr=slave, start_new_session=True)
os.close(slave)
screen, heard = Screen(), bytearray()

def read(seconds):
    if select.select([master], [], [], seconds)[0]:
        new = os.read(master, 65536)
        heard.extend(new)
        screen.feed(new)

def wait_until(is_there, what):
    deadline = time.monotonic() + 30
    while not is_there():
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %r in:\n%s\n%s' % (what, screen.text(), heard.decode(errors='replace')))
        read(0.05)

def write(keys):
    os.write(master, keys.encode())

def watch(seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        read(0.05)

def ends_well():
    # It cannot end before everything that it wrote was read.
    deadline = time.monotonic() + 30
    while child.poll() is None and time.monotonic() < deadline:
        try:
            read(0.05)
        except OSError:
            time.sleep(0.05)
    assert child.poll() == 0, '%r\n%s' % (child.poll(), heard.decode(errors='replace'))
"#
);

/// What a person does on the terminal, and that the program then ends well.
fn at_a_terminal(project: &Project, steps: Value, more: &[&str], person: &str) {
    let script = project.script(steps);
    let args = [&OPEN[..], &["--mock", script.to_str().unwrap()], more].concat();
    let recode = project.recode(&args);
    let words = [recode.get_program()].into_iter().chain(recode.get_args());
    let words: Vec<_> = words.map(|word| word.to_str().unwrap()).collect();
    let driver = format!(
        "{TERMINAL}\ntry:\n{person}\n    ends_well()\nfinally:\n    \
         if child.poll() is None:\n        child.kill()\n        child.wait()\n    os.close(master)\n"
    );
    let mut python = Command::new("python3");
    python.args(["-c", &driver, &json!(words).to_string()]);
    python.current_dir(recode.get_current_dir().unwrap());
    let env = recode.get_envs();
    let env = env.filter_map(|(name, value)| Some((name, value?)));
    python.env_clear().envs(env);
    let out = python.output().unwrap();
    assert!(out.status.success(), "{}", said(&out));
}

fn breaks_off() -> Value {
    json!({"text": "Half of an answer that broke off.", "chunks": 6, "chunk_delay_ms": 700,
        "error": {"code": "network_error", "mid_stream": true}})
}

#[test]
fn the_full_terminal_goes_on_and_gives_back_what_was_typed_meanwhile() {
    let project = Project::new();
    let steps = json!([breaks_off(), {"text": "Here again."}]);
    at_a_terminal(
        &project,
        steps,
        &[],
        r#"
    shows = lambda text: wait_until(lambda: text in screen.text(), text)
    shows('RECODEING')
    write('One\r')
    shows('Half')
    write('and tidy up\r')
    shows('and tidy up')
    shows('was not sent')
    watch(0.5)
    assert 'Here again.' not in screen.text(), screen.text()
    write('\r')
    shows('Here again.')
    write('/quit\r')"#,
    );
    let messages = project.store().messages(&project.takes()[0]).unwrap();
    let messages = messages.iter().map(|stored| &stored.message);
    let said = messages.filter(|message| message.meta.kind == MessageKind::Normal);
    let texts: Vec<String> = said.map(Message::text).collect();
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(texts[1].starts_with("Half"), "{texts:?}");
    assert_eq!(texts[2..], ["and tidy up", "Here again."]);
}

#[test]
fn the_plain_chat_at_a_terminal_goes_on_after_a_failure_and_after_ctrl_c() {
    let project = Project::new();
    let steps = json!([breaks_off(), {"text": "Here again."}, {"text": "Too slow.", "delay_ms": 60_000},
        {"text": "Still here."}]);
    at_a_terminal(
        &project,
        steps,
        &["--no-tui"],
        r#"
    def says(line, answer, asks_again=True):
        start = len(heard)
        write(line)
        wait_until(lambda: answer.encode() in heard[start:], answer)
        if asks_again:
            after = heard.index(answer.encode(), start)
            wait_until(lambda: b'recode> ' in heard[after:], 'recode> ')
    says('', 'recode> ', False)
    says('One\n', '\nError: ')
    says('Two\n', 'Here again.')
    says('Three\n', 'Three', False)
    watch(0.5)
    child.send_signal(signal.SIGINT)
    says('', 'turn interrupted')
    says('Four\n', 'Still here.')
    write('/quit\n')"#,
    );
}

#[test]
fn a_script_that_writes_to_the_plain_chat_stops_at_the_first_failure() {
    let project = Project::new();
    let script = project.script(json!([breaks_off(), {"text": "Here again."}]));
    let args = [&OPEN[..], &["--mock", script.to_str().unwrap()]].concat();
    let mut child = project.recode(&args);
    let mut child = child.stdin(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"One\nTwo\n").unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "{}", said(&out));
    assert!(!said(&out).contains("Here again."), "{}", said(&out));
    assert_eq!(project.requests(), 1);
}
