//! `/rewind` in the real program on a real terminal: files and conversation go back, the message is
//! ready to change, and `/redo` brings the files forward.
#![cfg(unix)]

use std::process::Command;

const DRIVER: &str = r#"
import codecs, fcntl, glob, json, os, pty, re, select, struct, subprocess, sys, termios, time
import unicodedata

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

class Screen:
    # What is on the terminal now. The bytes alone do not say it: only cells that changed are
    # written, and the spinner can turn between two pieces of one line.
    TOKEN = re.compile(r'\x1b\[([0-9;?]*)([A-Za-z])|\x1b\][^\x07]*\x07|\x1b[=>]|[^\x1b]')

    def __init__(self):
        self.clear()
        self.row = self.col = 0
        self.decode = codecs.getincrementaldecoder('utf-8')('replace').decode
        self.rest = ''

    def clear(self):
        self.rows = [[' '] * 120 for _ in range(40)]

    def feed(self, data):
        text, at = self.rest + self.decode(data), 0
        while at < len(text):
            token = self.TOKEN.match(text, at)
            if not token:
                break  # The rest of this escape is still to come.
            at = token.end()
            if token[2]:
                self.control(token[2], [int(n) if n.isdigit() else 0 for n in token[1].split(';')])
            elif token[0] == '\r':
                self.col = 0
            elif len(token[0]) == 1 and token[0] >= ' ':
                if self.col < 120:
                    self.rows[self.row][self.col] = token[0]
                self.col += 2 if unicodedata.east_asian_width(token[0]) in 'WF' else 1
        self.rest = text[at:]
        assert len(self.rest) < 500, 'unknown escape %r' % self.rest[:20]

    def control(self, kind, numbers):
        if kind == 'H':
            row, col = (numbers + [1])[:2]
            self.row, self.col = min(max(row, 1), 40) - 1, max(col, 1) - 1
        elif kind == 'J' and numbers[0] == 2:
            self.clear()
        elif kind == 'K' and numbers[0] == 0:
            self.rows[self.row][self.col:] = [' '] * (120 - self.col)

    def text(self):
        return '\n'.join(''.join(row).rstrip() for row in self.rows)

screen = Screen()

def wait_until(what, done):
    deadline = time.monotonic() + 30
    while not done():
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %s on:\n%s' % (what, screen.text()))
        if select.select([master], [], [], 0.05)[0]:
            screen.feed(os.read(master, 65536))

def wait_for(text):
    wait_until(repr(text), lambda: text in screen.text())

def send(keys, answer):
    os.write(master, keys.encode())
    wait_for(answer)

def turn_ends(count):
    # A message sent while the agent still works belongs to that turn, so each turn has to be over:
    # its files are noted, and the working line is gone.
    def over():
        journals = glob.glob(top + '/state/data/undo/*/journal.json')
        noted = any(len(json.load(open(journal))['undo_stack']) == count for journal in journals)
        return noted and 'Working' not in screen.text()
    wait_until('end of turn %d' % count, over)

def a():
    return open(project + '/a').read()

try:
    wait_for('RECODEING')
    send('first\r', 'Wrote-1.')
    turn_ends(1)
    send('second\r', 'Wrote-2.')
    turn_ends(2)
    assert a() == '2\n', a()
    send('/rewind\r', 'C: leave files as they are')
    send('\r', 'a went back')
    assert a() == '1\n', a()
    wait_for('/resume tk_')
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
