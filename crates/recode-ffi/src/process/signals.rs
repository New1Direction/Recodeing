//! What this program does on a signal.

use std::ffi::c_int;
use std::ptr;

/// Whether this program was started to ignore `signal`, as with `nohup`, or decided to.
pub fn is_ignored(signal: i32) -> bool {
    action(signal).is_some_and(|now| now.sa_sigaction == libc::SIG_IGN)
}

/// What is done on `signal` now. `None` for a number that is no signal.
fn action(signal: c_int) -> Option<libc::sigaction> {
    // SAFETY: a zeroed sigaction is valid, and with no new action sigaction only writes the current one to it.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        (libc::sigaction(signal, ptr::null(), &mut now) == 0).then_some(now)
    }
}

/// Calls `handler` on `signal`, once, unless something is done on it already.
///
/// `handler` may use only what is safe in a signal handler.
#[cfg(any(target_os = "linux", test))]
pub(super) fn handle_if_default(signal: c_int, handler: extern "C" fn(c_int)) -> bool {
    if action(signal).is_none_or(|now| now.sa_sigaction != libc::SIG_DFL) {
        return false;
    }
    // SAFETY: the sigaction is zeroed, then given an empty mask and a handler of the type that sigaction expects
    // without SA_SIGINFO.
    unsafe {
        let mut new: libc::sigaction = std::mem::zeroed();
        new.sa_sigaction = handler as *const () as libc::sighandler_t;
        libc::sigemptyset(&mut new.sa_mask);
        new.sa_flags = libc::SA_RESETHAND;
        libc::sigaction(signal, &new, ptr::null_mut()) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn first(_: c_int) {}
    extern "C" fn second(_: c_int) {
        std::hint::black_box(());
    }

    #[test]
    fn a_signal_that_is_listened_to_keeps_its_listener() {
        assert!(handle_if_default(libc::SIGUSR1, first));
        assert!(!handle_if_default(libc::SIGUSR1, second));
        let now = action(libc::SIGUSR1).unwrap().sa_sigaction;
        assert_eq!(now, first as *const () as libc::sighandler_t);
    }

    #[test]
    fn an_ignored_signal_is_told_from_the_others() {
        // SAFETY: setting a signal that nothing else here uses to be ignored.
        unsafe { libc::signal(libc::SIGUSR2, libc::SIG_IGN) };
        assert!(is_ignored(libc::SIGUSR2));
        assert!(!is_ignored(libc::SIGCHLD) && !is_ignored(-1));
    }
}
