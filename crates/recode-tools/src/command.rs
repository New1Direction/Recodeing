use recode_core::{Display, ToolOutput};
use recode_ffi::{NativeError, ProcessOptions};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    /// Optional per-file read policy, applied before search opens a file.
    pub read_allowed: Option<Arc<ReadPolicy>>,
    pub vm: Option<Arc<crate::VmConfig>>,
    /// An optional request to stop an in-flight command; effects already made are not undone.
    pub cancel: Option<recode_core::CancellationToken>,
    /// Propagate fast Rust/dev build cache variables (such as `sccache` and `CARGO_TARGET_DIR`).
    pub fast_build_tools: bool,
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
                return ToolOutput::error("the jail launcher is unavailable; command did not run");
            };
            match recode_ffi::wrap_jail_with_protected(exe, root, &options.protected_paths, &argv) {
                Ok(wrapped) => {
                    argv = wrapped;
                    "requested"
                }
                Err(NativeError::Native { status: -4, .. }) if options.booth == Booth::Auto => {
                    "unavailable"
                }
                Err(error) => {
                    return ToolOutput::error(format!(
                        "cannot apply the requested jail; command did not run: {error}"
                    ));
                }
            }
        }
        Booth::Vm => return ToolOutput::error("the VM command could not be prepared"),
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
    let text = format!(
        "{notice}{status}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        safe_captured_output(&result.stdout, incomplete),
        safe_captured_output(&result.stderr, incomplete)
    );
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
            "stdout_dropped":result.stdout_dropped,"stderr_dropped":result.stderr_dropped,"output_omitted":incomplete}))
}

pub(crate) fn safe_captured_output(output: &str, incomplete: bool) -> &str {
    if incomplete {
        "[output omitted because capture was incomplete before secret redaction]"
    } else {
        output
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
