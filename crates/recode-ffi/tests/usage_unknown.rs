//! What nobody saw a command use is not known, and is not nothing. A file of its own with one test, because it changes
//! what the whole process does when a child ends.
#![cfg(unix)]

use recode_ffi::{ProcessOptions, run};

#[test]
fn a_command_that_somebody_else_collected_used_nobody_knows_what() {
    // SAFETY: ignoring a signal needs no handler. The system then collects every child itself.
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
    let result = run(&ProcessOptions {
        argv: ["/bin/sh", "-c", "echo ran; exit 0"]
            .map(Into::into)
            .to_vec(),
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        cwd: std::env::temp_dir(),
        timeout_ms: 20_000,
    })
    .unwrap();
    assert_eq!(result.stdout, "ran\n");
    assert_eq!((result.exit_code, result.signal), (None, None));
    assert_eq!(result.usage, None);
}
