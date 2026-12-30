//! `/model` in the real program on a real terminal: the list of a plan that was connected long ago becomes
//! the one of now while it is open, with what was typed still there and nothing else pressed.
#![cfg(unix)]

use recode_llm::claude_agent::testkit::{FakeClaude, FakeScenario};
use recode_llm::claude_agent::{ClaudeAgentState, ClaudeModelInfo, StateStore};
use std::process::Command;

const DRIVER: &str = concat!(
    include_str!("common/screen.py"),
    r#"
import fcntl, os, pty, select, struct, subprocess, sys, termios, time

binary, top, claude = sys.argv[1:]
project = top + '/project'
os.mkdir(project)
# A `claude` that takes its time: it answers once the list is open.
slow, go = top + '/claude', top + '/go'
with open(slow, 'w') as script:
    script.write('#!/bin/sh\nwhile [ ! -e "%s" ]; do sleep 0.05; done\nexec "%s" "$@"\n' % (go, claude))
os.chmod(slow, 0o755)

master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
env = dict(os.environ, HOME=top, RECODE_HOME=top + '/state', TERM='xterm-256color', RECODE_CLAUDE_PATH=slow)
argv = [binary, '--provider', 'claude-agent', '--model', 'opus', '--booth', 'off']
child = subprocess.Popen(argv, cwd=project, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
screen = Screen()

def wait_for(text):
    deadline = time.monotonic() + 30
    while text not in screen.text():
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %r on:\n%s' % (text, screen.text()))
        if select.select([master], [], [], 0.05)[0]:
            screen.feed(os.read(master, 65536))

def send(keys, answer):
    os.write(master, keys.encode())
    wait_for(answer)

try:
    wait_for('RECODEING')
    send('/model\r', 'Opus 5.5')
    send('opus', 'Search: opus')
    assert 'Opus 5.6' not in screen.text(), screen.text()
    open(go, 'w').close()
    wait_for('Opus 5.6')
    assert 'Search: opus' in screen.text(), screen.text()
    send('\x7f' * 4 + 'sonnet', 'Sonnet 5.6')
    send('\r', 'Switched active model to claude-agent / sonnet')
finally:
    child.kill()
    child.wait()
    os.close(master)
"#
);

#[test]
fn an_open_list_of_the_terminal_gets_the_models_of_now() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path().canonicalize().unwrap();
    let opus = ClaudeModelInfo {
        value: "opus".into(),
        resolved_model: Some("claude-opus-5-5".into()),
        display_name: "Opus 5.5".into(),
        ..ClaudeModelInfo::default()
    };
    let december = ClaudeAgentState {
        enabled: true,
        version: Some("2.1.333".into()),
        models: vec![opus],
        ..ClaudeAgentState::default()
    };
    let saved = StateStore::new(top.join("state/data/claude-agent.json"));
    saved.save(&december).unwrap();
    let claude = FakeClaude::new(FakeScenario::updated());
    let out = Command::new("python3")
        .args(["-c", DRIVER, env!("CARGO_BIN_EXE_recode")])
        .arg(&top)
        .arg(claude.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
