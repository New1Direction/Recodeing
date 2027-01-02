mod booth_hint;
mod env_allow;
mod environment;
mod fold;
mod go_cache;
mod kept;
mod npm_cache;
mod options;
mod semantics;
mod snapshot;
mod tool_cache;
mod used;

use crate::live_stream::run_with_live_stream;
use booth_hint::{Refused, booth_hint, kept_in_note};
pub use env_allow::{EnvAllow, EnvSecrets};
pub use environment::command_environment;
use environment::{command_environment_with, stop_retries};
use kept::Kept;
pub(crate) use kept::OUTPUT_OMITTED;
pub use options::{Booth, ExecutionOptions, TestRoom};
use recode_core::config::BoothNetwork;
use recode_core::paths::Dirs;
use recode_core::{Display, ToolOutput};
use recode_ext::own_servers::{self, Servers};
use recode_ffi::{NativeError, ProcessOptions};
use recode_gate::home_folder::BoothHome;
use serde_json::json;
use snapshot::{diff_snapshots, format_change_report, snapshot_workspace};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A per-file policy used before the search tool reads a file.
pub type ReadPolicy = dyn Fn(&Path) -> bool + Send + Sync;

/// The code a refused command carries in its `data` when the booth could not confine it.
pub const BOOTH_UNAVAILABLE: &str = "booth_unavailable";

/// What `recode __jail` prints before it exits 126 because the OS refused the sandbox.
const JAIL_FAILURE_PREFIX: &str = "recode jail: ";
/// The jail launcher's exit status when the sandbox could not be applied (`rcn_jail_main`).
const JAIL_NOT_CONFINED: i32 = 126;

/// What the model is told about the files a command changed when the project is the home folder.
const CHANGES_NOT_LOOKED_FOR: &str = "\n--- files changed ---\nnot looked for: the project is the person's home folder, too large to look through after a command. Name the files you changed yourself.\n";

/// What `root` or a folder of `writable` holds of the home folder that stays as it is.
fn kept_in_home(root: &Path, writable: &[PathBuf], home: Option<&Path>) -> Option<BoothHome> {
    let places: Vec<&Path> = std::iter::once(root)
        .chain(writable.iter().map(PathBuf::as_path))
        .collect();
    let own = Dirs::from_env().map(|dirs| vec![dirs.config, dirs.data]);
    recode_gate::home_folder::for_booth(home?, &places, &own.unwrap_or_default())
}

/// A command the booth could not confine: it did not run, and the refusal says so with a code.
fn booth_refused(what: &str, options: &ExecutionOptions) -> ToolOutput {
    let text = match &options.booth_unavailable_hint {
        Some(hint) => format!("{what}\n{hint}"),
        None => what.to_string(),
    };
    ToolOutput::error(text).with_data(json!({"booth": "refused", "code": BOOTH_UNAVAILABLE}))
}

