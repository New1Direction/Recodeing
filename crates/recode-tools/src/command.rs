use recode_core::config::BoothNetwork;
use recode_core::{Display, ToolOutput};
use recode_ffi::{NativeError, ProcessOptions};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A per-file policy used before the search tool reads a file.
pub type ReadPolicy = dyn Fn(&Path) -> bool + Send + Sync;

/// How commands are confined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Booth {
    /// Commands have the user's ordinary permissions.
    #[default]
    Off,
    /// Try confinement; report explicitly if it is unsupported and run unconfined.
    Auto,
    /// Refuse the command if confinement is unavailable.
    Required,
    /// Run inside the explicitly configured disposable software-emulated VM.
    Vm,
}

/// Command execution settings fixed for a conversation.
#[derive(Clone, Default)]
pub struct ExecutionOptions {
    pub booth: Booth,
    /// The recode executable, which re-executes itself as the jail launcher.
    pub launcher: Option<PathBuf>,
    /// Paths that must remain read-only when the jail is active.
    pub protected_paths: Vec<PathBuf>,
    /// What a confined command may reach over the network. The default turns it off; the booth
    /// being off leaves the network as it is.
    pub network: BoothNetwork,
    /// Folders a confined command may write besides the project and the temp folder
    /// (`booth.writable`). Each must exist, or the booth refuses the command.
    pub writable_roots: Vec<PathBuf>,
    /// Paths a confined command may not read, such as credential stores. Applied only where the
    /// booth can enforce it ([`recode_ffi::can_hide_reads`]); elsewhere commands can read them.
    pub unreadable_paths: Vec<PathBuf>,
    /// Optional per-file read policy, applied before search opens a file.
    pub read_allowed: Option<Arc<ReadPolicy>>,
    pub vm: Option<Arc<crate::VmConfig>>,
    /// An optional request to stop an in-flight command; effects already made are not undone.
    pub cancel: Option<recode_core::CancellationToken>,
    /// Propagate fast Rust/dev build cache variables (such as `sccache` and `CARGO_TARGET_DIR`).
    pub fast_build_tools: bool,
    /// Suppress post-command workspace change report in tool output.
    pub skip_shell_change_report: bool,
    /// Added to the refusal when the booth cannot confine a command: how the person can run
    /// commands without it, such as "Pass `--booth off` ...". Set it only when the person did not
    /// choose the booth, so a front end that asked for `required` is not told to turn it off.
    pub booth_unavailable_hint: Option<String>,
    /// Optional command output head budget in bytes before trimming (when configured).
    pub output_head_bytes: Option<usize>,
    /// Optional command output tail budget in bytes before trimming (when configured).
    pub output_tail_bytes: Option<usize>,
    /// Directory for storing and auto-pruning redacted full overflow command logs.
    pub overflow_log_dir: Option<PathBuf>,
}

/// The code a refused command carries in its `data` when the booth could not confine it.
pub const BOOTH_UNAVAILABLE: &str = "booth_unavailable";

/// What `recode __jail` prints before it exits 126 because the OS refused the sandbox.
const JAIL_FAILURE_PREFIX: &str = "recode jail: ";
/// The jail launcher's exit status when the sandbox could not be applied (`rcn_jail_main`).
const JAIL_NOT_CONFINED: i32 = 126;

/// A command the booth could not confine: it did not run, and the refusal says so with a code.
fn booth_refused(what: &str, options: &ExecutionOptions) -> ToolOutput {
    let text = match &options.booth_unavailable_hint {
        Some(hint) => format!("{what}\n{hint}"),
        None => what.to_string(),
    };
    ToolOutput::error(text).with_data(json!({"booth": "refused", "code": BOOTH_UNAVAILABLE}))
}

/// Whether a confined command's result is the jail launcher's own failure to start the sandbox,
/// rather than anything the command did: it never ran.
fn jail_did_not_start(exit_code: Option<i32>, stderr: &str) -> bool {
    exit_code == Some(JAIL_NOT_CONFINED) && stderr.starts_with(JAIL_FAILURE_PREFIX)
}

