//! `/mode plan` in the real program on a real terminal: with every permission given at the start, a
//! change is asked about, and after leaving Plan it is not.
#![cfg(unix)]

use std::process::Command;

const DRIVER: &str = r#"
import fcntl, json, os, pty, re, select, struct, subprocess, sys, termios, time

binary, top = sys.argv[1:]
project = top + '/project'
os.mkdir(project)
def write(name, said):
    return [{'tool_calls': [{'name': 'write_file', 'input': {'path': name, 'content': 'x'}}]}, {'text': said}]
steps = write('planned', 'Answer-1.') + write('done', 'Answer-2.')
open(top + '/script.json', 'w').write(json.dumps({'format': 'recode-mock@v1', 'steps': steps}))

master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
env = dict(os.environ, HOME=top, RECODE_HOME=top + '/state', TERM='xterm-256color')
argv = [binary, '--mock', top + '/script.json', '--gate', 'free', '--booth', 'off']
child = subprocess.Popen(argv, cwd=project, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
seen = bytearray()

def screen(start):
    text = seen[start:].decode('utf-8', 'replace')
    # The spinner can be drawn between two pieces of an answer.
    return re.sub(r'\x1b\[[0-9;?]*[A-Za-z]|\x1b[=>]|\x1b\][^\x07]*\x07|[\u2800-\u28ff]', '', text)

def send(keys, what):
    start = len(seen)
    os.write(master, keys.encode())
    wait_for(what, start)

def wait_for(what, start):
    deadline = time.monotonic() + 30
    while what not in screen(start):
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %r in:\n%s' % (what, screen(start)[-3000:]))
        if select.select([master], [], [], 0.1)[0]:
            seen.extend(os.read(master, 65536))

try:
    wait_for('RECODEING', 0)
    send('/mode plan\r', 'every change is asked about first')
    send('go\r', 'Allow once')
    assert not os.path.exists(project + '/planned')
    # Escape answers no.
    send('\x1b', 'Answer-1.')
    assert not os.path.exists(project + '/planned')
    send('/mode standard\r', 'your own permission level holds again')
    send('go\r', 'Answer-2.')
    assert os.path.exists(project + '/done')
finally:
    child.kill()
    child.wait()
    os.close(master)
"#;

#[test]
fn plan_asks_before_a_change_and_leaving_it_does_not() {
    let top = tempfile::tempdir().unwrap();
    let out = Command::new("python3")
        .args(["-c", DRIVER, env!("CARGO_BIN_EXE_recode")])
        .arg(top.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
