use std::ffi::{c_char, c_void};
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::process::{NativeError, c_string, checked};

unsafe extern "C" {
    fn rcn_watch_open(path: *const c_char, out: *mut *mut c_void) -> i32;
    fn rcn_watch_wait(watch: *mut c_void, timeout_ms: u32, what: *mut i32) -> i32;
    fn rcn_watch_wake(watch: *mut c_void) -> i32;
    fn rcn_watch_free(watch: *mut c_void);
}

/// Why [`Watch::wait`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woken {
    /// Nothing happened in the time given.
    Timeout,
    /// The file was written to, made longer or shorter, or its modification time was set.
    Changed,
    /// The file was deleted, renamed or replaced. That is final, so open a new watch.
    Gone,
    /// [`Watch::wake`] was called.
    Asked,
}

/// Tells when one regular file was written to, without looking at it again and again.
///
/// What happens to the file after [`Watch::open`] is kept until a wait reports it. So read the file
/// after opening the watch and again after each report, and nothing is missed.
///
/// One thread waits, and any thread wakes it, all through the same shared reference. If several
/// threads wait at once, a lock makes them take turns. The other sound way, a wait that takes
/// `&mut self`, would need a second type for whoever wakes, and both would have to own the handle.
///
/// # Limits
/// Writes through a memory mapping are reported late on macOS and never on Linux. What another
/// machine does on a network file system is not reported, nor is a rename of a folder above the file.
#[derive(Debug)]
pub struct Watch {
    handle: NonNull<c_void>,
    turn: Mutex<()>,
}

// SAFETY: the handle belongs to no thread. It is freed once, when nobody can refer to it any more.
unsafe impl Send for Watch {}
// SAFETY: the C API allows one wait at a time, which `turn` sees to, and a wake at any time.
unsafe impl Sync for Watch {}

impl Watch {
    /// Watches the regular file at `path`. A link there is refused and not followed, and so is
    /// anything else that is not a regular file.
    pub fn open(path: &Path) -> Result<Self, NativeError> {
        let path = c_string(path.as_os_str(), "watched path")?;
        let mut raw = ptr::null_mut();
        // SAFETY: path is a terminated string and raw is a writable out pointer, both live for the call.
        checked(unsafe { rcn_watch_open(path.as_ptr(), &mut raw) }, "watch")?;
        Ok(Self {
            handle: NonNull::new(raw).ok_or(NativeError::Invalid("watch handle"))?,
            turn: Mutex::new(()),
        })
    }

    /// Waits until something has happened since the last wait, for at most `time`, which is rounded
    /// up to a millisecond and ends after 49 days. When several things happened, each is one
    /// report: that it was woken first, then a change, then that the file is gone.
    ///
    /// While another thread waits, this one first waits for its turn. That is not part of `time`.
    pub fn wait(&self, time: Duration) -> Result<Woken, NativeError> {
        let time = u32::try_from(time.as_nanos().div_ceil(1_000_000)).unwrap_or(u32::MAX);
        // Nothing is behind the lock that a panic could have left half done.
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let mut what = 0;
        // SAFETY: the handle is live, no other thread waits on it, and what is a writable out pointer.
        let status = unsafe { rcn_watch_wait(self.handle.as_ptr(), time, &mut what) };
        checked(status, "watch wait")?;
        match what {
            0 => Ok(Woken::Timeout),
            1 => Ok(Woken::Changed),
            2 => Ok(Woken::Gone),
            3 => Ok(Woken::Asked),
            _ => Err(NativeError::Invalid("watch report")),
        }
    }

    /// Makes the wait that is under way return [`Woken::Asked`] at once, or else the next one.
    /// Several wakes before that are one.
    pub fn wake(&self) {
        // SAFETY: the handle is live, and the C API allows this from any thread, also during a wait.
        let status = unsafe { rcn_watch_wake(self.handle.as_ptr()) };
        debug_assert_eq!(status, 0, "a live handle can always be woken");
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the handle came from rcn_watch_open and is freed only here. Nobody can be using it,
        // because a wait and a wake both borrow self.
        unsafe { rcn_watch_free(self.handle.as_ptr()) }
    }
}
