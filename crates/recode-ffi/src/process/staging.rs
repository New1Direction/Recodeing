#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::ffi::CString;
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::ffi::c_int;
use std::fs::File;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::fd::AsRawFd;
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
        if slot
            .state
            .compare_exchange(2, 3, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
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
        // A program that listens to a signal itself stops its work in order, and that takes the mount away.
        // The handler touches only atomics and async-signal-safe calls (umount2, signal, sigprocmask, raise).
        for sig in [libc::SIGINT, libc::SIGTERM] {
            super::signals::handle_if_default(sig, staging_signal_handler);
        }
    });
}

/// Register an active staged mount path for async-signal-safe cleanup on `SIGINT`/`SIGTERM`, where
/// nothing else in this program listens to them.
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
        let _ = entry
            .state
            .compare_exchange(2, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// Copy-on-write clone an already-open regular file `src` into an already-open destination
/// directory `dst_dir` as a brand-new entry named `leaf`, enforcing `max_bytes` on the cloned
/// result. Uses `fclonefileat` on macOS APFS and `openat(O_CREAT|O_EXCL|O_NOFOLLOW)` + `FICLONE`
/// on Linux — zero path traversal, swap races, or post-stat growth bypasses.
pub fn clone_open_file_to_dir(
    src: &File,
    dst_dir: &File,
    leaf: &OsStr,
    max_bytes: u64,
) -> std::io::Result<u64> {
    let raw = leaf.as_bytes();
    if raw.is_empty() || raw == b"." || raw == b".." || raw.contains(&b'/') || raw.contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid destination file name",
        ));
    }
    let meta = src.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "clone source must be a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::FileTooLarge,
            "clone source exceeds size limit",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn fclonefileat(
                srcfd: libc::c_int,
                dst_dirfd: libc::c_int,
                dst: *const libc::c_char,
                flags: u32,
            ) -> libc::c_int;
        }
        let leaf_c = CString::new(raw).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in file name")
        })?;
        // SAFETY: `src` and `dst_dir` are valid open descriptors and `leaf_c` is NUL-terminated.
        let rc = unsafe { fclonefileat(src.as_raw_fd(), dst_dir.as_raw_fd(), leaf_c.as_ptr(), 0) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            return Err(if err.raw_os_error() == Some(libc::EINVAL) {
                std::io::Error::new(std::io::ErrorKind::Unsupported, err)
            } else {
                err
            });
        }
        // SAFETY: `libc::stat` is a plain C struct; zero-initialization is valid before `fstatat`.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `dst_dir` is a valid directory fd, `leaf_c` is NUL-terminated, and `st` is valid writable memory.
        let stat_rc = unsafe {
            libc::fstatat(
                dst_dir.as_raw_fd(),
                leaf_c.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        let cloned_len = if stat_rc == 0 && (st.st_mode & libc::S_IFMT) == libc::S_IFREG {
            u64::try_from(st.st_size).ok()
        } else {
            None
        };
        if let Some(len) = cloned_len
            && len <= max_bytes
        {
            return Ok(len);
        }
        // SAFETY: `dst_dir` is a valid directory fd and `leaf_c` is NUL-terminated.
        unsafe {
            libc::unlinkat(dst_dir.as_raw_fd(), leaf_c.as_ptr(), 0);
        }
        let kind = if cloned_len.is_some() {
            std::io::ErrorKind::FileTooLarge
        } else {
            std::io::ErrorKind::InvalidInput
        };
        Err(std::io::Error::new(
            kind,
            "cloned file exceeded size limit or changed type",
        ))
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::FromRawFd;
        use std::os::unix::fs::PermissionsExt;

        const FICLONE: libc::Ioctl = 0x4004_9409_u64 as libc::Ioctl;
        let leaf_c = CString::new(raw).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in file name")
        })?;
        let mode = (meta.permissions().mode() & 0o777) as libc::mode_t;
        // SAFETY: `dst_dir` is a valid directory fd and `leaf_c` is NUL-terminated.
        let dst_fd = unsafe {
            libc::openat(
                dst_dir.as_raw_fd(),
                leaf_c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                mode as libc::c_uint,
            )
        };
        if dst_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `dst_fd` was just returned by `openat` and is uniquely owned here.
        let dst_file = unsafe { File::from_raw_fd(dst_fd) };
        // SAFETY: both descriptors are valid open regular files for the synchronous ioctl call.
        let rc = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE, src.as_raw_fd()) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            drop(dst_file);
            // SAFETY: `dst_dir` is a valid directory fd and `leaf_c` is NUL-terminated.
            unsafe {
                libc::unlinkat(dst_dir.as_raw_fd(), leaf_c.as_ptr(), 0);
            }
            return Err(if err.raw_os_error() == Some(libc::EINVAL) {
                std::io::Error::new(std::io::ErrorKind::Unsupported, err)
            } else {
                err
            });
        }
        let cloned_len = dst_file
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len());
        let Some(len) = cloned_len.filter(|&n| n <= max_bytes) else {
            drop(dst_file);
            // SAFETY: `dst_dir` is a valid directory fd and `leaf_c` is NUL-terminated.
            unsafe {
                libc::unlinkat(dst_dir.as_raw_fd(), leaf_c.as_ptr(), 0);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                "cloned file exceeded size limit",
            ));
        };
        let _ = dst_file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777));
        Ok(len)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = dst_dir;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "copy-on-write cloning is unsupported on this platform",
        ))
    }
}

