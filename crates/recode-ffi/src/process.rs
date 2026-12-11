use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int, c_void};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};

use recode_core::config::BoothNetwork;

const OK: i32 = 0;
const SYSTEM_ERROR: i32 = -3;
const EV_STDOUT: i32 = 1;
const EV_STDERR: i32 = 2;
const EV_EXIT: i32 = 3;

#[repr(C)]
struct SpawnOpts {
    struct_size: u32,
    argv: *const *const c_char,
    envp: *const *const c_char,
    cwd: *const c_char,
    stdin_mode: i32,
    use_pty: i32,
    pty_rows: u16,
    pty_cols: u16,
    merge_stderr: i32,
    timeout_ms: u64,
    kill_grace_ms: u64,
    cap_head: u64,
    cap_tail: u64,
}

#[repr(C)]
#[derive(Default)]
struct PumpEvent {
    kind: i32,
    len: usize,
}

#[repr(C)]
#[derive(Default)]
struct ExitInfo {
    exited: i32,
    exit_code: i32,
    signaled: i32,
    term_signal: i32,
    timed_out: i32,
    cancelled: i32,
    spawn_errno: i32,
    reserved: i32,
    wall_ms: u64,
    stdout_bytes: u64,
    stderr_bytes: u64,
    stdout_dropped: u64,
    stderr_dropped: u64,
}

#[repr(C)]
struct NativeBuf {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

#[repr(C)]
struct JailOpts {
    struct_size: u32,
    mode: i32,
    network: i32,
    writable_roots: *const *const c_char,
    protected_paths: *const *const c_char,
    unreadable_paths: *const *const c_char,
}

#[repr(C)]
struct NativeJailCaps {
    fs_confine: i32,
    net_deny: i32,
    net_loopback: i32,
    hide_reads: i32,
    mechanism: [c_char; 64],
    detail: [c_char; 192],
}

unsafe extern "C" {
    fn rcn_last_errno() -> i32;
    fn rcn_file_has_xattrs(fd: i32, out: *mut i32) -> i32;
    fn rcn_file_has_acls(fd: i32, out: *mut i32) -> i32;
    fn rcn_open_directory(path: *const c_char, out_fd: *mut i32) -> i32;
    fn rcn_open_regular_beneath(root_fd: i32, relative: *const c_char, out_fd: *mut i32) -> i32;
    fn rcn_open_child_directory(parent_fd: i32, name: *const c_char, out_fd: *mut i32) -> i32;
    fn rcn_list_directory(
        dir_fd: i32,
        max_entries: u32,
        max_bytes: usize,
        out: *mut NativeBuf,
    ) -> i32;
    fn rcn_list_directory_prefix(
        dir_fd: i32,
        max_entries: u32,
        max_bytes: usize,
        out: *mut NativeBuf,
        truncated: *mut i32,
    ) -> i32;
    fn rcn_proc_spawn(opts: *const SpawnOpts, out: *mut *mut c_void) -> i32;
    fn rcn_proc_pump(
        proc: *mut c_void,
        wait_ms: i32,
        buf: *mut u8,
        cap: usize,
        event: *mut PumpEvent,
    ) -> i32;
    fn rcn_proc_exit_info(proc: *const c_void, out: *mut ExitInfo) -> i32;
    fn rcn_proc_terminate(proc: *mut c_void) -> i32;
    fn rcn_proc_retained(proc: *const c_void, stream: i32, out: *mut NativeBuf) -> i32;
    fn rcn_proc_free(proc: *mut c_void);
    fn rcn_buf_free(buf: *mut NativeBuf);
    fn rcn_jail_wrap(
        exe: *const c_char,
        opts: *const JailOpts,
        argv: *const *const c_char,
        out: *mut *mut *mut c_char,
    ) -> i32;
    fn rcn_jail_probe(out: *mut NativeJailCaps) -> i32;
    fn rcn_argv_free(argv: *mut *mut c_char);
    fn rcn_jail_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
    fn rcn_sha256(data: *const u8, len: usize, out: *mut u8);
}

/// An invalid argument or an error reported by the native library.
#[derive(Debug, thiserror::Error)]
pub enum NativeError {
    #[error("the process was cancelled before it started")]
    CancelledBeforeStart,
    #[error("invalid {0}: it contains a NUL byte or cannot be represented")]
    Invalid(&'static str),
    #[error("native {operation} failed (status {status}, OS error {os_error})")]
    Native {
        operation: &'static str,
        status: i32,
        os_error: i32,
    },
    #[error("the process may have started; its outcome is unknown ({source})")]
    OutcomeUnknown { source: Box<NativeError> },
}

impl recode_core::Coded for NativeError {
    fn code(&self) -> &'static str {
        match self {
            Self::CancelledBeforeStart => "cancelled_before_start",
            Self::Invalid(_) => "native_invalid_argument",
            Self::Native { .. } => "native_error",
            Self::OutcomeUnknown { .. } => "outcome_unknown",
        }
    }
}

fn unknown(error: NativeError) -> NativeError {
    NativeError::OutcomeUnknown {
        source: Box::new(error),
    }
}

fn checked(status: i32, operation: &'static str) -> Result<(), NativeError> {
    if status == OK {
        return Ok(());
    }
    let os_error = if status == SYSTEM_ERROR {
        // SAFETY: the C API returns the most recent error for this same thread.
        unsafe { rcn_last_errno() }
    } else {
        0
    };
    Err(NativeError::Native {
        operation,
        status,
        os_error,
    })
}

fn c_string(value: &OsStr, field: &'static str) -> Result<CString, NativeError> {
    CString::new(value.as_bytes()).map_err(|_| NativeError::Invalid(field))
}

fn c_strings(values: &[OsString], field: &'static str) -> Result<Vec<CString>, NativeError> {
    values.iter().map(|value| c_string(value, field)).collect()
}

fn pointers(values: &[CString]) -> Vec<*const c_char> {
    values
        .iter()
        .map(|value| value.as_ptr())
        .chain(std::iter::once(ptr::null()))
        .collect()
}

struct Process(NonNull<c_void>);
impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: this handle came from a successful spawn and is freed exactly once here.
        unsafe { rcn_proc_free(self.0.as_ptr()) }
    }
}