pub(crate) fn run_command(
    command: &str,
    cwd: &Path,
    root: &Path,
    timeout_ms: u64,
    options: &ExecutionOptions,
) -> ToolOutput {
    if options.booth == Booth::Vm {
        let Some(config) = &options.vm else {
            return ToolOutput::error("the VM configuration is unavailable; command did not run");
        };
        return crate::vm::run(
            config,
            root,
            cwd,
            command,
            timeout_ms,
            options.cancel.as_ref(),
        );
    }
    let shell = if Path::new("/bin/bash").is_file() {
        "/bin/bash"
    } else {
        "/bin/sh"
    };
    let mut argv = vec![
        OsString::from(shell),
        OsString::from("-c"),
        OsString::from(command),
    ];
    let confinement = match options.booth {
        Booth::Off => "off",
        Booth::Auto | Booth::Required => {
            let Some(exe) = options.launcher.as_ref() else {
                return booth_refused(
                    "the jail launcher is unavailable; command did not run",
                    options,
                );
            };
            let unreadable = unreadable_requested(&options.unreadable_paths);
            let policy = recode_ffi::JailPolicy {
                root,
                writable: &options.writable_roots,
                protected: &options.protected_paths,
                unreadable,
                network: options.network,
            };
            match recode_ffi::wrap_jail_with_policy(exe, &policy, &argv) {
                Ok(wrapped) => {
                    argv = wrapped;
                    "requested"
                }
                Err(NativeError::Native { status: -4, .. }) if options.booth == Booth::Auto => {
                    "unavailable"
                }
                Err(error) => {
                    return booth_refused(
                        &format!("cannot apply the requested jail; command did not run: {error}"),
                        options,
                    );
                }
            }
        }
        Booth::Vm => return ToolOutput::error("the VM command could not be prepared"),
    };
    let before_snapshot = if options.skip_shell_change_report {
        None
    } else {
        Some(snapshot_workspace(root, options.read_allowed.as_deref()))
    };
    let process_options = ProcessOptions {
        argv,
        env: command_environment_with(std::env::vars_os(), options.fast_build_tools),
        cwd: cwd.to_path_buf(),
        timeout_ms,
    };
    let run = match &options.cancel {
        Some(cancel) => recode_ffi::run_cancellable(&process_options, &|| cancel.is_cancelled()),
        None => recode_ffi::run(&process_options),
    };
    let result = match run {
        Ok(result) => result,
        Err(NativeError::CancelledBeforeStart) => {
            return ToolOutput::error("command was cancelled before it started")
                .with_data(json!({"cancelled":true,"outcome_unknown":false}));
        }
        Err(error @ NativeError::OutcomeUnknown { .. }) => {
            return ToolOutput::error(format!("command outcome is unknown: {error}"))
                .with_data(json!({"outcome_unknown":true}));
        }
        Err(error) => return ToolOutput::error(format!("cannot run command: {error}")),
    };
    if confinement == "requested" && jail_did_not_start(result.exit_code, &result.stderr) {
        // The launcher exits before the command starts, so nothing in the workspace changed.
        return booth_refused(
            &format!(
                "the booth could not start; command did not run: {}",
                result.stderr.trim()
            ),
            options,
        );
    }
    let change_report = before_snapshot.map(|before| {
        let after = snapshot_workspace(root, options.read_allowed.as_deref());
        diff_snapshots(&before, &after)
    });
    let status = if let Some(errno) = result.spawn_errno {
        format!("could not start command (OS error {errno})")
    } else if result.cancelled {
        "command was interrupted; its effects may be incomplete".into()
    } else if result.timed_out {
        format!("timed out after {timeout_ms} ms")
    } else if let Some(signal) = result.signal {
        format!("killed by signal {signal}")
    } else if let Some(code) = result.exit_code {
        format!("exit code {code}")
    } else {
        "exit status unknown".into()
    };
    let notice = match confinement {
        "off" => "unconfined (booth is off)\n",
        "unavailable" => "unconfined (booth unavailable; auto mode)\n",
        _ => "sandbox requested (command runs only if setup succeeds)\n",
    };
    // Native capture retains a head and tail. If bytes were dropped or the process was
    // interrupted, either stream can contain only part of a credential or private-key block.
    // A redactor cannot reliably recognize that fragment, so do not return either stream.
    let incomplete = result.stdout_dropped > 0
        || result.stderr_dropped > 0
        || result.timed_out
        || result.cancelled
        || result.signal.is_some()
        || result.spawn_errno.is_some()
        || result.exit_code.is_none();
    let (stdout_text, stderr_text, trimmed_bytes, overflow_log) = if incomplete {
        (
            safe_captured_output(&result.stdout, true).to_string(),
            safe_captured_output(&result.stderr, true).to_string(),
            0usize,
            None,
        )
    } else {
        // Redact both streams BEFORE any trimming or overflow log write so partial fragments or
        // saved logs can never expose credentials.
        let redacted_stdout = recode_tape::redact::redact_string(&result.stdout).0;
        let redacted_stderr = recode_tape::redact::redact_string(&result.stderr).0;
        if options.output_head_bytes.is_some() || options.output_tail_bytes.is_some() {
            let head = options.output_head_bytes.unwrap_or(16 * 1024);
            let tail = options.output_tail_bytes.unwrap_or(48 * 1024);
            let cap = head.saturating_add(tail);
            let needs_trim = redacted_stdout.len() > cap || redacted_stderr.len() > cap;
            let log_path = if needs_trim {
                options.overflow_log_dir.as_deref().and_then(|dir| {
                    write_and_prune_overflow_log(dir, command, &redacted_stdout, &redacted_stderr)
                })
            } else {
                None
            };
            let (out, d1) = trim_redacted_stream(&redacted_stdout, head, tail, log_path.as_deref());
            let (err, d2) = trim_redacted_stream(&redacted_stderr, head, tail, log_path.as_deref());
            (out, err, d1.saturating_add(d2), log_path)
        } else {
            (redacted_stdout, redacted_stderr, 0usize, None)
        }
    };
    let mut text =
        format!("{notice}{status}\n--- stdout ---\n{stdout_text}\n--- stderr ---\n{stderr_text}");
    if confinement == "requested"
        && let Some(hint) = booth_hint(
            root,
            &options.writable_roots,
            &options.protected_paths,
            unreadable_requested(&options.unreadable_paths),
            &result.stdout,
            &result.stderr,
        )
    {
        text.push_str(&hint);
    }
    let (shell_writes_detected, changed_files_json) = match &change_report {
        Some(report) => {
            if !report.is_empty() {
                text.push_str(&format_change_report(report));
            }
            (
                !report.is_empty(),
                json!({
                    "added": report.added,
                    "modified": report.modified,
                    "deleted": report.deleted,
                    "truncated": report.truncated,
                }),
            )
        }
        None => (
            false,
            json!({
                "added": Vec::<String>::new(),
                "modified": Vec::<String>::new(),
                "deleted": Vec::<String>::new(),
                "truncated": false,
            }),
        ),
    };
    let is_error = result.cancelled
        || result.timed_out
        || result.spawn_errno.is_some()
        || result.exit_code != Some(0);
    let output = if is_error {
        ToolOutput::error(text)
    } else {
        ToolOutput::ok(text)
    };
    output.with_display(Display::Command { command: command.into(), exit_code: result.exit_code, background_pid: None, timed_out: result.timed_out })
        .with_data(json!({"booth":confinement,"exit_code":result.exit_code,"timed_out":result.timed_out,
            "cancelled":result.cancelled,
            "outcome_unknown":result.cancelled || result.timed_out || result.signal.is_some() || result.exit_code.is_none(),
            "stdout_dropped":result.stdout_dropped,"stderr_dropped":result.stderr_dropped,"output_omitted":incomplete,
            "output_trimmed_bytes":trimmed_bytes,"overflow_log":overflow_log.map(|p| p.display().to_string()),
            "shell_writes_detected":shell_writes_detected,"changed_files":changed_files_json}))
}

