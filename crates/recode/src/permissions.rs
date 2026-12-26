//! Which permission mode and command booth a run uses, and what the person is told about them.
//!
//! Each of the two comes from the first of: `--full-auto`; its own flag (`--gate`, `--booth`);
//! the user's own settings file (`gate.mode`, `booth.mode`; a project's file never counts); the
//! built-in default, `workspace` and `required`. Someone who has not chosen gets an agent that
//! edits files and runs commands inside the project without asking; commands run inside the
//! booth, with no network. It still asks before writing outside the project and before
//! destructive or outward-facing commands, and a run that cannot ask refuses those.
//!
//! The booth's network comes from `--booth-network`, then `booth.network` in the settings the run
//! acts on (a project's file can only make it stricter), then `deny`. `--booth-network` with the
//! booth off is refused: commands outside the booth already have the whole network.
//!
//! `booth.writable` names more folders confined commands may write. Each entry is an absolute
//! path or starts with `~/`, and names a folder that exists; anything else stops the run before a
//! command runs in a booth other than the one written down.
//!
//! The default is never weakened quietly. A run that cannot ask refuses what needs approval, and
//! ends with a coded error that names the flag to pass. A booth that cannot start refuses the
//! command and says which flag runs commands without it.
//!
//! Limits: a project's `gate.rules` still apply, and an `allow` rule there skips the question.

use crate::{BoothArg, BoothNetworkArg, GateArg};
use anyhow::{Result, anyhow, bail};
use recode_agent::{Agent, AgentError};
use recode_core::ToolOutput;
use recode_core::config::{
    BoothMode, BoothNetwork, BoothSettings, GateMode, GateSettings, Settings,
};
use recode_core::paths::Dirs;
use recode_ext::settings::LoadedSettings;
use recode_tools::EnvAllow;
use std::cell::Cell;
use std::path::{Path, PathBuf};

/// The code a refused action and the run that ends because of it carry.
pub(crate) const APPROVAL_UNAVAILABLE: &str = "approval_unavailable";

/// What the person can pass to let a run that cannot ask act, in the order they are offered.
const GATE_FLAGS: &str = "--gate workspace, --gate free or --full-auto";

/// What lets a run act that the default `workspace` mode asks about.
const BEYOND_WORKSPACE_FLAGS: &str = "--gate free or --full-auto";

/// Where a mode in force came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    FullAuto,
    Flag,
    Settings,
    Default,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::FullAuto => "full-auto",
            Source::Flag => "flag",
            Source::Settings => "your settings",
            Source::Default => "default",
        }
    }
}

/// The permission mode and booth a run uses, and where each came from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Permissions {
    pub(crate) gate: GateArg,
    pub(crate) gate_from: Source,
    pub(crate) booth: BoothArg,
    pub(crate) booth_from: Source,
    /// What a command inside the booth may reach over the network.
    pub(crate) network: BoothNetwork,
    pub(crate) network_from: Source,
}

/// What the user's own settings file chose. `None` means nobody chose, so the default applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserChoice {
    pub(crate) gate: Option<GateMode>,
    pub(crate) booth: Option<BoothMode>,
    pub(crate) network: Option<BoothNetwork>,
}

impl UserChoice {
    /// Read the choice from loaded settings. `trusted` is the settings the run acts on
    /// ([`LoadedSettings::applied`]), which never hold a project's mode.
    pub(crate) fn from_settings(loaded: Option<&LoadedSettings>, trusted: &Settings) -> Self {
        let Some(loaded) = loaded else {
            return Self::default();
        };
        Self {
            gate: loaded
                .chosen_by_user(&["gate", "mode"])
                .then_some(trusted.gate.mode),
            booth: loaded
                .chosen_by_user(&["booth", "mode"])
                .then_some(trusted.booth.mode),
            // A project's file may only make the network stricter, so whatever is not the
            // default came from a choice the run must honour.
            network: (loaded.chosen_by_user(&["booth", "network"])
                || trusted.booth.network != BoothNetwork::Deny)
                .then_some(trusted.booth.network),
        }
    }
}

