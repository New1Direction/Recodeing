//! Exercise the question prompt through an actual terminal, not a pipe.

#[cfg(unix)]
#[test]
fn interactive_choice_reprompts_then_continues() {
    use std::path::Path;
    use std::process::Command;

    let temp = tempfile::tempdir().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-ask-choice.json");
    let python = r#"
import errno, os, pty, select, subprocess, sys, time

binary, fixture = sys.argv[1:]
master, slave = pty.openpty()
child = subprocess.Popen([binary, '--no-save', '--mock', fixture],
    stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
os.close(slave)
transcript = bytearray()

def wait_for(needle, start=0):
    deadline = time.monotonic() + 15
    while needle not in transcript[start:]:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([master], [], [], remaining)[0]:
            raise AssertionError('timed out waiting for ' + repr(needle))
        try:
            chunk = os.read(master, 65536)
        except OSError as error:
            if error.errno == errno.EIO:
                raise AssertionError('terminal closed while waiting for ' + repr(needle))
            raise
        if not chunk:
            raise AssertionError('terminal closed while waiting for ' + repr(needle))
        transcript.extend(chunk)
    return len(transcript)

try:
    wait_for(b'recode> ')
    os.write(master, b'Help choose\n')
    wait_for(b'Choose a number or type another answer')
    assert b'assistant question; this is not a permission request' in transcript
    assert b'1. SQLite' in transcript and b'2. Postgres' in transcript
    assert b'Allow? [y/N]' not in transcript
    before = len(transcript)
    os.write(master, b'9\n')
    wait_for(b'invalid answer; try again', before)
    os.write(master, b'2\n')
    wait_for(b'Thanks')
    os.write(master, b'/quit\n')
    assert child.wait(timeout=15) == 0
except BaseException:
    sys.stderr.write(transcript.decode('utf-8', errors='replace'))
    raise
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
    os.close(master)
"#;
    let output = Command::new("python3")
        .current_dir(temp.path())
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("state"))
        .env("PATH", "/usr/bin:/bin")
        .args(["-c", python, env!("CARGO_BIN_EXE_recode")])
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "terminal test failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
