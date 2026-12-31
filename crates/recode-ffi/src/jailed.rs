use crate::process::{NativeError, c_string, checked};
use std::ffi::c_char;
use std::path::Path;

unsafe extern "C" {
    fn rcn_jail_signal(root: *const c_char, signo: i32, found: *mut u32) -> i32;
}

/// How many programs run in a jail whose project is `root`: a command at work with all that it
/// started, and what earlier commands left running, also in a session of its own.
///
/// # Limits
/// Only programs of this user, in a jail that this version of Recodeing made. On Linux a program can
/// hide by lowering its own `RLIMIT_LOCKS`. `root` must exist. Where the system cannot tell, the
/// answer is native status -4 (unsupported).
pub fn jailed(root: &Path) -> Result<u32, NativeError> {
    signal(root, 0)
}

/// Ask every program in a jail for `root` to end (`SIGTERM`), or end it `at_once` (`SIGKILL`), and say
/// how many there were. They need a moment to go: [`jailed`] says how many are left.
///
/// This reaches what another Recodeing runs there as well. So `root` must be a folder that nobody else
/// works in, such as the copy that a branch has, and never the project of the person.
///
/// # Limits
/// Those of [`jailed`]. A program that starts another one at this very moment can leave that one
/// behind, so ask again until none is left.
pub fn end_jailed(root: &Path, at_once: bool) -> Result<u32, NativeError> {
    signal(
        root,
        if at_once {
            libc::SIGKILL
        } else {
            libc::SIGTERM
        },
    )
}

fn signal(root: &Path, signo: i32) -> Result<u32, NativeError> {
    let root = c_string(root.as_os_str(), "folder of the jail")?;
    let mut found = 0;
    // SAFETY: root is a NUL-terminated string and found a writable number, and both outlive the call.
    let status = unsafe { rcn_jail_signal(root.as_ptr(), signo, &mut found) };
    checked(status, "looking into a jail")?;
    Ok(found)
}