/// Clone a regular file using copy-on-write (`clonefile` on macOS APFS, `FICLONE` on Linux),
/// falling back to a symlink-safe byte copy (`O_NOFOLLOW` + `O_CREAT|O_EXCL`) if copy-on-write
/// is unsupported. Refuses symlinks at either endpoint.
pub fn clone_or_copy_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_meta = std::fs::symlink_metadata(src)?;
    if !src_meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "clone source must be a regular file",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        if let (Ok(src_c), Ok(dst_c)) = (
            CString::new(src.as_os_str().as_bytes()),
            CString::new(dst.as_os_str().as_bytes()),
        ) {
            // CLONE_NOFOLLOW (0x0001 == libc::FSOPT_NOFOLLOW) avoids following a symlink swapped onto `src`.
            // SAFETY: both pointers are valid NUL-terminated C strings for the call duration.
            let rc =
                unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), libc::FSOPT_NOFOLLOW) };
            if rc == 0 {
                match std::fs::symlink_metadata(dst) {
                    Ok(meta) if meta.is_file() => return Ok(()),
                    Ok(meta) if meta.is_dir() => {
                        let _ = std::fs::remove_dir_all(dst);
                    }
                    _ => {
                        let _ = std::fs::remove_file(dst);
                    }
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "clone source changed to a non-regular entry",
                ));
            }
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::AlreadyExists {
                return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        match reflink_file(src, dst) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Err(err),
            Err(_) => {}
        }
    }
    copy_regular_nofollow(src, dst)
}

fn copy_regular_nofollow(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut src_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(src)?;
    let meta = src_file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "copy source must be a regular file",
        ));
    }
    let mut dst_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dst)?;
    if let Err(err) = std::io::copy(&mut src_file, &mut dst_file) {
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        return Err(err);
    }
    let mode = meta.permissions().mode() & 0o777;
    let _ = dst_file.set_permissions(std::fs::Permissions::from_mode(mode));
    Ok(())
}

/// Clone a regular file on Linux via `FICLONE` ioctl without following symlinks (`O_NOFOLLOW`).
#[cfg(target_os = "linux")]
pub fn reflink_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    const FICLONE: libc::Ioctl = 0x4004_9409_u64 as libc::Ioctl;
    let src_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(src)?;
    let meta = src_file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "reflink source must be a regular file",
        ));
    }
    let dst_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dst)?;
    // SAFETY: both file descriptors are valid open files owned by this frame; FICLONE mutates only dst's extents.
    let rc = unsafe { libc::ioctl(dst_file.as_raw_fd(), FICLONE, src_file.as_raw_fd()) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        return Err(err);
    }
    let mode = meta.permissions().mode() & 0o777;
    let _ = dst_file.set_permissions(std::fs::Permissions::from_mode(mode));
    Ok(())
}

/// Reflink is unsupported on non-Linux hosts (`ErrorKind::Unsupported`).
#[cfg(not(target_os = "linux"))]
pub fn reflink_file(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "FICLONE reflink is only supported on Linux",
    ))
}

