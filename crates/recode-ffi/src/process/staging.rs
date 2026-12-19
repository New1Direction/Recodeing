#[cfg(target_os = "linux")]
use std::ffi::c_int;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::ptr;

const MAX_MOUNT_SLOTS: usize = 16;
const MAX_MOUNT_PATH_BYTES: usize = 512;

struct MountSlot {
    state: std::sync::atomic::AtomicU8,
    bytes: [std::sync::atomic::AtomicU8; MAX_MOUNT_PATH_BYTES],
}

impl MountSlot {
    const fn new() -> Self {
        Self {
            state: std::sync::atomic::AtomicU8::new(0),
            bytes: [const { std::sync::atomic::AtomicU8::new(0) }; MAX_MOUNT_PATH_BYTES],
        }
    }
}

static MOUNT_SLOTS: [MountSlot; MAX_MOUNT_SLOTS] = [const { MountSlot::new() }; MAX_MOUNT_SLOTS];

#[cfg(target_os = "linux")]
static SIGNAL_HANDLERS_INSTALLED: std::sync::Once = std::sync::Once::new();

#[cfg(target_os = "linux")]
extern "C" fn staging_signal_handler(sig: c_int) {
    use std::sync::atomic::Ordering;
    for slot in &MOUNT_SLOTS {
        if slot.state.load(Ordering::Acquire) == 2 {
            let mut buf = [0u8; MAX_MOUNT_PATH_BYTES];
            let mut non_empty = false;
            for (i, dst) in buf.iter_mut().enumerate() {
                let b = slot.bytes[i].load(Ordering::Relaxed);
                *dst = b;
                if b == 0 {
                    break;
                }
                non_empty = true;
            }
            if non_empty {
                buf[MAX_MOUNT_PATH_BYTES - 1] = 0;
                // SAFETY: `buf` is stack-allocated and NUL-terminated; `umount2` is async-signal-safe (syscall wrapper).
                unsafe {
                    libc::umount2(buf.as_ptr().cast(), libc::MNT_DETACH);
                }
            }
            slot.state.store(0, Ordering::Release);
        }
    }
    // SAFETY: restoring default disposition and unblocking `sig` before re-raising preserves crash semantics.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, sig);
        libc::sigprocmask(libc::SIG_UNBLOCK, &set, ptr::null_mut());
        libc::raise(sig);
    }
}

fn ensure_staging_signal_handlers() {
    #[cfg(target_os = "linux")]
    SIGNAL_HANDLERS_INSTALLED.call_once(|| {
        // SAFETY: each sigaction is zeroed, then given an empty mask and a handler of the type
        // sigaction expects. The handler touches only atomics and async-signal-safe calls (umount2,
        // signal, sigprocmask, raise), and call_once installs it once.
        unsafe {
            for sig in [libc::SIGINT, libc::SIGTERM] {
                let mut act: libc::sigaction = std::mem::zeroed();
                act.sa_sigaction = staging_signal_handler as *const () as libc::sighandler_t;
                libc::sigemptyset(&mut act.sa_mask);
                act.sa_flags = libc::SA_RESETHAND;
                let _ = libc::sigaction(sig, &act, ptr::null_mut());
            }
        }
    });
}

/// Register an active staged mount path for async-signal-safe cleanup on `SIGINT`/`SIGTERM`.
pub fn register_staged_mount(path: &Path) -> Option<usize> {
    use std::sync::atomic::Ordering;

    let raw = path.as_os_str().as_bytes();
    if raw.is_empty() || raw.len() >= MAX_MOUNT_PATH_BYTES || raw.contains(&0) {
        return None;
    }
    ensure_staging_signal_handlers();
    for (idx, slot) in MOUNT_SLOTS.iter().enumerate() {
        if slot
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            for (i, b) in raw.iter().copied().enumerate() {
                slot.bytes[i].store(b, Ordering::Relaxed);
            }
            slot.bytes[raw.len()].store(0, Ordering::Relaxed);
            slot.state.store(2, Ordering::Release);
            return Some(idx);
        }
    }
    None
}

/// Unregister a previously registered mount cleanup slot.
pub fn unregister_staged_mount(slot: usize) {
    use std::sync::atomic::Ordering;

    if let Some(entry) = MOUNT_SLOTS.get(slot) {
        entry.state.store(0, Ordering::Release);
    }
}
