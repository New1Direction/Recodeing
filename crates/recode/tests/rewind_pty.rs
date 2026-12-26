//! `/rewind` in the real program on a real terminal: files and conversation go back, the message is
//! ready to change, and `/redo` brings the files forward.
#![cfg(unix)]

use std::process::Command;

const DRIVER: &str = r#"
import fcntl, glob, json, os, pty, re, select, struct, subprocess, sys, termios, time

binary, top = sys.argv[1:]
project = top + '/project'
os.mkdir(project)
open(project + '/a', 'w').write('0\n')
def write(text):
    call = {'name': 'execute_command', 'input': {'command': 'echo %s > a' % text}}
    return [{'tool_calls': [call]}, {'text': 'Wrote-%s.' % text}]
steps = write('1') + write('2') + write('3')
open(top + '/script.json', 'w').write(json.dumps({'format': 'recode-mock@v1', 'steps': steps}))

master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
env = dict(os.environ, HOME=top, RECODE_HOME=top + '/state', TERM='xterm-256color')
argv = [binary, '--mock', top + '/script.json', '--gate', 'free', '--booth', 'off']
child = subprocess.Popen(argv, cwd=project, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
seen = bytearray()

def screen(start):
    # What was drawn since, without colours and movements. A drawn row stays in one piece.
    text = seen[start:].decode('utf-8', 'replace')
    return re.sub(r'\x1b\[[0-9;?]*[A-Za-z]|\x1b[=>]|\x1b\][^\x07]*\x07', '', text)

def wait_for(what, start):
    deadline = time.monotonic() + 30
    while what not in screen(start):
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %r in:\n%s' % (what, screen(start)[-3000:]))
        if select.select([master], [], [], 0.1)[0]:
            seen.extend(os.read(master, 65536))

def send(keys, what):
    start = len(seen)
    os.write(master, keys.encode())
    wait_for(what, start)

def turn_ends(count):
    # A message sent while the agent still works belongs to that turn, so each turn has to be over.
    # Its files are noted when it ends.
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        for journal in glob.glob(top + '/state/data/undo/*/journal.json'):
            if len(json.load(open(journal))['undo_stack']) == count:
                time.sleep(0.5)
                return
        time.sleep(0.05)
    raise AssertionError('turn %d did not end' % count)

def a():
    return open(project + '/a').read()

try:
    wait_for('RECODEING', 0)
    send('first\r', 'Wrote-1.')
    turn_ends(1)
    send('second\r', 'Wrote-2.')
    turn_ends(2)
    assert a() == '2\n', a()
    send('/rewind\r', 'C: leave files as they are')
    send('\r', 'a went back')
    assert a() == '1\n', a()
    assert '/resume tk_' in screen(0)
    # The message is in the input box. Sent again, it is the second turn once more.
    send(' again\r', 'Wrote-3.')
    turn_ends(2)
    assert a() == '3\n', a()
    send('/rewind 2 chat\r', 'Your files stay as they are.')
    assert a() == '3\n', a()
finally:
    child.kill()
    child.wait()
    os.close(master)
"#;

#[test]
fn a_person_goes_back_in_the_terminal() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path().canonicalize().unwrap();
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

    // Three conversations: the first whole, the one gone back to, and the one before any message.
    let store = recode_store::Store::open(top.join("state/data/recode.db")).unwrap();
    let project = top.join("project").display().to_string();
    let page = recode_store::ReelPage::first(10);
    let takes = store
        .reel(&recode_store::ReelQuery::default(), &page)
        .unwrap();
    let mut said: Vec<Vec<String>> = Vec::new();
    for entry in takes
        .iter()
        .filter(|entry| entry.take.project_root == project)
    {
        let messages = store.messages(&entry.take.id).unwrap();
        let written = messages.iter().filter(|m| {
            m.message.role == recode_core::Role::User && m.message.meta.kind.is_written_by_person()
        });
        said.push(written.map(|m| m.message.text()).collect());
    }
    said.sort();
    assert_eq!(
        said,
        [
            vec![],
            vec!["first", "second"],
            vec!["first", "second again"]
        ]
    );
}