/// Resolve the modes in force. A user settings file that chooses `bypass` is refused: the
/// command line does not offer it, and it would remove the built-in floor.
pub(crate) fn resolve(
    full_auto: bool,
    gate: Option<GateArg>,
    booth: Option<BoothArg>,
    user: UserChoice,
) -> Result<Permissions> {
    let (network, network_from) = match user.network {
        Some(network) => (network, Source::Settings),
        None => (BoothNetwork::Deny, Source::Default),
    };
    if full_auto {
        return Ok(Permissions {
            gate: GateArg::Free,
            gate_from: Source::FullAuto,
            booth: BoothArg::Required,
            booth_from: Source::FullAuto,
            network,
            network_from,
        });
    }
    let (gate, gate_from) = match (gate, user.gate) {
        (Some(flag), _) => (flag, Source::Flag),
        (None, Some(mode)) => (gate_from_settings(mode)?, Source::Settings),
        (None, None) => (GateArg::Workspace, Source::Default),
    };
    let (booth, booth_from) = match (booth, user.booth) {
        (Some(flag), _) => (flag, Source::Flag),
        (None, Some(mode)) => (booth_from_settings(mode), Source::Settings),
        (None, None) => (BoothArg::Required, Source::Default),
    };
    Ok(Permissions {
        gate,
        gate_from,
        booth,
        booth_from,
        network,
        network_from,
    })
}

impl Permissions {
    /// The booth of the dashboard's chat. It is confined, unless the person chose no questions and no
    /// sandbox. The demo always is.
    pub(crate) fn dashboard_booth(&self, demo: bool) -> &'static str {
        let full = matches!((self.gate, self.booth), (GateArg::Free, BoothArg::Off));
        if full && !demo { "off" } else { "required" }
    }
}

/// Give the agent its gate, and with it the programs the person already allowed to run outside
/// the sandbox in this project (`outside-sandbox.json` in their data folder). A run that saves
/// nothing (`--no-save`), or one whose data folder cannot be found, reads and writes no such
/// list: an "always allow" answer then lasts for the conversation.
pub(crate) fn apply_gate(
    agent: &mut Agent,
    settings: GateSettings,
    saved: bool,
) -> Result<(), AgentError> {
    agent.set_gate_settings(settings)?;
    if saved && let Ok(dirs) = Dirs::from_env() {
        agent.set_outside_sandbox_file(dirs.outside_sandbox_file());
    }
    Ok(())
}

/// The gate's own mode for a permission mode. `dev` is `workspace` with more commands allowed.
pub(crate) fn mode_of(gate: GateArg) -> GateMode {
    match gate {
        GateArg::Free => GateMode::Free,
        GateArg::Workspace | GateArg::Dev => GateMode::Workspace,
        GateArg::Ask => GateMode::Ask,
    }
}

/// The variables `booth.env_allow` names, checked.
pub(crate) fn env_allow(booth: &BoothSettings) -> Result<EnvAllow> {
    EnvAllow::new(&booth.env_allow).map_err(|why| {
        anyhow!(
            "booth.env_allow has {why} (booth_env_allow_invalid). Nothing ran. Fix the entry in \
             your settings file."
        )
    })
}

/// Which variables commands get besides the usual ones. Names only.
pub(crate) fn env_notice(booth: &BoothSettings) -> Option<String> {
    let allowed = env_allow(booth).ok()?;
    let (set, unset) = allowed.found();
    let mut parts = Vec::new();
    if !set.is_empty() {
        parts.push(format!("commands also get {}", set.join(", ")));
    }
    if !unset.is_empty() {
        parts.push(format!("not set here: {}", unset.join(", ")));
    }
    (!parts.is_empty()).then(|| format!("booth.env_allow: {}", parts.join("; ")))
}

/// One `booth.writable` entry as an absolute folder that exists.
fn writable_folder(entry: &str, home: &Path) -> Result<PathBuf> {
    let path = match entry.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if entry == "~" => home.to_path_buf(),
        None => PathBuf::from(entry),
    };
    if !path.is_absolute() {
        bail!(
            "booth.writable has `{entry}`, which is neither an absolute path nor one under ~/ \
             (booth_writable_invalid). Nothing ran. Fix the entry in your settings file."
        );
    }
    if !path.is_dir() {
        bail!(
            "booth.writable has `{entry}`, and {} is not a folder that exists \
             (booth_writable_invalid). Nothing ran. Create the folder or remove the entry from \
             your settings file.",
            path.display()
        );
    }
    Ok(path)
}

