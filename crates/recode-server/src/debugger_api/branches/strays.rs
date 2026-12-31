//! What the commands of a branch left running.
//!
//! A command can start a program that puts itself in the background, in a session of its own and without a parent, as a
//! database does. A [`Leash`](crate::leash::Leash) does not find it any more. But it is still in the sandbox of its
//! command, which is one for the folder of the branch, where nobody else works. So all that is in that sandbox ends with
//! the branch: nothing changes the files while they are kept, and nothing goes on in a folder that is gone.
//!
//! # Limits
//!
//! - A program that never was in the sandbox is not found, such as an MCP server that puts itself in the background.
//! - When the dashboard is killed, what its branches left goes on until somebody looks at their group.
//! - On Linux, a program that lowers its own limit on file locks is not found.

use recode_ffi::{NativeError, end_jailed, jailed};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long a program may take to end in good order.
const TO_END: Duration = Duration::from_secs(2);
/// How long it may take until those are gone that were not given a choice.
const TO_GO: Duration = Duration::from_secs(3);
/// How often is looked whether any is left.
const LOOK: Duration = Duration::from_millis(20);

/// Ends what is in a sandbox for `folder`, a copy of the project that only one branch uses, and returns when it is gone.
/// That takes five seconds at the most.
pub(super) async fn end(folder: &Path) {
    let folder = folder.to_path_buf();
    if let Err(error) = tokio::task::spawn_blocking(move || end_now(&folder)).await {
        tracing::warn!(%error, "looking for what a branch left running went wrong");
    }
}

/// The same, for who may wait for it.
pub(super) fn end_now(folder: &Path) {
    match left_in(folder) {
        Ok(0) => {}
        Ok(left) => tracing::warn!(left, "what a branch left running could not be ended"),
        Err(error) => tracing::warn!(%error, "nobody knows whether a branch left anything running"),
    }
}

/// How many are left once all of them were asked to end, and then made to.
fn left_in(folder: &Path) -> Result<u32, NativeError> {
    // Where there is no folder, no command had one for its sandbox.
    if !folder.is_dir() {
        return Ok(0);
    }
    let mut left = end_jailed(folder, false)?;
    let asked = Instant::now();
    while left > 0 && asked.elapsed() < TO_END {
        sleep(LOOK);
        left = jailed(folder)?;
    }
    let made = Instant::now();
    while left > 0 && made.elapsed() < TO_GO {
        end_jailed(folder, true)?;
        sleep(LOOK);
        left = jailed(folder)?;
    }
    Ok(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::{Command, Stdio};

    #[test]
    fn one_that_does_not_listen_is_ended_all_the_same_and_no_other() {
        if !recode_ffi::probe_jail().is_ok_and(|can| can.fs_confine) {
            return;
        }
        let launcher = crate::worktree_api::verify::launcher().unwrap();
        let folders = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let line = "trap '' TERM; echo here; sleep 30";
        let mut commands = folders.each_ref().map(|folder| {
            let words = ["/bin/sh", "-c", line].map(Into::into);
            let words = recode_ffi::wrap_jail(&launcher, folder.path(), &words).unwrap();
            let mut command = Command::new(&words[0]);
            let mut child = command
                .args(&words[1..])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut said = String::new();
            BufReader::new(child.stdout.as_mut().unwrap())
                .read_line(&mut said)
                .unwrap();
            assert_eq!(said, "here\n");
            child
        });
        assert_eq!(left_in(folders[0].path()).unwrap(), 0);
        assert_eq!(commands[0].wait().unwrap().signal(), Some(9));
        assert!(
            commands[1].try_wait().unwrap().is_none(),
            "it is of another folder"
        );
        assert_eq!(left_in(folders[1].path()).unwrap(), 0);
        commands[1].wait().unwrap();
    }

    #[test]
    fn a_folder_that_is_gone_has_nothing_running() {
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        assert_eq!(left_in(&gone).unwrap(), 0);
    }
}