/// What a write the booth refused prints: Seatbelt on macOS; Landlock or a read-only mount on Linux.
const REFUSED_WRITE: [&str; 3] = [
    "Operation not permitted",
    "Permission denied",
    "Read-only file system",
];

/// The unreadable paths the booth was asked to hide for a command: all of them where it can,
/// none elsewhere.
fn unreadable_requested(paths: &[PathBuf]) -> &[PathBuf] {
    if recode_ffi::can_hide_reads() {
        paths
    } else {
        &[]
    }
}

/// Whether `line` names `store` or something inside it. The output may reach the store through
/// a symlink (`/var` is `/private/var` on macOS), so the store's last two components are matched,
/// and only as whole components.
fn names_store(line: &str, store: &Path) -> bool {
    let parts: Vec<_> = store.components().rev().take(2).collect();
    let tail: PathBuf = parts.into_iter().rev().collect();
    let needle = format!("/{}", tail.display());
    line.match_indices(&needle).any(|(at, _)| {
        line[at + needle.len()..]
            .chars()
            .next()
            .is_none_or(|next| !(next.is_alphanumeric() || "._-".contains(next)))
    })
}

/// For a confined command whose output shows a refusal: which credential stores it may not read,
/// so it does not look for another way in, and the folders it may write, so the next attempt puts
/// build output and scratch files there instead of guessing.
fn booth_hint(
    root: &Path,
    writable: &[PathBuf],
    protected: &[PathBuf],
    unreadable: &[PathBuf],
    stdout: &str,
    stderr: &str,
) -> Option<String> {
    let refused: Vec<&str> = stdout
        .lines()
        .chain(stderr.lines())
        .filter(|line| REFUSED_WRITE.iter().any(|message| line.contains(message)))
        .collect();
    let mut hidden: Vec<&Path> = Vec::new();
    let mut writes_refused = false;
    for line in &refused {
        let named: Vec<&Path> = unreadable
            .iter()
            .map(PathBuf::as_path)
            .filter(|store| names_store(line, store))
            .collect();
        writes_refused |= named.is_empty();
        for store in named {
            if !hidden.contains(&store) {
                hidden.push(store);
            }
        }
    }
    let mut hint = String::new();
    if !hidden.is_empty() {
        let list: Vec<String> = hidden
            .iter()
            .map(|store| store.display().to_string())
            .collect();
        hint.push_str(&format!(
            "Commands in this run may not read {}: they hold credentials \
             (`gate.deny_secret_reads`).\n",
            list.join(", ")
        ));
    }
    if writes_refused {
        hint.push_str(&booth_write_note(root, writable, protected));
    }
    (!hint.is_empty()).then(|| format!("\n--- booth ---\n{hint}"))
}