fn network_label(network: BoothNetwork) -> &'static str {
    match network {
        BoothNetwork::Deny => "deny",
        BoothNetwork::Loopback => "loopback",
        BoothNetwork::Allow => "allow",
    }
}

impl From<BoothArg> for recode_tools::Booth {
    fn from(arg: BoothArg) -> Self {
        match arg {
            BoothArg::Off => Self::Off,
            BoothArg::Auto => Self::Auto,
            BoothArg::Required => Self::Required,
        }
    }
}

impl From<BoothNetworkArg> for BoothNetwork {
    fn from(arg: BoothNetworkArg) -> Self {
        match arg {
            BoothNetworkArg::Deny => BoothNetwork::Deny,
            BoothNetworkArg::Loopback => BoothNetwork::Loopback,
            BoothNetworkArg::Allow => BoothNetwork::Allow,
        }
    }
}

fn gate_from_settings(mode: GateMode) -> Result<GateArg> {
    match mode {
        GateMode::Ask => Ok(GateArg::Ask),
        GateMode::Workspace => Ok(GateArg::Workspace),
        GateMode::Free => Ok(GateArg::Free),
        GateMode::Bypass => bail!(
            "`gate.mode` is `bypass` in your settings file, and the command line does not offer \
             it because it removes the built-in floor (gate_mode_unsupported). Set it to `free`, \
             `workspace` or `ask`, or pass --gate."
        ),
    }
}

fn booth_from_settings(mode: BoothMode) -> BoothArg {
    match mode {
        BoothMode::Off => BoothArg::Off,
        BoothMode::Auto => BoothArg::Auto,
        BoothMode::Required => BoothArg::Required,
    }
}

impl GateArg {
    pub(crate) fn label(self) -> &'static str {
        match self {
            GateArg::Free => "free",
            GateArg::Workspace => "workspace",
            GateArg::Dev => "dev",
            GateArg::Ask => "ask",
        }
    }
}

impl BoothArg {
    pub(crate) fn label(self) -> &'static str {
        match self {
            BoothArg::Off => "off",
            BoothArg::Auto => "auto",
            BoothArg::Required => "required",
        }
    }
}

impl Permissions {
    /// Apply `--booth-network`. It is refused with the booth off, where it would change nothing:
    /// commands outside the booth already have the whole network.
    pub(crate) fn with_network_flag(self, flag: Option<BoothNetworkArg>) -> Result<Self> {
        let Some(flag) = flag else {
            return Ok(self);
        };
        if matches!(self.booth, BoothArg::Off) {
            bail!(
                "--booth-network sets what commands inside the booth may reach, and the booth is \
                 off ({}), so commands already have your whole network. Nothing ran. Drop \
                 --booth-network, or pass --booth required.",
                self.booth_from.label()
            );
        }
        Ok(Self {
            network: flag.into(),
            network_from: Source::Flag,
            ..self
        })
    }

    /// The folders `booth.writable` adds for confined commands, checked. None with the booth off,
    /// where commands may already write anywhere you can.
    /// `booth.env_allow` is checked with them, whether the booth is on or not.
    pub(crate) fn booth_writable(
        &self,
        booth: &BoothSettings,
        home: &Path,
    ) -> Result<Vec<PathBuf>> {
        env_allow(booth)?;
        if matches!(self.booth, BoothArg::Off) {
            return Ok(Vec::new());
        }
        let entries = booth.writable.iter();
        entries.map(|entry| writable_folder(entry, home)).collect()
    }

    /// The one-line summary printed at the start of a run without the terminal UI. The network
    /// is named only when the booth is on and lets commands reach more than nothing.
    pub(crate) fn summary(&self) -> String {
        let network = if matches!(self.booth, BoothArg::Off) || self.network == BoothNetwork::Deny {
            String::new()
        } else {
            format!(
                ", network {} ({})",
                network_label(self.network),
                self.network_from.label()
            )
        };
        format!(
            "permission mode: {} ({}); command sandbox: {} ({}){network}",
            self.gate.label(),
            self.gate_from.label(),
            self.booth.label(),
            self.booth_from.label()
        )
    }

    /// Whether nothing about permissions was chosen: the gate, the booth and the network are all
    /// the defaults. Such a run prints no permission line.
    pub(crate) fn all_default(&self) -> bool {
        self.gate_from == Source::Default
            && self.booth_from == Source::Default
            && self.network_from == Source::Default
    }