/// Where Recodeing itself listens, for a command whose network is on: whoever reaches the dashboard can answer
/// for the person. `Err` says why that could not be found out. Only a booth that can refuse single servers gets
/// a list (macOS). On Linux nothing keeps a command with the network away from them.
fn servers_to_refuse(network: BoothNetwork) -> Result<Servers, String> {
    if network == BoothNetwork::Deny || !recode_ffi::can_refuse_servers() {
        return Ok(Servers::default());
    }
    let dirs = Dirs::from_env().map_err(|error| error.to_string())?;
    own_servers::running(&dirs.own_servers_dir()).map_err(|error| error.to_string())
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
        let Some(room) = &options.vm else {
            return ToolOutput::error("the VM configuration is unavailable; command did not run");
        };
        return room.run(root, cwd, command, timeout_ms, options.cancel.as_ref());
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
    let mut env = command_environment_with(std::env::vars_os(), options.fast_build_tools);
    options.env_allow.add_to(&mut env);
    let secrets = options.env_allow.secrets();
    let home = options.home_folder();
    let wide = recode_ext::home_folder::wide(root, home.as_deref());
    let mut caches = Vec::new();
    let mut own_ports = Vec::new();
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
            let servers = match servers_to_refuse(options.network) {
                Ok(servers) => servers,
                Err(error) => {
                    let what = format!(
                        "the command could not be kept from Recodeing's own servers, so it did not run: {error}"
                    );
                    return booth_refused(&what, options);
                }
            };
            let place = tool_cache::Place {
                root,
                cwd,
                writable: &options.writable_roots,
                holds_home: wide.is_some(),
            };
            let own_caches = tool_cache::for_command(command, &place, &env);
            let mut writable = options.writable_roots.clone();
            writable.extend(own_caches.iter().map(|(_, cache)| cache.clone()));
            let kept = kept_in_home(root, &writable, home.as_deref());
            let policy = recode_ffi::JailPolicy {
                root,
                writable: &writable,
                protected: &options.protected_paths,
                unreadable,
                git_guard: options.git_guard,
                home: kept.as_ref().map(|kept| kept.home.as_path()),
                home_kept: kept.as_ref().map_or(&[], |kept| &kept.kept),
                network: options.network,
                refused_ports: &servers.ports,
                refused_sockets: &servers.sockets,
            };
            match recode_ffi::wrap_jail_with_policy(exe, &policy, &argv) {
                Ok(wrapped) => {
                    argv = wrapped;
                    caches = own_caches;
                    own_ports = servers.ports;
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
    // Nothing looks through a whole home folder to see what one command changed in it.
    let before_snapshot = if options.skip_shell_change_report || wide.is_some() {
        None
    } else {
        Some(snapshot_workspace(
            root,
            options.read_allowed.as_deref(),
            None,
        ))
    };
    env.extend(
        caches
            .into_iter()
            .map(|(name, cache)| (name.into(), cache.into())),
    );
    if confinement == "requested" && options.network != BoothNetwork::Allow {
        stop_retries(&mut env);
    }
    let process_options = ProcessOptions {
        argv,
        env,
        cwd: cwd.to_path_buf(),
        timeout_ms,
    };
    let cancel = options.cancel.as_ref();
    let began = used::Began::now();
    let run = run_with_live_stream(root, command, &process_options, &secrets, cancel);
    let (result, process) = match run {
        Ok(mut result) => {
            let process = began.until_now(&result, options.network);
            secrets.hide_in(&mut result);
            (result, process)
        }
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
        let after = snapshot_workspace(root, options.read_allowed.as_deref(), Some(&before));
        diff_snapshots(root, &before, &after)
    });
    let status = if let Some(errno) = result.spawn_errno {
        format!("could not start command (OS error {errno})")
    } else if result.cancelled {
        "command was interrupted; its effects may be incomplete".into()
    } else if result.timed_out {
        format!("timed out after {timeout_ms} ms and was stopped")
    } else if let Some(signal) = result.signal {
        format!("killed by signal {signal}")
    } else if let Some(code) = result.exit_code {
        format!("exit code {code}")
    } else {
        "exit status unknown".into()
    };
    let notice = match confinement {
        "off" if options.outside_sandbox_approved => {
            "unconfined (the person approved this command to run outside the sandbox)\n"
        }
        "off" => "unconfined (booth is off)\n",
        "unavailable" => "unconfined (sandbox unavailable; auto mode)\n",
        _ => "sandbox requested (command runs only if setup succeeds)\n",
    };
    // Native capture retains a head and tail, and a command that was stopped can end anywhere.
    // `kept` leaves out what stands beside such a cut, and redacts the rest BEFORE any trimming or
    // overflow log write, so that partial fragments or saved logs can never expose credentials.
    let stopped = result.timed_out
        || result.cancelled
        || result.signal.is_some()
        || result.spawn_errno.is_some()
        || result.exit_code.is_none();
    let incomplete = stopped || result.stdout_dropped > 0 || result.stderr_dropped > 0;
    let (gap, dropped) = (result.stdout_gap.as_ref(), result.stdout_dropped);
    let stdout = Kept::new(&result.stdout, gap, dropped, stopped);
    let (gap, dropped) = (result.stderr_gap.as_ref(), result.stderr_dropped);
    let stderr = Kept::new(&result.stderr, gap, dropped, stopped);
    let streams = limit_streams(command, &stdout, &stderr, stopped, options);
    let (sem, mut text) = semantics::analyze_and_format(
        command,
        result.exit_code,
        result.signal,
        notice,
        &status,
        &streams.stdout,
        &streams.stderr,
    );
    let mut hinted = false;
    if confinement == "requested"
        && let Some(hint) = booth_hint(&Refused {
            root,
            writable: &options.writable_roots,
            protected: &options.protected_paths,
            git_guard: options.git_guard,
            unreadable: unreadable_requested(&options.unreadable_paths),
            holds_home: wide.is_some(),
            network: options.network,
            own_ports: &own_ports,
            stdout: &result.stdout,
            stderr: &result.stderr,
        })
    {
        text.push_str(&hint);
        hinted = true;
    }
    if options.kept_in_sandbox && confinement == "requested" {
        text.push_str(&kept_in_note(hinted, result.exit_code != Some(0)));
    }
    if wide.is_some() && !options.skip_shell_change_report {
        text.push_str(CHANGES_NOT_LOOKED_FOR);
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
                // In a home folder there may be more: nothing was looked for.
                "truncated": wide.is_some(),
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
        .with_data(json!({"booth":confinement,"booth_hint":hinted,"outside_sandbox":options.outside_sandbox_approved,"exit_code":result.exit_code,"timed_out":result.timed_out,
            "cancelled":result.cancelled,"group_closed":result.group_closed,
            "outcome_unknown":result.cancelled || (result.exit_code.is_none() && result.signal.is_none()),
            "stdout_dropped":result.stdout_dropped,"stderr_dropped":result.stderr_dropped,"output_omitted":incomplete,
            "output_trimmed_bytes":streams.trimmed_bytes,"output_folded_lines":streams.folded_lines,"output_folded_bytes":streams.folded_bytes,"overflow_log":streams.overflow_log.map(|p| p.display().to_string()),
            "shell_writes_detected":shell_writes_detected,"changed_files":changed_files_json,"process":process,
            "exit_semantics":sem.kind.as_str(),"ci_target":sem.ci_target,"ci_watch":sem.ci_watch}))
}

struct LimitedStreams {
    stdout: String,
    stderr: String,
    trimmed_bytes: usize,
    folded_lines: usize,
    folded_bytes: usize,
    overflow_log: Option<PathBuf>,
}

fn limit_streams(
    command: &str,
    stdout: &Kept,
    stderr: &Kept,
    stopped: bool,
    options: &ExecutionOptions,
) -> LimitedStreams {
    let limited = options.output_head_bytes.is_some() || options.output_tail_bytes.is_some();
    if !limited {
        return LimitedStreams {
            stdout: stdout.text(),
            stderr: stderr.text(),
            trimmed_bytes: 0,
            folded_lines: 0,
            folded_bytes: 0,
            overflow_log: None,
        };
    }
    let head = options.output_head_bytes.unwrap_or(16 * 1024);
    let tail = options.output_tail_bytes.unwrap_or(48 * 1024);
    let needs_trim = stdout.is_longer_than(head, tail) || stderr.is_longer_than(head, tail);
    let enough_bytes = needs_trim
        || stdout.approx_len().saturating_add(stderr.approx_len()) >= fold::FOLD_MIN_BYTES;
    if !stopped
        && enough_bytes
        && let Some(kind) = fold::detect_kind(command)
    {
        let (raw_out, raw_err) = (stdout.text(), stderr.text());
        let est_path_len = options
            .overflow_log_dir
            .as_deref()
            .map(|dir| dir.as_os_str().len() + 36);
        if let Some(plan) = fold::plan(kind, &raw_out, &raw_err, head, tail, est_path_len) {
            let overflow_log = options
                .overflow_log_dir
                .as_deref()
                .and_then(|dir| write_and_prune_overflow_log(dir, command, &raw_out, &raw_err));
            let (rendered_out, rendered_err, folded_lines, folded_bytes) =
                plan.render(&raw_out, &raw_err, overflow_log.as_deref());
            let (out, d1) =
                trim_redacted_stream(&rendered_out, head, tail, overflow_log.as_deref());
            let (err, d2) =
                trim_redacted_stream(&rendered_err, head, tail, overflow_log.as_deref());
            return LimitedStreams {
                stdout: out,
                stderr: err,
                trimmed_bytes: d1.saturating_add(d2),
                folded_lines,
                folded_bytes,
                overflow_log,
            };
        }
    }
    let overflow_log = match options.overflow_log_dir.as_deref() {
        Some(dir) if needs_trim => {
            write_and_prune_overflow_log(dir, command, &stdout.text(), &stderr.text())
        }
        _ => None,
    };
    let (out, d1) = stdout.shortened(head, tail, overflow_log.as_deref());
    let (err, d2) = stderr.shortened(head, tail, overflow_log.as_deref());
    LimitedStreams {
        stdout: out,
        stderr: err,
        trimmed_bytes: d1.saturating_add(d2),
        folded_lines: 0,
        folded_bytes: 0,
        overflow_log,
    }
}

/// The unreadable paths the booth was asked to hide for a command: all of them where it can,
/// none elsewhere.
fn unreadable_requested(paths: &[PathBuf]) -> &[PathBuf] {
    if recode_ffi::can_hide_reads() {
        paths
    } else {
        &[]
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

#[cfg(test)]
mod tests {
    use super::*;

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