/// The folders the booth lets a command write.
fn booth_write_note(root: &Path, writable: &[PathBuf], protected: &[PathBuf]) -> String {
    // The booth allows the temp folder this names: TMPDIR, else the system's per-user one.
    let temp: PathBuf = std::env::temp_dir().components().collect();
    let except = if protected.is_empty() {
        ""
    } else {
        " (except its protected paths)"
    };
    let more: String = writable
        .iter()
        .map(|folder| format!(", {}", folder.display()))
        .collect();
    format!(
        "The booth lets this command write only under {}{except}{more} and the temp folder {}. \
         Put build output and scratch files there, such as CARGO_TARGET_DIR={}.\n",
        root.display(),
        temp.display(),
        temp.join("cargo-target").display()
    )
}

pub(crate) fn safe_captured_output(output: &str, incomplete: bool) -> &str {
    if incomplete {
        "[output omitted because capture was incomplete before secret redaction]"
    } else {
        output
    }
}

const OVERFLOW_LOG_MAX_FILES: usize = 32;
const OVERFLOW_LOG_MAX_AGE_SECS: u64 = 7 * 86_400;

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn trim_redacted_stream(
    redacted: &str,
    head: usize,
    tail: usize,
    log_path: Option<&Path>,
) -> (String, usize) {
    let cap = head.saturating_add(tail);
    if redacted.len() <= cap {
        return (redacted.to_string(), 0);
    }
    let head_end = floor_char_boundary(redacted, head);
    let raw_tail_start = redacted.len().saturating_sub(tail).max(head_end);
    let tail_start = ceil_char_boundary(redacted, raw_tail_start);
    let dropped = tail_start.saturating_sub(head_end);
    if dropped == 0 {
        return (redacted.to_string(), 0);
    }
    let notice = match log_path {
        Some(path) => format!(
            "\n... [trimmed {dropped} bytes; full redacted output saved to {}] ...\n",
            path.display()
        ),
        None => format!("\n... [trimmed {dropped} bytes] ...\n"),
    };
    let mut out = String::with_capacity(head_end + notice.len() + (redacted.len() - tail_start));
    out.push_str(&redacted[..head_end]);
    out.push_str(&notice);
    out.push_str(&redacted[tail_start..]);
    (out, dropped)
}

fn write_and_prune_overflow_log(
    dir: &Path,
    command: &str,
    redacted_stdout: &str,
    redacted_stderr: &str,
) -> Option<PathBuf> {
    use std::io::Write as _;

    std::fs::create_dir_all(dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut rand_buf = [0u8; 4];
    let _ = getrandom::fill(&mut rand_buf);
    let file_name = format!("cmd-{now_ms}-{}.log", hex::encode(rand_buf));
    let log_path = dir.join(file_name);

    let mut open_opts = std::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let redacted_cmd = recode_tape::redact::redact_string(command).0;
    let body = format!(
        "command: {redacted_cmd}\n--- stdout ---\n{redacted_stdout}\n--- stderr ---\n{redacted_stderr}\n"
    );
    let mut file = open_opts.open(&log_path).ok()?;
    file.write_all(body.as_bytes()).ok()?;

    prune_overflow_logs(
        dir,
        OVERFLOW_LOG_MAX_FILES,
        Duration::from_secs(OVERFLOW_LOG_MAX_AGE_SECS),
    );
    Some(log_path)
}

fn prune_overflow_logs(dir: &Path, max_files: usize, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut kept: Vec<(SystemTime, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("cmd-") || !name_str.ends_with(".log") {
            continue;
        }
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_file() {
            continue;
        }
        let modified = md.modified().unwrap_or(UNIX_EPOCH);
        if now.duration_since(modified).is_ok_and(|age| age > max_age) {
            let _ = std::fs::remove_file(&path);
        } else {
            kept.push((modified, path));
        }
    }

    if kept.len() > max_files {
        kept.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let drop_count = kept.len() - max_files;
        for (_, old_path) in kept.into_iter().take(drop_count) {
            let _ = std::fs::remove_file(old_path);
        }
    }
}

/// The environment the agent's commands run with: a short allow-list of this process's variables
/// (`PATH`, `HOME`, locale, proxies, build caches), never a key, token, secret or password, and
/// no `RECODE_*` or loader-injection variable; plus fixed values that keep tools from paging or
/// prompting. Other programs Recodeing runs for the person use it too.
pub fn command_environment() -> Vec<(OsString, OsString)> {
    command_environment_with(std::env::vars_os(), false)
}

fn command_environment_with(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    fast_build_tools: bool,
) -> Vec<(OsString, OsString)> {
    let mut env = BTreeMap::<OsString, OsString>::new();
    for (key, value) in vars {
        let Some(name) = key.to_str() else {
            continue;
        };
        let upper = name.to_ascii_uppercase();
        let secret = upper.ends_with("_API_KEY")
            || upper.ends_with("_TOKEN")
            || upper.ends_with("_SECRET")
            || upper.contains("PASSWORD");
        let injection =
            upper.starts_with("DYLD_") || upper == "LD_PRELOAD" || upper.starts_with("RECODE_");
        let allowed = matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "USER"
                | "LOGNAME"
                | "SHELL"
                | "LANG"
                | "TZ"
                | "TMPDIR"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "ALL_PROXY"
                | "NO_PROXY"
                | "CARGO_TARGET_DIR"
                | "RUSTC_WRAPPER"
                | "SCCACHE_DIR"
                | "SCCACHE_CACHE_SIZE"
                | "CARGO_BUILD_JOBS"
        ) || upper.starts_with("LC_")
            || upper.starts_with("XDG_");
        if allowed && !secret && !injection {
            env.insert(key, value);
        }
    }
    if fast_build_tools
        && !env.contains_key(std::ffi::OsStr::new("RUSTC_WRAPPER"))
        && let Some(path_val) = env.get(std::ffi::OsStr::new("PATH"))
        && let Some(sccache) = find_executable_in_path(path_val, "sccache")
    {
        env.insert("RUSTC_WRAPPER".into(), sccache.into_os_string());
    }
    for (key, value) in [
        ("RECODE_AGENT", "recode"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_EDITOR", "true"),
        ("EDITOR", "true"),
        ("NO_COLOR", "1"),
        ("TERM", "dumb"),
    ] {
        env.insert(key.into(), value.into());
    }
    env.into_iter().collect()
}

fn find_executable_in_path(path_var: &std::ffi::OsStr, binary: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(binary);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        if meta.permissions().mode() & 0o111 == 0 {
            continue;
        }
        return Some(candidate);
    }
    None
}

