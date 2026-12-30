//! How commands run for a conversation: the booth, what it protects, and the output limits.

use super::{EnvAllow, ReadPolicy};
use recode_core::config::BoothNetwork;
use recode_core::{CancellationToken, ToolOutput};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How commands are confined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Booth {
    #[default]
    Off,
    Auto,
    Required,
    Vm,
}

/// A disposable place away from this computer's files, where commands run when the booth is [`Booth::Vm`].
pub trait TestRoom: Send + Sync {
    /// Runs `command` in a copy of `root`, starting in its folder `cwd`. A room that could not be made is an
    /// error in the output, and the command did not run.
    fn run(
        &self,
        root: &Path,
        cwd: &Path,
        command: &str,
        timeout_ms: u64,
        cancel: Option<&CancellationToken>,
    ) -> ToolOutput;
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
    /// Variables commands get besides the usual ones (`booth.env_allow`), in the booth or out of it.
    /// Not in a VM.
    pub env_allow: EnvAllow,
    /// Paths a confined command may not read, such as credential stores. Applied only where the
    /// booth can enforce it ([`recode_ffi::can_hide_reads`]); elsewhere commands can read them.
    pub unreadable_paths: Vec<PathBuf>,
    /// Keep what git runs later out of a confined command's reach under the project
    /// ([`recode_ffi::JailPolicy::git_guard`]). Set it only where the booth can keep a path
    /// read-only inside the project; elsewhere the booth refuses the command.
    pub git_guard: bool,
    /// The person's home folder, whose settings a confined command may not change when the project is that folder or
    /// holds it. `None` stands for the one of the process.
    pub home: Option<PathBuf>,
    /// Optional per-file read policy, applied before search opens a file.
    pub read_allowed: Option<Arc<ReadPolicy>>,
    pub vm: Option<Arc<dyn TestRoom>>,
    /// An optional request to stop an in-flight command; effects already made are not undone.
    pub cancel: Option<CancellationToken>,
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
    /// The person approved this one command to run outside the booth. Set for a single call,
    /// after the gate allowed it; it has no effect on a command that did not ask.
    pub outside_sandbox_approved: bool,
    /// This one command asked to run outside the booth and stays in it, because the person allowed the
    /// network in this folder instead. Its result says so.
    pub kept_in_sandbox: bool,
}

impl ExecutionOptions {
    /// The person's home folder, when it is known.
    pub(super) fn home_folder(&self) -> Option<PathBuf> {
        let of_process = || std::env::var_os("HOME").map(PathBuf::from);
        let home = self.home.clone().or_else(of_process);
        home.filter(|home| home.is_absolute())
    }
}