struct Buffer(NativeBuf);
impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the C API accepts both zeroed and successfully populated buffers.
        unsafe { rcn_buf_free(&mut self.0) }
    }
}

struct Argv(NonNull<*mut c_char>);
impl Drop for Argv {
    fn drop(&mut self) {
        // SAFETY: this array was returned by rcn_jail_wrap and is freed exactly once.
        unsafe { rcn_argv_free(self.0.as_ptr()) }
    }
}

/// The arguments and complete environment of one process.
pub struct ProcessOptions {
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub cwd: PathBuf,
    pub timeout_ms: u64,
}

/// The final status and bounded stdout/stderr of one process.
#[derive(Debug)]
pub struct ProcessResult {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub spawn_errno: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_dropped: u64,
    pub stderr_dropped: u64,
}

/// Host capabilities reported by the native sandbox probe, before validating any particular path.
#[derive(Debug)]
pub struct JailCapabilities {
    pub fs_confine: bool,
    pub net_deny: bool,
    pub net_loopback: bool,
    /// Reads of chosen paths can be refused ([`JailPolicy::unreadable`]).
    pub hide_reads: bool,
    pub mechanism: String,
    pub detail: String,
}

/// Probe the current host. A positive capability does not guarantee that a specific jail can start.
pub fn probe_jail() -> Result<JailCapabilities, NativeError> {
    let mut caps = NativeJailCaps {
        fs_confine: 0,
        net_deny: 0,
        net_loopback: 0,
        hide_reads: 0,
        mechanism: [0; 64],
        detail: [0; 192],
    };
    // SAFETY: caps has the C header's layout and is a valid writable out-parameter.
    checked(unsafe { rcn_jail_probe(&mut caps) }, "jail probe")?;
    let text = |value: &[c_char]| {
        let bytes: Vec<u8> = value
            .iter()
            .take_while(|ch| **ch != 0)
            .map(|ch| *ch as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(JailCapabilities {
        fs_confine: caps.fs_confine == 1,
        net_deny: caps.net_deny == 1,
        net_loopback: caps.net_loopback == 1,
        hide_reads: caps.hide_reads == 1,
        mechanism: text(&caps.mechanism),
        detail: text(&caps.detail),
    })
}

/// Whether this host's booth can keep chosen paths unreadable ([`JailPolicy::unreadable`]):
/// Seatbelt can, Landlock cannot. Probed once.
pub fn can_hide_reads() -> bool {
    static HIDES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HIDES.get_or_init(|| probe_jail().is_ok_and(|caps| caps.hide_reads))
}

/// Check the extended-attribute names visible on an open regular file.
/// Restricted names may be hidden by the filesystem. Unsupported hosts return an error.
pub fn file_has_visible_xattrs(file: &File) -> Result<bool, NativeError> {
    let mut has_attributes = 0i32;
    checked(
        // SAFETY: the borrowed file keeps its descriptor open, and the output pointer is valid.
        unsafe { rcn_file_has_xattrs(file.as_raw_fd(), &mut has_attributes) },
        "file attribute query",
    )?;
    Ok(has_attributes != 0)
}

/// Check whether extended or POSIX ACLs are present on an open regular file.
/// Unsupported hosts return an error.
pub fn file_has_acls(file: &File) -> Result<bool, NativeError> {
    let mut has_acls = 0i32;
    checked(
        // SAFETY: the borrowed file keeps its descriptor open, and the output pointer is valid.
        unsafe { rcn_file_has_acls(file.as_raw_fd(), &mut has_acls) },
        "file ACL query",
    )?;
    Ok(has_acls != 0)
}

/// Open a directory without following a symlink in its final component. Except for `/`, paths
/// must not have a trailing slash. Ancestor symlinks and mount points remain possible; the
/// returned file owns its descriptor.
pub fn open_directory(path: &Path) -> Result<File, NativeError> {
    let path = c_string(path.as_os_str(), "directory path")?;
    let mut fd = -1;
    checked(
        // SAFETY: the C string and output pointer remain valid during this call.
        unsafe { rcn_open_directory(path.as_ptr(), &mut fd) },
        "open directory",
    )?;
    take_open_fd(fd, "open directory")
}

/// Open a singly linked regular file beneath a borrowed directory handle without following links.
/// The returned file owns its descriptor. Concurrent writes, mount points or mount changes, and
/// replacement of a special file during the final open are not prevented by this operation.
pub fn open_regular_beneath(root: &File, relative: &Path) -> Result<File, NativeError> {
    let path = c_string(relative.as_os_str(), "relative file path")?;
    let mut fd = -1;
    checked(
        // SAFETY: the root descriptor remains open and the C string and output pointer are valid.
        unsafe { rcn_open_regular_beneath(root.as_raw_fd(), path.as_ptr(), &mut fd) },
        "open file beneath root",
    )?;
    take_open_fd(fd, "open file beneath root")
}

/// Type observed without following the directory entry. It may change immediately after listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryEntryKind {
    /// A directory as observed during listing.
    Directory,
    /// A regular file with exactly one link as observed during listing.
    Regular,
    /// A regular file with a link count other than one as observed during listing.
    HardLinkedRegular,
    /// A symbolic link, not followed by the listing.
    Symlink,
    /// Another known file type.
    Other,
    /// Its type could not be inspected.
    Unknown,
}

/// One filename and its observed type. The filename can contain non-UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: OsString,
    pub kind: DirectoryEntryKind,
}