const MAX_SNAPSHOT_ENTRIES: usize = 15_000;
const MAX_SNAPSHOT_MS: u64 = 80;
const MAX_SMALL_HASH_BYTES: u64 = 16 * 1024;
const MAX_SMALL_HASH_FILES: usize = 512;
const MAX_SMALL_HASH_TOTAL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DISPLAYED_CHANGED_FILES: usize = 50;
const SKIPPED_SNAPSHOT_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".next",
    "dist",
    "build",
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    mtime_nanos: Option<i128>,
    ctime_nanos: Option<i128>,
    ino: Option<u64>,
    small_hash: Option<u64>,
}

#[derive(Clone, Debug, Default)]
struct WorkspaceSnapshot {
    files: BTreeMap<String, FileFingerprint>,
    truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ShellChangeReport {
    added: Vec<String>,
    modified: Vec<String>,
    deleted: Vec<String>,
    truncated: bool,
}

impl ShellChangeReport {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

fn snapshot_workspace(root: &Path, read_allowed: Option<&ReadPolicy>) -> WorkspaceSnapshot {
    if !root.is_dir() {
        return WorkspaceSnapshot::default();
    }
    let start = Instant::now();
    let deadline = Duration::from_millis(MAX_SNAPSHOT_MS);
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(true)
        .git_exclude(true)
        .ignore(true)
        .follow_links(false)
        .filter_entry(|entry| {
            if entry.depth() > 0 && entry.file_type().is_some_and(|ft| ft.is_dir()) {
                return entry
                    .file_name()
                    .to_str()
                    .is_none_or(|name| !SKIPPED_SNAPSHOT_DIRS.contains(&name));
            }
            true
        });

    let mut files = BTreeMap::new();
    let mut truncated = false;
    let mut hashed_files = 0usize;
    let mut hashed_bytes = 0u64;

    for (idx, entry_res) in builder.build().enumerate() {
        if idx >= MAX_SNAPSHOT_ENTRIES || (idx > 0 && idx % 64 == 0 && start.elapsed() >= deadline)
        {
            truncated = true;
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let len = meta.len();
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i128);
        #[cfg(unix)]
        let (ctime_nanos, ino) = {
            use std::os::unix::fs::MetadataExt;
            let ctime = (meta.ctime() as i128) * 1_000_000_000 + (meta.ctime_nsec() as i128);
            (Some(ctime), Some(meta.ino()))
        };
        #[cfg(not(unix))]
        let (ctime_nanos, ino) = (None, None);

        let small_hash = if len <= MAX_SMALL_HASH_BYTES
            && hashed_files < MAX_SMALL_HASH_FILES
            && hashed_bytes.saturating_add(len) <= MAX_SMALL_HASH_TOTAL_BYTES
            && read_allowed.is_none_or(|allowed| allowed(path))
        {
            let h = fnv1a_file(path, MAX_SMALL_HASH_BYTES as usize);
            if h.is_some() {
                hashed_files += 1;
                hashed_bytes = hashed_bytes.saturating_add(len);
            }
            h
        } else {
            None
        };

        let key = rel.to_string_lossy().into_owned();
        files.insert(
            key,
            FileFingerprint {
                len,
                mtime_nanos,
                ctime_nanos,
                ino,
                small_hash,
            },
        );
    }

    WorkspaceSnapshot { files, truncated }
}

fn fnv1a_file(path: &Path, max_bytes: usize) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = file.take(max_bytes as u64 + 1);
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in buf {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(hash)
}

fn diff_snapshots(before: &WorkspaceSnapshot, after: &WorkspaceSnapshot) -> ShellChangeReport {
    let mut report = ShellChangeReport {
        truncated: before.truncated || after.truncated,
        ..ShellChangeReport::default()
    };
    for path in before.files.keys() {
        if !after.files.contains_key(path) {
            report
                .deleted
                .push(recode_tape::redact::redact_string(path).0);
        }
    }
    for (path, after_fp) in &after.files {
        match before.files.get(path) {
            None => {
                report
                    .added
                    .push(recode_tape::redact::redact_string(path).0);
            }
            Some(before_fp) if before_fp != after_fp => {
                report
                    .modified
                    .push(recode_tape::redact::redact_string(path).0);
            }
            Some(_) => {}
        }
    }
    report
}

fn format_change_report(report: &ShellChangeReport) -> String {
    let mut lines = Vec::new();
    for path in &report.added {
        lines.push(format!("+ {path}"));
    }
    for path in &report.modified {
        lines.push(format!("M {path}"));
    }
    for path in &report.deleted {
        lines.push(format!("- {path}"));
    }
    let total = lines.len();
    let shown = lines
        .into_iter()
        .take(MAX_DISPLAYED_CHANGED_FILES)
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = format!("\n--- changed files (shell) ---\n{shown}");
    if total > MAX_DISPLAYED_CHANGED_FILES {
        out.push_str(&format!(
            "\n... (+{} more)",
            total - MAX_DISPLAYED_CHANGED_FILES
        ));
    }
    if report.truncated {
        out.push_str("\n(workspace scan truncated by entry/time budget)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_read_of_a_credential_store_is_explained_as_such_and_not_as_a_write() {
        let root = Path::new("/w/app");
        let hidden = [
            PathBuf::from("/Users/a/.ssh"),
            PathBuf::from("/private/var/h/.aws"),
        ];
        let hint = |stdout: &str, stderr: &str| booth_hint(root, &[], &[], &hidden, stdout, stderr);

        let read = hint("", "ls: /Users/a/.ssh: Operation not permitted\n").unwrap();
        assert!(read.contains("may not read /Users/a/.ssh"), "{read}");
        assert!(!read.contains("write only under"), "{read}");
        // Reached through /var, which is /private/var.
        let via = hint(
            "",
            "cat: /var/h/.aws/credentials: Operation not permitted\n",
        )
        .unwrap();
        assert!(via.contains("may not read /private/var/h/.aws"), "{via}");
        assert!(
            !via.contains("/Users/a/.ssh"),
            "only what was refused: {via}"
        );
        // A name that only begins like a store is not that store.
        let other = hint("", "ls: /Users/a/.sshd: Operation not permitted\n").unwrap();
        assert!(!other.contains("may not read"), "{other}");

        let both = hint(
            "touch: /etc/x: Operation not permitted\n",
            "ls: /Users/a/.ssh: Operation not permitted\n",
        )
        .unwrap();
        assert!(
            both.contains("may not read") && both.contains("write only under"),
            "{both}"
        );
        let write = hint("", "touch: /etc/x: Operation not permitted\n").unwrap();
        assert!(!write.contains("may not read") && write.contains("write only under"));
        assert!(hint("fine\n", "").is_none());
    }

    #[test]
    fn command_environment_passes_only_allowed_nonsecret_values() {
        let env = command_environment_with(
            vec![
                ("PATH".into(), "/bin".into()),
                ("XDG_CACHE_HOME".into(), "/tmp/cache".into()),
                ("CARGO_TARGET_DIR".into(), "/tmp/cargo-target".into()),
                ("SCCACHE_DIR".into(), "/tmp/sccache".into()),
                ("XDG_API_KEY".into(), "secret".into()),
                ("ANTHROPIC_API_KEY".into(), "secret".into()),
                ("AWS_SECRET_ACCESS_KEY".into(), "secret".into()),
                ("LD_PRELOAD".into(), "bad".into()),
                ("RECODE_SECRET".into(), "bad".into()),
            ],
            false,
        );
        let names: Vec<_> = env.iter().map(|(key, _)| key.to_string_lossy()).collect();
        assert!(names.contains(&"PATH".into()));
        assert!(names.contains(&"XDG_CACHE_HOME".into()));
        assert!(names.contains(&"CARGO_TARGET_DIR".into()));
        assert!(names.contains(&"SCCACHE_DIR".into()));
        assert!(names.contains(&"RECODE_AGENT".into()));
        assert!(!names.contains(&"XDG_API_KEY".into()));
        assert!(!names.contains(&"ANTHROPIC_API_KEY".into()));
        assert!(!names.contains(&"AWS_SECRET_ACCESS_KEY".into()));
        assert!(!names.contains(&"LD_PRELOAD".into()));
        assert!(!names.contains(&"RECODE_SECRET".into()));
    }

    #[cfg(unix)]
    #[test]
    fn fast_build_tools_injects_sccache_without_overwriting_existing_wrapper() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fake_sccache = dir.path().join("sccache");
        std::fs::write(&fake_sccache, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_sccache, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = command_environment_with(
            vec![("PATH".into(), dir.path().as_os_str().to_os_string())],
            true,
        );
        let wrapper = env
            .iter()
            .find(|(k, _)| k == "RUSTC_WRAPPER")
            .map(|(_, v)| v.to_string_lossy().into_owned());
        assert_eq!(wrapper.as_deref(), fake_sccache.to_str());

        let preserved = command_environment_with(
            vec![
                ("PATH".into(), dir.path().as_os_str().to_os_string()),
                ("RUSTC_WRAPPER".into(), "/custom/wrapper".into()),
            ],
            true,
        );
        let kept = preserved
            .iter()
            .find(|(k, _)| k == "RUSTC_WRAPPER")
            .map(|(_, v)| v.to_string_lossy().into_owned());
        assert_eq!(kept.as_deref(), Some("/custom/wrapper"));
    }

    #[cfg(unix)]
    #[test]
    fn run_command_reports_sed_cat_rm_changes_and_stays_silent_on_ls_grep() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("alpha.txt"), "hello world\n").unwrap();
        std::fs::write(root.join("remove_me.txt"), "bye\n").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();

        let opts = ExecutionOptions::default();

        // Read-only commands emit zero changed-file banner and false flag.
        for cmd in ["ls", "grep -n world alpha.txt"] {
            let out = run_command(cmd, &root, &root, 5_000, &opts);
            assert!(!out.is_error, "{cmd}: {}", out.text());
            assert_eq!(out.data["shell_writes_detected"], false);
            assert_eq!(out.data["changed_files"]["added"], json!([]));
            assert_eq!(out.data["changed_files"]["modified"], json!([]));
            assert_eq!(out.data["changed_files"]["deleted"], json!([]));
            assert!(!out.text().contains("--- changed files (shell) ---"));
        }

        // Same-length `sed -i` modification.
        let sed_cmd = if cfg!(target_os = "macos") {
            "sed -i '' 's/world/there/' alpha.txt"
        } else {
            "sed -i 's/world/there/' alpha.txt"
        };
        let sed_out = run_command(sed_cmd, &root, &root, 5_000, &opts);
        assert!(!sed_out.is_error, "{}", sed_out.text());
        assert_eq!(sed_out.data["shell_writes_detected"], true);
        assert_eq!(
            sed_out.data["changed_files"]["modified"],
            json!(["alpha.txt"])
        );
        assert!(sed_out.text().contains("--- changed files (shell) ---"));
        assert!(sed_out.text().contains("M alpha.txt"));

        // File creation with `cat >`.
        let cat_out = run_command(
            "cat > created.txt <<'EOF'\nhi\nEOF",
            &root,
            &root,
            5_000,
            &opts,
        );
        assert!(!cat_out.is_error, "{}", cat_out.text());
        assert_eq!(cat_out.data["shell_writes_detected"], true);
        assert_eq!(
            cat_out.data["changed_files"]["added"],
            json!(["created.txt"])
        );
        assert!(cat_out.text().contains("+ created.txt"));

        // File deletion with `rm`.
        let rm_out = run_command("rm remove_me.txt", &root, &root, 5_000, &opts);
        assert!(!rm_out.is_error, "{}", rm_out.text());
        assert_eq!(rm_out.data["shell_writes_detected"], true);
        assert_eq!(
            rm_out.data["changed_files"]["deleted"],
            json!(["remove_me.txt"])
        );
        assert!(rm_out.text().contains("- remove_me.txt"));

        // Files under .git/ and target/ are ignored by the workspace snapshot diff.
        let ignored_out = run_command(
            "printf x > .git/ignored.txt && printf y > target/ignored.txt",
            &root,
            &root,
            5_000,
            &opts,
        );
        assert!(!ignored_out.is_error, "{}", ignored_out.text());
        assert_eq!(ignored_out.data["shell_writes_detected"], false);
    }