    /// Whether the run asks before changes only because nobody chose otherwise.
    fn asks_by_default(&self) -> bool {
        self.gate_from == Source::Default && matches!(self.gate, GateArg::Ask)
    }

    /// Whether the booth is required only because nobody chose otherwise.
    fn booth_by_default(&self) -> bool {
        self.booth_from == Source::Default && matches!(self.booth, BoothArg::Required)
    }

    /// For a run that cannot ask: a notice that its changes will be refused, when that is so
    /// because nobody chose a mode.
    pub(crate) fn cannot_ask_notice(&self, can_ask: bool) -> Option<String> {
        (self.asks_by_default() && !can_ask).then(|| {
            format!(
                "this run cannot ask you to approve changes, so they will be refused; to allow \
                 them, pass {GATE_FLAGS}"
            )
        })
    }

    /// For a run that can never ask and exists to change files (a swarm, worktree tasks): an
    /// error before any model request when the mode is `ask` only because nobody chose.
    pub(crate) fn require_choice_for(&self, what: &str) -> Result<()> {
        if self.asks_by_default() {
            bail!(
                "{what} cannot ask for approval, and the permission mode is ask because none was \
                 chosen, so every change would be refused ({APPROVAL_UNAVAILABLE}). Nothing was \
                 sent to a model. Pass --gate workspace or --gate free (or set gate.mode in your \
                 settings file)."
            );
        }
        Ok(())
    }

    /// Added to a command the booth refused, when the booth is on only because nobody chose.
    pub(crate) fn booth_unavailable_hint(&self) -> Option<String> {
        self.booth_by_default().then(|| {
            "Nothing ran outside the sandbox. The booth is on because no --booth was chosen; to \
             run commands without it, pass --booth off (or set booth.mode to off in your settings \
             file)."
                .to_string()
        })
    }

    /// At the start of a run whose default booth cannot confine anything on this host.
    pub(crate) fn booth_notice(&self, probe: &BoothProbe) -> Option<String> {
        (self.booth_by_default() && !probe.can_confine).then(|| {
            format!(
                "the booth cannot confine commands on this machine ({}), so every command will be \
                 refused. To run commands without the sandbox, pass --booth off (or set booth.mode \
                 to off in your settings file).",
                probe.detail
            )
        })
    }

    /// The booth network as the terminal UI names it: `allow` or `loopback`, and `None` when the
    /// booth is off or the network is denied, so the screen only mentions a network that is open.
    pub(crate) fn shown_network(&self) -> Option<&'static str> {
        if matches!(self.booth, BoothArg::Off) {
            return None;
        }
        match self.network {
            BoothNetwork::Deny => None,
            BoothNetwork::Loopback => Some("loopback"),
            BoothNetwork::Allow => Some("allow"),
        }
    }

    /// A `loopback` network this machine's booth cannot enforce stops the run before anything
    /// runs. Otherwise `--booth required` would refuse every command, and `--booth auto` would
    /// run every command with no sandbox at all, because of a setting meant to restrict it.
    pub(crate) fn network_check(&self, probe: &BoothProbe) -> Result<()> {
        if matches!(self.booth, BoothArg::Off)
            || self.network != BoothNetwork::Loopback
            || probe.can_loopback
        {
            return Ok(());
        }
        bail!(
            "the booth network is loopback ({}), and the booth on this machine cannot limit the \
             network to loopback ({}). Nothing ran. Choose --booth-network deny or allow, or \
             change booth.network in your settings file.",
            self.network_from.label(),
            probe.detail
        )
    }

    /// [`Permissions::network_check`] for this machine. The host is probed only for a loopback
    /// network in the booth.
    pub(crate) fn host_network_check(&self) -> Result<()> {
        if matches!(self.booth, BoothArg::Off) || self.network != BoothNetwork::Loopback {
            return Ok(());
        }
        self.network_check(&BoothProbe::host())
    }

    /// [`Permissions::booth_notice`] for this machine. The host is probed only when the booth
    /// is on by default.
    pub(crate) fn host_booth_notice(&self) -> Option<String> {
        if !self.booth_by_default() {
            return None;
        }
        self.booth_notice(&BoothProbe::host())
    }

    /// MCP servers run outside the booth. A booth the person required refuses to start them; the
    /// default booth starts the servers the person selected and says they are not confined.
    pub(crate) fn mcp_check(&self, selects_mcp: bool) -> Result<Option<String>> {
        if !selects_mcp || !matches!(self.booth, BoothArg::Required) {
            return Ok(None);
        }
        match self.booth_from {
            Source::Default => Ok(Some(
                "MCP servers run outside the booth: the servers you selected are not confined. \
                 Commands the agent runs still are."
                    .to_string(),
            )),
            Source::Flag | Source::FullAuto => {
                bail!("--booth required cannot confine MCP servers; no server was started")
            }
            Source::Settings => bail!(
                "booth.mode is required in your settings file, and the booth cannot confine MCP \
                 servers; no server was started. Pass --booth auto or --booth off for this run."
            ),
        }
    }

    /// Counts refusals for the end-of-run error, when the run cannot ask and nobody chose the
    /// mode that asks.
    pub(crate) fn unasked_watch(&self, can_ask: bool) -> Option<UnaskedRefusals> {
        let asks = matches!(self.gate, GateArg::Ask | GateArg::Workspace | GateArg::Dev);
        (self.gate_from == Source::Default && asks && !can_ask).then(|| UnaskedRefusals {
            count: Cell::new(0),
            mode: self.gate.label(),
        })
    }
}

