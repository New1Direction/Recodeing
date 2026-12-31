//! A check that Recodeing runs itself, such as a project's tests, on what an agent made.
//!
//! An agent wrote the code, and perhaps the tests, and nobody has read either. So the command runs in the booth: no
//! network, and no writes outside the folder and the temp folder. Where the booth cannot do that, nothing runs.
//! [`hidden_stores`] are what an agent's own commands may not read.
//!
//! # Limits
//!
//! - Only the exit code counts. Nothing is known of single tests.
//! - Tests that need the network, or a cache outside the project, cannot pass here.

use crate::Shared;
use recode_core::ToolCall;
use recode_gate::{Gate, GateEnv, GateError};
use recode_tools::ExecutionOptions;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A first build in a fresh folder can take minutes.
pub(crate) const LIMIT: Duration = Duration::from_secs(10 * 60);

/// What a check said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ended {
    /// `None` when there is no result.
    pub passed: Option<bool>,
    pub exit: Option<i64>,
    /// Why there is no result.
    pub why: Option<String>,
    pub output: String,
}

impl Ended {
    pub(crate) fn unknown(why: impl Into<String>) -> Self {
        Self {
            why: Some(why.into()),
            ..Self::default()
        }
    }
}

/// Where the person's keys and sign-ins are, unless the person's settings let commands read them. `folder` is where the
/// command is to run.
pub(crate) fn hidden_stores(state: &Shared, folder: &Path) -> Result<Vec<PathBuf>, GateError> {
    let Some(home) = state.home_folder() else {
        return Ok(Vec::new());
    };
    let dirs = state.resolve_dirs();
    let load = |dirs| recode_ext::settings::load(dirs, None, None).ok();
    // Without a project's file, which nobody may have looked at.
    let own = dirs.as_ref().and_then(load);
    let settings = own.map(|own| own.merged_untrusted().gate.clone());
    let env = GateEnv {
        config_dir: dirs.as_ref().map(|dirs| dirs.config.clone()),
        data_dir: dirs.map(|dirs| dirs.data),
        ..GateEnv::new(vec![folder.to_path_buf()], home)
    };
    let gate = Gate::new(&settings.unwrap_or_default(), env)?;
    Ok(gate.command_unreadable())
}

/// Runs `command` in `folder` for at most [`LIMIT`]. With `temp` it has that folder for what is temporary, which must be
/// in the one that commands share. This waits for it, so not on a thread that others need.
pub(crate) fn run(
    command: &str,
    folder: &Path,
    temp: Option<&Path>,
    options: &ExecutionOptions,
) -> Ended {
    // In the booth Go gets a cache for each folder, which stays for days. The folder is soon gone, so its cache goes
    // with this check.
    let cache = command.starts_with("go ").then(tempfile::tempdir);
    let command = match &cache {
        None => command.to_string(),
        Some(Ok(cache)) => format!("export GOCACHE='{}'; {command}", cache.path().display()),
        Some(Err(error)) => return Ended::unknown(format!("no folder for Go's cache: {error}")),
    };
    let command = match temp {
        None => command,
        Some(temp) => format!("export TMPDIR='{}'; {command}", temp.display()),
    };
    let limit = u64::try_from(LIMIT.as_millis()).unwrap_or(u64::MAX);
    let call = ToolCall {
        id: "race-check".into(),
        name: "execute_command".into(),
        input: serde_json::json!({"command": command, "timeout_ms": limit}),
    };
    let output = match recode_tools::prepare(&call, folder) {
        Ok(prepared) => prepared.run_with(folder, options),
        Err(error) => return Ended::unknown(error),
    };
    let data = |key: &str| output.data.get(key);
    let is = |key: &str| data(key).and_then(Value::as_bool) == Some(true);
    let exit = data("exit_code").and_then(Value::as_i64);
    let ended = if data("booth").and_then(Value::as_str) == Some("refused") {
        Ended::unknown("the sandbox is not available here, and tests do not run without it")
    } else if is("timed_out") {
        Ended::unknown("the tests did not finish in 10 minutes")
    } else {
        match exit {
            // What a shell says of a program that is not there, or cannot be started.
            Some(126 | 127) => Ended::unknown("the test command could not be started"),
            Some(code) if code != 0 && is("booth_hint") => {
                Ended::unknown("the sandbox may have refused something the tests need")
            }
            Some(code) => Ended {
                passed: Some(code == 0),
                ..Ended::default()
            },
            None => Ended::unknown("the tests were stopped before they ended"),
        }
    };
    Ended {
        exit,
        output: output.text(),
        ..ended
    }
}