    const HINT: &str = "Pass `--booth off` to run commands without the sandbox.";

    /// A launcher that fails the way `recode __jail` does when the OS refuses the sandbox.
    #[cfg(unix)]
    fn failing_launcher(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let launcher = dir.join("failing-launcher");
        std::fs::write(
            &launcher,
            "#!/bin/sh\necho 'recode jail: the test host refuses the sandbox' >&2\nexit 126\n",
        )
        .unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        launcher
    }

    #[cfg(unix)]
    #[test]
    fn a_booth_that_cannot_start_refuses_the_command_and_says_how_to_run_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let launcher = failing_launcher(&dir.path().canonicalize().unwrap());
        let opts = ExecutionOptions {
            booth: Booth::Required,
            launcher: Some(launcher),
            booth_unavailable_hint: Some(HINT.into()),
            ..ExecutionOptions::default()
        };
        let out = run_command("printf x > marker", &root, &root, 5_000, &opts);
        assert!(out.is_error, "{}", out.text());
        // Whether the host refused the jail before the start (no Landlock, say) or the launcher
        // failed after it, the command did not run, and the person is told what to change.
        assert!(!root.join("marker").exists());
        assert_eq!(out.data["code"], "booth_unavailable", "{}", out.data);
        assert_eq!(out.data["booth"], "refused", "{}", out.data);
        assert!(out.text().contains(HINT), "{}", out.text());
        assert!(!out.text().contains("unconfined"), "{}", out.text());
    }

