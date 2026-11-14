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
        return crate::vm::run(config, root, cwd, command, timeout_ms);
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
    let options = ProcessOptions {
        argv,
        env: command_environment(std::env::vars_os()),
        cwd: cwd.to_path_buf(),
        timeout_ms,
    };
    let result = match recode_ffi::run(&options) {
        Ok(result) => result,
        Err(error @ NativeError::OutcomeUnknown { .. }) => {
            return ToolOutput::error(format!("command outcome is unknown: {error}"))
                .with_data(json!({"outcome_unknown":true}));
        }
        Err(error) => return ToolOutput::error(format!("cannot run command: {error}")),
    };
    let status = if let Some(errno) = result.spawn_errno {
        format!("could not start command (OS error {errno})")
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
    let text = format!(
        "{notice}{status}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        result.stdout, result.stderr
    );
    let is_error = result.timed_out || result.spawn_errno.is_some() || result.exit_code != Some(0);
    let output = if is_error {
        ToolOutput::error(text)
    } else {
        ToolOutput::ok(text)
    };
    output.with_display(Display::Command { command: command.into(), exit_code: result.exit_code, background_pid: None, timed_out: result.timed_out })
        .with_data(json!({"booth":confinement,"exit_code":result.exit_code,"timed_out":result.timed_out,
            "outcome_unknown":result.timed_out || result.signal.is_some() || result.exit_code.is_none(),
            "stdout_dropped":result.stdout_dropped,"stderr_dropped":result.stderr_dropped}))
}

fn command_environment(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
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
        ) || upper.starts_with("LC_")
            || upper.starts_with("XDG_");
        if allowed && !secret && !injection {
            env.insert(key, value);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_environment_passes_only_allowed_nonsecret_values() {
        let env = command_environment(vec![
            ("PATH".into(), "/bin".into()),
            ("XDG_CACHE_HOME".into(), "/tmp/cache".into()),
            ("XDG_API_KEY".into(), "secret".into()),
            ("ANTHROPIC_API_KEY".into(), "secret".into()),
            ("LD_PRELOAD".into(), "bad".into()),
            ("RECODE_SECRET".into(), "bad".into()),
        ]);
        let names: Vec<_> = env.iter().map(|(key, _)| key.to_string_lossy()).collect();
        assert!(names.contains(&"PATH".into()));
        assert!(names.contains(&"XDG_CACHE_HOME".into()));
        assert!(names.contains(&"RECODE_AGENT".into()));
        assert!(!names.contains(&"XDG_API_KEY".into()));
        assert!(!names.contains(&"ANTHROPIC_API_KEY".into()));
        assert!(!names.contains(&"LD_PRELOAD".into()));
        assert!(!names.contains(&"RECODE_SECRET".into()));
    }
}