#[cfg(target_os = "linux")]
fn validate_overlay_component(path: &Path) -> std::io::Result<String> {
    let s = path.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "overlayfs path must be valid UTF-8",
        )
    })?;
    if s.is_empty() || s.contains(',') || s.contains(':') || s.contains('\\') || s.contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "overlayfs path contains forbidden delimiter or NUL",
        ));
    }
    Ok(s.to_owned())
}

/// Mount a Linux kernel `overlayfs` view at `merged`.
#[cfg(target_os = "linux")]
pub fn mount_overlayfs(
    lower: &Path,
    upper: &Path,
    work: &Path,
    merged: &Path,
) -> std::io::Result<()> {
    let lower_s = validate_overlay_component(lower)?;
    let upper_s = validate_overlay_component(upper)?;
    let work_s = validate_overlay_component(work)?;
    let opts = format!("lowerdir={lower_s},upperdir={upper_s},workdir={work_s}");
    let source = CString::new("overlay")
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad source"))?;
    let target = CString::new(merged.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad merged path"))?;
    let fstype = CString::new("overlay")
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad fstype"))?;
    let data = CString::new(opts)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad mount opts"))?;
    // SAFETY: all pointers are valid NUL-terminated C strings for the synchronous mount syscall.
    let rc = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            0,
            data.as_ptr().cast(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Overlayfs mounting is unsupported on non-Linux hosts (`ErrorKind::Unsupported`).
#[cfg(not(target_os = "linux"))]
pub fn mount_overlayfs(
    _lower: &Path,
    _upper: &Path,
    _work: &Path,
    _merged: &Path,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "overlayfs is only supported on Linux",
    ))
}

/// Detach an active Linux `overlayfs` mount via `umount2(..., MNT_DETACH)`.
#[cfg(target_os = "linux")]
pub fn unmount_overlayfs(merged: &Path) -> std::io::Result<()> {
    let target = CString::new(merged.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad mount path"))?;
    // SAFETY: `target` is a valid NUL-terminated C string.
    let rc = unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Overlayfs unmounting is unsupported on non-Linux hosts (`ErrorKind::Unsupported`).
#[cfg(not(target_os = "linux"))]
pub fn unmount_overlayfs(_merged: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "overlayfs is only supported on Linux",
    ))
}

#[cfg(all(test, unix))]
mod copy_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn clone_or_copy_file_refuses_symlinks_at_source_and_destination() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        let src = dir.path().join("src.txt");
        let dst = dir.path().join("dst.txt");
        fs::write(&outside, "private").unwrap();
        fs::write(&src, "from-project").unwrap();

        // A symlink at dst must never be followed into `outside`.
        symlink(&outside, &dst).unwrap();
        assert!(clone_or_copy_file(&src, &dst).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "private");

        // A symlink at src must never copy `outside` into a new file.
        let src_link = dir.path().join("src-link.txt");
        let dst2 = dir.path().join("dst2.txt");
        symlink(&outside, &src_link).unwrap();
        assert!(clone_or_copy_file(&src_link, &dst2).is_err());
        assert!(!dst2.exists());
    }

    #[test]
    fn clone_open_file_to_dir_refuses_directories_and_invalid_names() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("subdir");
        let dst_dir_path = dir.path().join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir_path).unwrap();
        let src_file_path = dir.path().join("src.txt");
        fs::write(&src_file_path, "hello").unwrap();

        let src_file = File::open(&src_file_path).unwrap();
        let dir_as_src = File::open(&src_dir).unwrap();
        let dst_dir = File::open(&dst_dir_path).unwrap();

        assert!(clone_open_file_to_dir(&dir_as_src, &dst_dir, OsStr::new("bad"), 1024).is_err());
        assert!(clone_open_file_to_dir(&src_file, &dst_dir, OsStr::new("../bad"), 1024).is_err());
        assert!(clone_open_file_to_dir(&src_file, &dst_dir, OsStr::new("a/b"), 1024).is_err());
        assert!(clone_open_file_to_dir(&src_file, &dst_dir, OsStr::new("too_big.txt"), 2).is_err());
        assert!(!dst_dir_path.join("too_big.txt").exists());
        #[cfg(target_os = "macos")]
        {
            let len = clone_open_file_to_dir(&src_file, &dst_dir, OsStr::new("cloned.txt"), 1024)
                .unwrap();
            assert_eq!(len, 5);
            assert_eq!(
                fs::read_to_string(dst_dir_path.join("cloned.txt")).unwrap(),
                "hello"
            );
        }
    }
}