    #[test]
    fn a_missing_launcher_is_a_coded_refusal_with_the_hint() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let with_hint = ExecutionOptions {
            booth: Booth::Required,
            launcher: None,
            booth_unavailable_hint: Some(HINT.into()),
            ..ExecutionOptions::default()
        };
        let out = run_command("true", &root, &root, 5_000, &with_hint);
        assert!(out.is_error);
        assert!(
            out.text()
                .starts_with("the jail launcher is unavailable; command did not run")
        );
        assert!(out.text().contains(HINT), "{}", out.text());
        assert_eq!(out.data["code"], "booth_unavailable");

        // A front end that chose the booth itself gets the refusal without the hint.
        let chosen = ExecutionOptions {
            booth_unavailable_hint: None,
            ..with_hint
        };
        let out = run_command("true", &root, &root, 5_000, &chosen);
        assert!(out.is_error);
        assert!(!out.text().contains("--booth off"), "{}", out.text());
        assert_eq!(out.data["code"], "booth_unavailable");
    }

    #[test]
    fn only_the_jail_launchers_own_failure_counts_as_a_booth_that_did_not_start() {
        assert!(jail_did_not_start(
            Some(126),
            "recode jail: landlock_restrict_self: Operation not permitted\n"
        ));
        // A command of its own that exits 126 (a file that is not executable, say) is not one.
        assert!(!jail_did_not_start(
            Some(126),
            "bash: ./x: Permission denied\n"
        ));
        assert!(!jail_did_not_start(Some(1), "recode jail: something\n"));
        assert!(!jail_did_not_start(None, "recode jail: something\n"));
    }

    #[test]
    fn redacts_before_trimming_to_6kb_and_prunes_overflow_logs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let logs = dir.path().join("cmd-logs");
        std::fs::create_dir_all(&root).unwrap();

        let opts = ExecutionOptions {
            booth: Booth::Off,
            skip_shell_change_report: true,
            output_head_bytes: Some(2048),
            output_tail_bytes: Some(4096),
            overflow_log_dir: Some(logs.clone()),
            ..ExecutionOptions::default()
        };

        // Build > 10 KB of output containing UTF-8 chars and an Anthropic-style key in the middle.
        let secret = "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqr1234567890";
        let cmd =
            format!("python3 -c \"print('HEAD:' + ('α' * 1600) + ' {secret}\\n' + ('Z' * 9000))\"");
        let out = run_command(&cmd, &root, &root, 5_000, &opts);
        assert!(!out.is_error, "{}", out.text());
        assert!(
            out.text().contains("full redacted output saved to"),
            "{}",
            out.text()
        );
        assert!(!out.text().contains(secret));
        assert!(out.data["output_trimmed_bytes"].as_u64().unwrap() > 0);
        let log_file = PathBuf::from(out.data["overflow_log"].as_str().unwrap());
        assert!(log_file.is_file());
        let saved = std::fs::read_to_string(&log_file).unwrap();
        assert!(!saved.contains(secret));
        assert!(saved.contains("[REDACTED"));

        // Verify prune_overflow_logs drops excess files while ignoring symlinks and non-matching files.
        let keep_note = logs.join("keep.txt");
        std::fs::write(&keep_note, "keep").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&keep_note, logs.join("cmd-link.log")).unwrap();
        }
        for i in 0..5 {
            std::fs::write(logs.join(format!("cmd-000{i}-abcd.log")), "x").unwrap();
        }
        prune_overflow_logs(&logs, 3, Duration::from_secs(3600));
        let remaining_logs = std::fs::read_dir(&logs)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("cmd-")
                    && name.ends_with(".log")
                    && !e.file_type().unwrap().is_symlink()
            })
            .count();
        assert_eq!(remaining_logs, 3);
        assert!(keep_note.exists());
    }
}
