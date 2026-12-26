//! The lists of saved conversations in the terminal: `/resume` in the real program on a real terminal,
//! and `--list-takes`. Neither loses a conversation behind those of other projects, or behind the empty
//! ones that starting the terminal leaves.
#![cfg(unix)]

use recode_core::{Message, ModelRef};
use recode_store::{NewTake, Store};
use std::path::Path;
use std::process::Command;

const DRIVER: &str = r#"
import fcntl, json, os, pty, re, select, struct, subprocess, sys, termios, time

binary, top = sys.argv[1:]
open(top + '/script.json', 'w').write(json.dumps({'format': 'recode-mock@v1', 'steps': [{'text': 'Yes.'}]}))
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 45, 130, 0, 0))
env = dict(os.environ, HOME=top, RECODE_HOME=top + '/state', TERM='xterm-256color')
argv = [binary, '--mock', top + '/script.json', '--booth', 'off']
child = subprocess.Popen(argv, cwd=top + '/project', env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
seen = bytearray()

def screen(start):
    text = seen[start:].decode('utf-8', 'replace')
    return re.sub(r'\x1b\[[0-9;?]*[A-Za-z]|\x1b[=>]|\x1b\][^\x07]*\x07', '', text)

def wait_for(what, start):
    deadline = time.monotonic() + 20
    while what not in screen(start):
        if time.monotonic() > deadline or child.poll() is not None:
            raise AssertionError('no %r in:\n%s' % (what, screen(start)[-3000:]))
        if select.select([master], [], [], 0.1)[0]:
            seen.extend(os.read(master, 65536))

def send(keys, what):
    start = len(seen)
    os.write(master, keys.encode())
    wait_for(what, start)
    return screen(start)

try:
    wait_for('RECODEING', 0)
    offered = send('/resume\r', 'the older plan')
    assert 'the newer plan' in offered, offered
    assert 'Empty conversation' not in offered and 'elsewhere' not in offered, offered
    # The newest is chosen first.
    opened = send('\r', '2 messages loaded')
    # A drawn row can skip over its spaces.
    assert 'Whattheneweronesaid.' in opened.replace(' ', ''), opened
finally:
    child.kill()
    child.wait()
    os.close(master)
"#;

fn save(store: &Store, folder: &Path, messages: &[Message]) -> String {
    let folder = folder.display().to_string();
    let model = ModelRef::new("mock", "scripted");
    let take = store
        .create_take(&NewTake::new(&folder, &folder, Default::default(), model))
        .unwrap();
    for message in messages {
        store.append_message(&take.id, message).unwrap();
    }
    take.id.to_string()
}

fn store(top: &Path) -> Store {
    std::fs::create_dir_all(top.join("state/data")).unwrap();
    Store::open(top.join("state/data/recode.db")).unwrap()
}

#[test]
fn a_person_finds_the_projects_conversations_among_many_others() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path().canonicalize().unwrap();
    let project = top.join("project");
    std::fs::create_dir(&project).unwrap();
    let store = store(&top);
    let said = |text: &str| Message::assistant(vec![recode_core::Block::text(text)]);
    for (plan, answer) in [
        ("the older plan", "What the older one said."),
        ("the newer plan", "What the newer one said."),
    ] {
        save(&store, &project, &[Message::user(plan), said(answer)]);
        // Two of the same millisecond have no order.
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    for _ in 0..60 {
        save(
            &store,
            Path::new("/elsewhere"),
            &[Message::user("elsewhere")],
        );
    }
    for _ in 0..15 {
        save(&store, &project, &[]);
    }
    drop(store);
    let out = Command::new("python3")
        .args(["-c", DRIVER, env!("CARGO_BIN_EXE_recode")])
        .arg(&top)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{said}");
}

#[test]
fn a_list_that_leaves_conversations_out_says_so_and_how_to_find_them() {
    let top = tempfile::tempdir().unwrap();
    let store = store(top.path());
    let run = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recode"));
        command.args(args).env_clear().env("HOME", top.path());
        let done = command
            .env("RECODE_HOME", top.path().join("state"))
            .output();
        let done = done.unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        assert!(done.status.success(), "{}", text(done.stderr));
        (text(done.stdout), text(done.stderr))
    };
    let other = Path::new("/work/other");
    let first = save(
        &store,
        Path::new("/work/garden"),
        &[Message::user("plant the beans")],
    );
    for _ in 0..49 {
        save(&store, other, &[Message::user("something else")]);
    }
    // Starting the terminal saves a conversation without a message. There is nothing to open in it.
    let empty = save(&store, Path::new("/work/garden"), &[]);
    let (listed, note) = run(&["--list-takes"]);
    assert_eq!(listed.lines().count(), 50);
    assert!(
        listed.contains(&first) && !listed.contains(&empty),
        "{listed}"
    );
    assert_eq!(note, "", "nothing is left out");

    save(&store, other, &[Message::user("one more")]);
    let (listed, note) = run(&["--list-takes"]);
    assert_eq!(
        listed.lines().count(),
        50,
        "the output holds conversations only"
    );
    assert!(!listed.contains(&first), "{listed}");
    assert!(
        note.contains("50 newest") && note.contains("--search-takes 'repo:"),
        "{note}"
    );
    // What it says to do finds it.
    assert!(run(&["--search-takes", "repo:garden"]).0.contains(&first));
}