/// What the host's sandbox can do, from the native probe.
pub(crate) struct BoothProbe {
    pub(crate) can_confine: bool,
    /// Whether the booth can limit the network to this machine (`loopback`).
    pub(crate) can_loopback: bool,
    pub(crate) detail: String,
}

impl BoothProbe {
    /// Probe this machine. A probe that fails counts as a booth that cannot confine.
    pub(crate) fn host() -> Self {
        match recode_ffi::probe_jail() {
            // The booth confines writes and turns the network off; it needs both.
            Ok(caps) => Self {
                can_confine: caps.fs_confine && caps.net_deny,
                can_loopback: caps.fs_confine && caps.net_loopback,
                detail: format!("{}: {}", caps.mechanism, caps.detail),
            },
            Err(error) => Self {
                can_confine: false,
                can_loopback: false,
                detail: error.to_string(),
            },
        }
    }
}

/// Actions refused because the run could not ask, counted while it runs.
#[derive(Debug)]
pub(crate) struct UnaskedRefusals {
    count: Cell<u32>,
    /// The default mode that asked: `workspace`, or `ask`.
    mode: &'static str,
}

impl UnaskedRefusals {
    /// Count `output` when the gate refused it because nobody could be asked.
    pub(crate) fn observe(&self, output: &ToolOutput) {
        if is_unasked_refusal(output) {
            self.count.set(self.count.get().saturating_add(1));
        }
    }

    /// Count one refusal whose gate code is already known.
    pub(crate) fn observe_code(&self, code: &str) {
        if code == APPROVAL_UNAVAILABLE {
            self.count.set(self.count.get().saturating_add(1));
        }
    }

    /// The error the run ends with, if anything was refused.
    pub(crate) fn failure(&self) -> Option<String> {
        let count = self.count.get();
        (count > 0).then(|| {
            let (actions, they) = if count == 1 {
                ("action", "it")
            } else {
                ("actions", "they")
            };
            let (what, flags) = if self.mode == "ask" {
                ("ask", GATE_FLAGS)
            } else {
                (
                    "workspace, which asks before writing outside the project and before \
                     destructive or outward-facing commands,",
                    BEYOND_WORKSPACE_FLAGS,
                )
            };
            format!(
                "{count} {actions} needed approval, and this run cannot ask, so {they} did not run \
                 ({APPROVAL_UNAVAILABLE}). The permission mode is {what} because none was chosen. \
                 To let a run like this act, pass {flags}, or set gate.mode in your settings \
                 file; or run recode in a terminal to be asked."
            )
        })
    }
}

/// Whether the gate refused this tool call because nobody could be asked.
fn is_unasked_refusal(output: &ToolOutput) -> bool {
    output
        .data
        .get("_recode_gate_denial_v1")
        .and_then(|denial| denial.get("code"))
        .and_then(|code| code.as_str())
        == Some(APPROVAL_UNAVAILABLE)
}

#[cfg(test)]
#[path = "permissions_tests.rs"]
mod tests;
