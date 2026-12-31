use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int, c_void};
use std::fs::File;
use std::ops::Range;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};

use crate::groups::{self, Group, Starting};
use recode_core::config::BoothNetwork;
use retained::{KEPT_HEAD, KEPT_TAIL, Retained, split_at_gap};

mod files;
mod retained;
mod signals;
mod staging;

pub use files::{
    DirectoryEntry, DirectoryEntryKind, file_has_acls, file_has_visible_xattrs, list_directory,
    list_directory_prefix, open_child_directory, open_directory, open_regular_beneath,
};
pub use signals::is_ignored;
pub use staging::{
    clone_open_file_to_dir, clone_or_copy_file, mount_overlayfs, reflink_file,
    register_staged_mount, unmount_overlayfs, unregister_staged_mount,
};

const OK: i32 = 0;
const SYSTEM_ERROR: i32 = -3;
const CLOSED: i32 = -6;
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
    cpu_us: u64,
    peak_bytes: u64,
    has_usage: i32,
    has_peak: i32,
}

// The native library fills all of its own struct, so it would write past the end of a smaller one here.
const _: () = assert!(std::mem::size_of::<ExitInfo>() == 96);

#[repr(C)]
pub(crate) struct NativeBuf {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

impl NativeBuf {
    pub(crate) const EMPTY: Self = Self {
        ptr: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
}

#[repr(C)]
struct JailOpts {
    struct_size: u32,
    mode: i32,
    network: i32,
    writable_roots: *const *const c_char,
    protected_paths: *const *const c_char,
    unreadable_paths: *const *const c_char,
    git_guard_root: *const c_char,
    project_root: *const c_char,
    home_root: *const c_char,
    home_kept: *const *const c_char,
    refused_ports: *const u16,
    refused_sockets: *const *const c_char,
}

#[repr(C)]
struct NativeJailCaps {
    fs_confine: i32,
    net_deny: i32,
    net_loopback: i32,
    hide_reads: i32,
    net_refuse: i32,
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
    fn rcn_proc_pid(proc: *const c_void) -> i64;
    fn rcn_proc_exit_info(proc: *const c_void, out: *mut ExitInfo) -> i32;
    fn rcn_proc_signal(proc: *mut c_void, signo: i32) -> i32;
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

pub(crate) fn checked(status: i32, operation: &'static str) -> Result<(), NativeError> {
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

pub(crate) fn c_string(value: &OsStr, field: &'static str) -> Result<CString, NativeError> {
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

pub(crate) struct Buffer(pub(crate) NativeBuf);

impl Buffer {
    pub(crate) fn bytes(&self) -> &[u8] {
        if self.0.ptr.is_null() {
            return &[];
        }
        // SAFETY: the C API fills len bytes at ptr, and only the drop of this buffer frees them.
        unsafe { std::slice::from_raw_parts(self.0.ptr, self.0.len) }
    }
}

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
    /// The runner confirmed the process group was gone before final cleanup.
    /// A successful shell can still have children that cleanup must stop.
    pub group_closed: bool,
    pub signal: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub spawn_errno: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_dropped: u64,
    pub stderr_dropped: u64,
    /// Where the note about the dropped bytes stands in `stdout`: what comes before it is the start
    /// of the stream and what follows is its end. `None` when nothing was dropped.
    pub stdout_gap: Option<Range<usize>>,
    /// The same for `stderr`.
    pub stderr_gap: Option<Range<usize>>,
    /// `None` when the system did not say it, because something else in this program collected the command.
    pub usage: Option<Usage>,
}

/// What a command used, together with every process below it whose parent waited for it, such as what a shell runs in
/// the foreground.
///
/// # Limits
/// A process that nobody waited for is not in it, such as one that was left running in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    /// Processor time, user and system, in microseconds. It is the sum over all of them, so it can be more than the
    /// time that passed.
    pub cpu_us: u64,
    /// The most memory (resident) that one of them had at a time, in bytes: that of the largest, not the sum.
    /// `None` on Linux for a command that needed no more than this program had needed until it started the command.
    /// What the system says there is the larger of the two.
    pub peak_bytes: Option<u64>,
}

/// Host capabilities reported by the native sandbox probe, before validating any particular path.
#[derive(Debug)]
pub struct JailCapabilities {
    pub fs_confine: bool,
    pub net_deny: bool,
    pub net_loopback: bool,
    /// Reads of chosen paths can be refused ([`JailPolicy::unreadable`]).
    pub hide_reads: bool,
    /// Chosen servers can be refused while the network is on ([`JailPolicy::refused_ports`]).
    pub net_refuse: bool,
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
        net_refuse: 0,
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
        net_refuse: caps.net_refuse == 1,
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

/// Whether this host's booth can keep a command from chosen servers while its network is on
/// ([`JailPolicy::refused_ports`]): Seatbelt can, Landlock cannot. Probed once.
pub fn can_refuse_servers() -> bool {
    static REFUSES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REFUSES.get_or_init(|| probe_jail().is_ok_and(|caps| caps.net_refuse))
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
    run_inner(options, None, None)
}

/// Run one process while checking for cancellation (terminates process group and cleans up).
pub fn run_cancellable(
    options: &ProcessOptions,
    is_cancelled: &impl Fn() -> bool,
) -> Result<ProcessResult, NativeError> {
    run_inner(options, Some(is_cancelled), None)
}

type ChunkCallback<'a> = &'a mut dyn FnMut(bool, &[u8]);

/// Run one process while streaming raw stdout/stderr pump chunks (`is_stderr`, `bytes`) live.
pub fn run_streaming(
    options: &ProcessOptions,
    is_cancelled: Option<&dyn Fn() -> bool>,
    on_chunk: ChunkCallback<'_>,
) -> Result<ProcessResult, NativeError> {
    run_inner(options, is_cancelled, Some(on_chunk))
}

fn run_inner(
    options: &ProcessOptions,
    is_cancelled: Option<&dyn Fn() -> bool>,
    mut on_chunk: Option<ChunkCallback<'_>>,
) -> Result<ProcessResult, NativeError> {
    let asks = is_cancelled.is_some();
    // The end of this program is one for its commands too.
    let is_cancelled = || groups::is_the_end() || is_cancelled.is_some_and(|check| check());
    if is_cancelled() {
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
        cap_head: KEPT_HEAD as u64,
        cap_tail: KEPT_TAIL as u64,
    };
    let mut raw = ptr::null_mut();
    let Some(starting) = Starting::begin().filter(|_| !is_cancelled()) else {
        return Err(NativeError::CancelledBeforeStart);
    };
    // SAFETY: opts matches the C header, strings/arrays outlive the call, raw is a valid out-param.
    checked(unsafe { rcn_proc_spawn(&opts, &mut raw) }, "spawn").map_err(unknown)?;
    let proc =
        Process(NonNull::new(raw).ok_or_else(|| unknown(NativeError::Invalid("process handle")))?);
    // SAFETY: proc is live, and the call only reads its number.
    let leader = unsafe { rcn_proc_pid(proc.0.as_ptr()) };
    // The command leads a group of its own, which whoever ends this program reaches.
    let _group = Group::led_by(u32::try_from(leader).ok());
    drop(starting);
    let is_watched = asks || on_chunk.is_some();
    let mut chunk = [0u8; 4096];
    let mut termination_requested = false;
    loop {
        if !termination_requested && is_cancelled() {
            // SAFETY: the handle remains live and the C contract allows termination while pumping.
            checked(unsafe { rcn_proc_terminate(proc.0.as_ptr()) }, "terminate")
                .map_err(unknown)?;
            termination_requested = true;
        }
        let wait_ms = if is_watched { 80 } else { 1000 };
        let mut event = PumpEvent::default();
        checked(
            // SAFETY: proc is live, chunk is writable, and only this thread pumps the handle.
            unsafe {
                rcn_proc_pump(
                    proc.0.as_ptr(),
                    wait_ms,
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
        if (event.kind == EV_STDOUT || event.kind == EV_STDERR)
            && event.len > 0
            && let Some(cb) = on_chunk.as_deref_mut()
        {
            cb(
                event.kind == EV_STDERR,
                &chunk[..event.len.min(chunk.len())],
            );
        }
    }
    let mut info = ExitInfo::default();
    checked(
        // SAFETY: proc is live, the exit event was observed, and info is writable.
        unsafe { rcn_proc_exit_info(proc.0.as_ptr(), &mut info) },
        "exit status",
    )
    .map_err(unknown)?;
    let (stdout, stdout_gap) = retained(&proc, EV_STDOUT, info.stdout_dropped).map_err(unknown)?;
    let (stderr, stderr_gap) = retained(&proc, EV_STDERR, info.stderr_dropped).map_err(unknown)?;
    Ok(ProcessResult {
        exit_code: (info.exited != 0).then_some(info.exit_code),
        // SAFETY: the handle is live after EV_EXIT. Signal zero only queries its group.
        group_closed: unsafe { rcn_proc_signal(proc.0.as_ptr(), 0) } == CLOSED,
        signal: (info.signaled != 0).then_some(info.term_signal),
        timed_out: info.timed_out != 0,
        cancelled: info.cancelled != 0,
        spawn_errno: (info.spawn_errno != 0).then_some(info.spawn_errno),
        stdout,
        stderr,
        stdout_dropped: info.stdout_dropped,
        stderr_dropped: info.stderr_dropped,
        stdout_gap,
        stderr_gap,
        usage: (info.has_usage != 0).then(|| Usage {
            cpu_us: info.cpu_us,
            peak_bytes: (info.has_peak != 0).then_some(info.peak_bytes),
        }),
    })
}

fn retained(proc: &Process, stream: i32, dropped: u64) -> Result<Retained, NativeError> {
    let mut buf = Buffer(NativeBuf::EMPTY);
    checked(
        // SAFETY: proc is live and buf is a zeroed output buffer owned by this function.
        unsafe { rcn_proc_retained(proc.0.as_ptr(), stream, &mut buf.0) },
        "capture",
    )?;
    if buf.0.len == 0 {
        return Ok((String::new(), None));
    }
    if buf.0.ptr.is_null() {
        return Err(NativeError::Invalid("native output buffer"));
    }
    // SAFETY: the native API guarantees ptr points to len initialized bytes until buf is freed.
    let bytes = unsafe { std::slice::from_raw_parts(buf.0.ptr, buf.0.len) };
    split_at_gap(bytes, dropped)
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
        root: &root.canonicalize().unwrap_or_else(|_| root.into()),
        writable: &[],
        protected,
        unreadable: &[],
        git_guard: false,
        home: None,
        home_kept: &[],
        network: BoothNetwork::Deny,
        refused_ports: &[],
        refused_sockets: &[],
    };
    wrap_jail_with_policy(exe, &policy, argv)
}

/// What a workspace-write jail lets a command do, besides writing its temp folder.
#[derive(Clone, Copy, Debug)]
pub struct JailPolicy<'a> {
    /// The folder the command may write under: the project root, resolved when the work began. A link on the way to it
    /// was put there since, and is refused.
    pub root: &'a Path,
    /// More folders the command may write under. Each must exist.
    pub writable: &'a [PathBuf],
    /// Paths inside the root that stay read-only.
    pub protected: &'a [PathBuf],
    /// Paths the command may not read, such as credential stores; each is also kept from being
    /// changed or moved. Only where [`can_hide_reads`]: elsewhere a non-empty list is refused.
    pub unreadable: &'a [PathBuf],
    /// Keep what git runs later out of the command's reach under `root`: nothing named `.git`
    /// may be made, changed or moved there, nor the hooks, settings and submodule folders in a
    /// folder of that name. Only where a protected path can be kept (macOS): elsewhere `true`
    /// is refused.
    pub git_guard: bool,
    /// The person's home folder, when one of the writable folders is it or holds it. An entry directly in it whose name
    /// starts with a dot stays as it is, with all that is in it. On Linux nothing new can be made beside the entries
    /// that are there. It must exist.
    pub home: Option<&'a Path>,
    /// More paths in [`JailPolicy::home`] that stay as they are. One need not exist, and a link is not followed.
    pub home_kept: &'a [PathBuf],
    /// What the command may reach over the network.
    pub network: BoothNetwork,
    /// Ports the command may not connect to although its network is on, at any address: where a
    /// server listens that it must not reach. Only where [`can_refuse_servers`]: elsewhere a
    /// non-empty list is refused.
    pub refused_ports: &'a [u16],
    /// Unix sockets the command may not connect to, move or change, under the same condition.
    pub refused_sockets: &'a [PathBuf],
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
    let home = policy
        .home
        .map(|home| c_string(home.as_os_str(), "home folder"))
        .transpose()?;
    let kept_strings = policy
        .home_kept
        .iter()
        .map(|path| c_string(path.as_os_str(), "path in the home folder"))
        .collect::<Result<Vec<_>, _>>()?;
    let kept_ptrs = pointers(&kept_strings);
    // A 0 ends the native list.
    if policy.refused_ports.contains(&0) {
        return Err(NativeError::Invalid("refused port"));
    }
    let refused_ports = [policy.refused_ports, &[0]].concat();
    let refused_sockets = policy
        .refused_sockets
        .iter()
        .map(|path| c_string(path.as_os_str(), "refused socket"))
        .collect::<Result<Vec<_>, _>>()?;
    let refused_socket_ptrs = pointers(&refused_sockets);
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
        git_guard_root: if policy.git_guard {
            root.as_ptr()
        } else {
            ptr::null()
        },
        project_root: root.as_ptr(),
        home_root: home.as_ref().map_or(ptr::null(), |home| home.as_ptr()),
        home_kept: kept_ptrs.as_ptr(),
        refused_ports: refused_ports.as_ptr(),
        refused_sockets: refused_socket_ptrs.as_ptr(),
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