/// Open one child directory without following symlinks. The returned file owns its descriptor.
/// Directory renames, mount points, and changes to the opened directory are not prevented.
pub fn open_child_directory(parent: &File, name: &OsStr) -> Result<File, NativeError> {
    let name = c_string(name, "child directory name")?;
    let mut fd = -1;
    checked(
        // SAFETY: parent stays open, and the C string and output pointer are valid for this call.
        unsafe { rcn_open_child_directory(parent.as_raw_fd(), name.as_ptr(), &mut fd) },
        "open child directory",
    )?;
    take_open_fd(fd, "open child directory")
}

/// List a borrowed directory with explicit entry and byte limits, without following symlinks.
/// A limit error returns no partial listing; filesystem I/O may block and entry types may change.
pub fn list_directory(
    directory: &File,
    max_entries: u32,
    max_bytes: usize,
) -> Result<Vec<DirectoryEntry>, NativeError> {
    let mut buf = Buffer(NativeBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    checked(
        // SAFETY: directory remains open, and the zeroed buffer is writable and freed on return.
        unsafe { rcn_list_directory(directory.as_raw_fd(), max_entries, max_bytes, &mut buf.0) },
        "list directory",
    )?;
    parse_directory_entries(&buf, max_entries, max_bytes)
}

/// List up to the entry limit; the boolean reports whether another entry was observed.
/// Byte-limit errors return no partial listing. Ordering and entry types may change immediately.
pub fn list_directory_prefix(
    directory: &File,
    max_entries: u32,
    max_bytes: usize,
) -> Result<(Vec<DirectoryEntry>, bool), NativeError> {
    let mut buf = Buffer(NativeBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    let mut truncated = 0;
    checked(
        // SAFETY: directory remains open; both output pointers are writable and the buffer is freed.
        unsafe {
            rcn_list_directory_prefix(
                directory.as_raw_fd(),
                max_entries,
                max_bytes,
                &mut buf.0,
                &mut truncated,
            )
        },
        "list directory prefix",
    )?;
    let entries = parse_directory_entries(&buf, max_entries, max_bytes)?;
    if !matches!(truncated, 0 | 1) || (truncated == 1 && entries.len() != max_entries as usize) {
        return Err(NativeError::Invalid("native directory listing"));
    }
    Ok((entries, truncated == 1))
}

fn parse_directory_entries(
    buf: &Buffer,
    max_entries: u32,
    max_bytes: usize,
) -> Result<Vec<DirectoryEntry>, NativeError> {
    if buf.0.len == 0 {
        return Ok(Vec::new());
    }
    if buf.0.ptr.is_null() || buf.0.len > max_bytes || buf.0.len >= buf.0.cap {
        return Err(NativeError::Invalid("native directory listing"));
    }
    // SAFETY: a successful native call returns len initialized bytes until the buffer is freed.
    let bytes = unsafe { std::slice::from_raw_parts(buf.0.ptr, buf.0.len) };
    if bytes.last() != Some(&0) {
        return Err(NativeError::Invalid("native directory listing"));
    }
    let mut entries = Vec::new();
    for record in bytes[..bytes.len() - 1].split(|byte| *byte == 0) {
        if record.len() < 2
            || record.len() > 256
            || record[1..].contains(&b'/')
            || &record[1..] == b"."
            || &record[1..] == b".."
        {
            return Err(NativeError::Invalid("native directory listing"));
        }
        let kind = match record[0] {
            b'd' => DirectoryEntryKind::Directory,
            b'f' => DirectoryEntryKind::Regular,
            b'h' => DirectoryEntryKind::HardLinkedRegular,
            b'l' => DirectoryEntryKind::Symlink,
            b'o' => DirectoryEntryKind::Other,
            b'u' => DirectoryEntryKind::Unknown,
            _ => return Err(NativeError::Invalid("native directory listing")),
        };
        entries.push(DirectoryEntry {
            name: OsString::from_vec(record[1..].to_vec()),
            kind,
        });
    }
    if entries.len() > max_entries as usize {
        return Err(NativeError::Invalid("native directory listing"));
    }
    Ok(entries)
}

fn take_open_fd(fd: i32, operation: &'static str) -> Result<File, NativeError> {
    if fd < 0 {
        return Err(NativeError::Native {
            operation,
            status: -9,
            os_error: 0,
        });
    }
    // SAFETY: success returns a new descriptor, and File is its sole owner.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// SHA-256 from the native library, for redacted journal records.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    // SAFETY: data is readable for its length and out has exactly 32 writable bytes.
    unsafe { rcn_sha256(data.as_ptr(), data.len(), out.as_mut_ptr()) };
    out
}

/// Run one process with no stdin and return when it exits or times out.
pub fn run(options: &ProcessOptions) -> Result<ProcessResult, NativeError> {
    run_inner(options, None)
}

/// Run one process while checking for cancellation. After dispatch, cancellation terminates the
/// process group and waits for native cleanup. It does not undo any effects the process made.
pub fn run_cancellable(
    options: &ProcessOptions,
    is_cancelled: &impl Fn() -> bool,
) -> Result<ProcessResult, NativeError> {
    run_inner(options, Some(is_cancelled))
}

fn run_inner(
    options: &ProcessOptions,
    is_cancelled: Option<&dyn Fn() -> bool>,
) -> Result<ProcessResult, NativeError> {
    if is_cancelled.is_some_and(|check| check()) {
        return Err(NativeError::CancelledBeforeStart);
    }
    if options.argv.is_empty() {
        return Err(NativeError::Invalid("arguments"));
    }
    let argv = c_strings(&options.argv, "argument")?;
    let argv_ptrs = pointers(&argv);
    let mut env = Vec::with_capacity(options.env.len());
    for (key, value) in &options.env {
        if key.as_bytes().is_empty() || key.as_bytes().contains(&b'=') {
            return Err(NativeError::Invalid("environment name"));
        }
        let mut pair = key.as_bytes().to_vec();
        pair.push(b'=');
        pair.extend_from_slice(value.as_bytes());
        env.push(CString::new(pair).map_err(|_| NativeError::Invalid("environment value"))?);
    }
    let env_ptrs = pointers(&env);
    let cwd = c_string(options.cwd.as_os_str(), "working directory")?;
    let opts = SpawnOpts {
        struct_size: std::mem::size_of::<SpawnOpts>() as u32,
        argv: argv_ptrs.as_ptr(),
        envp: env_ptrs.as_ptr(),
        cwd: cwd.as_ptr(),
        stdin_mode: 0,
        use_pty: 0,
        pty_rows: 0,
        pty_cols: 0,
        merge_stderr: 0,
        timeout_ms: options.timeout_ms,
        kill_grace_ms: 2000,
        cap_head: 16 * 1024,
        cap_tail: 48 * 1024,
    };
    let mut raw = ptr::null_mut();
    if is_cancelled.is_some_and(|check| check()) {
        return Err(NativeError::CancelledBeforeStart);
    }
    // SAFETY: opts matches the public C header, strings and pointer arrays outlive the call,
    // and raw is a valid out-parameter. The native library copies the spawn options.
    // The C contract does not promise that a failed spawn had no effects: launching the child
    // can precede a failure while adopting it. Treat every native spawn failure conservatively.
    checked(unsafe { rcn_proc_spawn(&opts, &mut raw) }, "spawn").map_err(unknown)?;
    let proc =
        Process(NonNull::new(raw).ok_or_else(|| unknown(NativeError::Invalid("process handle")))?);
    let mut chunk = [0u8; 4096];
    let mut termination_requested = false;
    loop {
        if !termination_requested && is_cancelled.is_some_and(|check| check()) {
            // SAFETY: the handle remains live and the C contract allows termination while pumping.
            checked(unsafe { rcn_proc_terminate(proc.0.as_ptr()) }, "terminate")
                .map_err(unknown)?;
            termination_requested = true;
        }
        let mut event = PumpEvent::default();
        checked(
            // SAFETY: proc is live, chunk is writable, and only this thread pumps the handle.
            unsafe {
                rcn_proc_pump(
                    proc.0.as_ptr(),
                    if is_cancelled.is_some() { 100 } else { 1000 },
                    chunk.as_mut_ptr(),
                    chunk.len(),
                    &mut event,
                )
            },
            "pump",
        )
        .map_err(unknown)?;
        if event.kind == EV_EXIT {
            break;
        }
    }
    let mut info = ExitInfo::default();
    checked(
        // SAFETY: proc is live, the exit event was observed, and info is writable.
        unsafe { rcn_proc_exit_info(proc.0.as_ptr(), &mut info) },
        "exit status",
    )
    .map_err(unknown)?;
    let stdout = retained(&proc, EV_STDOUT).map_err(unknown)?;
    let stderr = retained(&proc, EV_STDERR).map_err(unknown)?;
    Ok(ProcessResult {
        exit_code: (info.exited != 0).then_some(info.exit_code),
        signal: (info.signaled != 0).then_some(info.term_signal),
        timed_out: info.timed_out != 0,
        cancelled: info.cancelled != 0,
        spawn_errno: (info.spawn_errno != 0).then_some(info.spawn_errno),
        stdout,
        stderr,
        stdout_dropped: info.stdout_dropped,
        stderr_dropped: info.stderr_dropped,
    })
}

fn retained(proc: &Process, stream: i32) -> Result<String, NativeError> {
    let mut buf = Buffer(NativeBuf {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    });
    checked(
        // SAFETY: proc is live and buf is a zeroed output buffer owned by this function.
        unsafe { rcn_proc_retained(proc.0.as_ptr(), stream, &mut buf.0) },
        "capture",
    )?;
    if buf.0.len == 0 {
        return Ok(String::new());
    }
    if buf.0.ptr.is_null() {
        return Err(NativeError::Invalid("native output buffer"));
    }
    // SAFETY: the native API guarantees ptr points to len initialized bytes until buf is freed.
    let bytes = unsafe { std::slice::from_raw_parts(buf.0.ptr, buf.0.len) };
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// Prepare a workspace-write, network-denied jail. An unsupported jail is an error.
pub fn wrap_jail(exe: &Path, root: &Path, argv: &[OsString]) -> Result<Vec<OsString>, NativeError> {
    wrap_jail_with_protected(exe, root, &[], argv)
}

/// Prepare a jail that also keeps the supplied paths read-only, with the network off.
/// Unsupported combinations are refused by the native layer; in particular, some Linux temporary
/// paths cannot be protected.
pub fn wrap_jail_with_protected(
    exe: &Path,
    root: &Path,
    protected: &[PathBuf],
    argv: &[OsString],
) -> Result<Vec<OsString>, NativeError> {
    let policy = JailPolicy {
        root,
        writable: &[],
        protected,
        unreadable: &[],
        network: BoothNetwork::Deny,
    };
    wrap_jail_with_policy(exe, &policy, argv)
}

/// What a workspace-write jail lets a command do, besides writing its temp folder.
#[derive(Clone, Copy, Debug)]
pub struct JailPolicy<'a> {
    /// The folder the command may write under: the project root.
    pub root: &'a Path,
    /// More folders the command may write under. Each must exist.
    pub writable: &'a [PathBuf],
    /// Paths inside the root that stay read-only.
    pub protected: &'a [PathBuf],
    /// Paths the command may not read, such as credential stores; each is also kept from being
    /// changed or moved. Only where [`can_hide_reads`]: elsewhere a non-empty list is refused.
    pub unreadable: &'a [PathBuf],
    /// What the command may reach over the network.
    pub network: BoothNetwork,
}

/// The native `RCN_NET_*` value for a network setting.
fn native_network(network: BoothNetwork) -> i32 {
    match network {
        BoothNetwork::Deny => 0,
        BoothNetwork::Loopback => 1,
        BoothNetwork::Allow => 2,
    }
}

/// Prepare a workspace-write jail as `policy` says. A request this machine cannot enforce, such
/// as a loopback-only network on Linux, is refused with native status -4 (unsupported).
pub fn wrap_jail_with_policy(
    exe: &Path,
    policy: &JailPolicy<'_>,
    argv: &[OsString],
) -> Result<Vec<OsString>, NativeError> {
    if argv.is_empty() {
        return Err(NativeError::Invalid("arguments"));
    }
    let exe = c_string(exe.as_os_str(), "launcher")?;
    let root = c_string(policy.root.as_os_str(), "project root")?;
    let extra_roots = policy
        .writable
        .iter()
        .map(|path| c_string(path.as_os_str(), "writable folder"))
        .collect::<Result<Vec<_>, _>>()?;
    let roots: Vec<*const c_char> = std::iter::once(root.as_ptr())
        .chain(extra_roots.iter().map(|path| path.as_ptr()))
        .chain(std::iter::once(ptr::null()))
        .collect();
    let protected_strings = policy
        .protected
        .iter()
        .map(|path| c_string(path.as_os_str(), "protected path"))
        .collect::<Result<Vec<_>, _>>()?;
    let protected_ptrs = pointers(&protected_strings);
    let unreadable_strings = policy
        .unreadable
        .iter()
        .map(|path| c_string(path.as_os_str(), "unreadable path"))
        .collect::<Result<Vec<_>, _>>()?;
    let unreadable_ptrs = pointers(&unreadable_strings);
    let args = c_strings(argv, "argument")?;
    let args_ptrs = pointers(&args);
    let opts = JailOpts {
        struct_size: std::mem::size_of::<JailOpts>() as u32,
        mode: 2,
        network: native_network(policy.network),
        writable_roots: roots.as_ptr(),
        protected_paths: if protected_strings.is_empty() {
            ptr::null()
        } else {
            protected_ptrs.as_ptr()
        },
        unreadable_paths: if unreadable_strings.is_empty() {
            ptr::null()
        } else {
            unreadable_ptrs.as_ptr()
        },
    };
    let mut raw = ptr::null_mut();
    checked(
        // SAFETY: all pointers refer to live NUL-terminated inputs and raw is a writable out-pointer.
        unsafe { rcn_jail_wrap(exe.as_ptr(), &opts, args_ptrs.as_ptr(), &mut raw) },
        "jail setup",
    )?;
    let owned = Argv(NonNull::new(raw).ok_or(NativeError::Invalid("jail arguments"))?);
    let mut result = Vec::new();
    // The native contract returns a NULL-terminated array; cap the scan defensively.
    for index in 0..8192 {
        // SAFETY: the array is valid and NULL-terminated by the native contract.
        let item = unsafe { *owned.0.as_ptr().add(index) };
        if item.is_null() {
            return Ok(result);
        }
        // SAFETY: each non-null item is a NUL-terminated string owned by the array.
        let bytes = unsafe { CStr::from_ptr(item) }.to_bytes().to_vec();
        result.push(OsString::from_vec(bytes));
    }
    Err(NativeError::Invalid("jail argument list"))
}

/// Invoke the native jail launcher before any application threads have started.
pub fn jail_main(argv: &[OsString]) -> Result<i32, NativeError> {
    let args = c_strings(argv, "launcher argument")?;
    let mut ptrs: Vec<*mut c_char> = args.iter().map(|arg| arg.as_ptr().cast_mut()).collect();
    ptrs.push(ptr::null_mut());
    let argc = i32::try_from(args.len()).map_err(|_| NativeError::Invalid("launcher arguments"))?;
    // SAFETY: the pointer array and its NUL-terminated strings live for the call. On success the
    // launcher replaces this process; on failure it returns an exit status without retaining them.
    Ok(unsafe { rcn_jail_main(argc, ptrs.as_mut_ptr()) })
}

/// Clone a regular file using copy-on-write (`clonefile` on macOS APFS, `FICLONE` on Linux),
/// falling back to a regular byte copy if copy-on-write is unsupported.
pub fn clone_or_copy_file(src: &Path, dst: &Path) -> std::io::Result<()> {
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
                return Ok(());
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if reflink_file(src, dst).is_ok() {
            return Ok(());
        }
    }
    std::fs::copy(src, dst).map(|_| ())
}

/// Clone a regular file on Linux via `FICLONE` ioctl without following symlinks (`O_NOFOLLOW`).
#[cfg(target_os = "linux")]
pub fn reflink_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    const FICLONE: libc::Ioctl = 0x4004_9409_u64 as libc::Ioctl;
    let src_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(src)?;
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
    if let Ok(meta) = src_file.metadata() {
        let _ = dst_file.set_permissions(meta.permissions());
    }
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
    if s.is_empty() || s.contains(',') || s.contains(':') || s.contains('\0') {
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
    SIGNAL_HANDLERS_INSTALLED.call_once(|| unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM] {
            let mut act: libc::sigaction = std::mem::zeroed();
            act.sa_sigaction = staging_signal_handler as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut act.sa_mask);
            act.sa_flags = libc::SA_RESETHAND;
            let _ = libc::sigaction(sig, &act, ptr::null_mut());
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
