//! The hub: every configured MCP server, started, watched and offered as tools.
//!
//! One [`Hub`] owns all the servers named in [`McpSettings`]. It starts them side by side, keeps
//! each one's state and last error for a status listing, turns their tools into
//! [`recode_core::ToolSpec`]s under stable names, and routes calls back to the right server. A
//! server that fails, hangs or crashes never takes another server, or the product, with it.
//!
//! ## States
//!
//! | State | Meaning | How it leaves |
//! | --- | --- | --- |
//! | `disabled` | `disabled: true` in settings | change settings, [`Hub::reload_with`] |
//! | `awaiting-trust` | optional project MCP trust is missing or unreadable | record trust, then [`Hub::reload`] |
//! | `awaiting-approval` | a project server nobody has approved, or whose definition changed | [`Hub::approve`] |
//! | `stopped` | not started yet, or stopped on purpose | [`Hub::start`], [`Hub::reload`] |
//! | `on-demand` | not started; the tools it listed last time are offered | a call to one of them, [`Hub::reload`] |
//! | `starting` | connecting and listing tools | by itself |
//! | `ready` | connected; its tools are offered | [`Hub::reload`], [`Hub::revoke`], a crash |
//! | `needs-login` | a remote server answered `401` with a challenge | [`Hub::login`] |
//! | `failed` | bad settings, could not start, ran out of time, or went away | [`Hub::reload`] |
//!
//! ## Limits
//!
//! - A crashed server is not restarted on its own. It shows as `failed` with the reason;
//!   [`Hub::reload`] starts it again. Restarting quietly could repeat a tool call's effect.
//! - A tool call that times out or loses its connection has an unknown outcome. The hub says so
//!   and never repeats the call.
//! - `settings.tools.enable` / `disable` are not applied here. The hub offers every tool that
//!   passes the server's own `include_tools`; whoever registers the tools applies the rest.
//! - The call timeout and the result size limits are [`HubOptions`] fields, not settings keys.
//! - Project approval and optional project trust are checked again before tool, resource and
//!   prompt requests. A revocation does not stop a running server; background tool-list refreshes
//!   can still occur, and a revocation can race with a request already dispatched.
//! - There is no limit on how many tools one server may list. A server with a very large
//!   catalog should be marked `deferred` in settings.
//! - A server that announces tool-list changes without pause is listed again and again, one
//!   request at a time. Nothing slows it down further.

use crate::approval::Approvals;
use crate::client::{Connector, McpClient, ServerIdentity, ToolInfo};
use crate::config::Origin;
use crate::convert::OutputLimits;
use crate::error::McpError;
use crate::expand::{EnvReader, process_env_with_lockbox};
use crate::oauth::{self, LoginOptions};
use crate::rmcp_client::RmcpConnector;
use crate::saved_tools::SavedTools;
use crate::trust::ProjectTrust;
use crate::util::lock;
use globset::GlobSet;
use recode_core::ToolSpec;
use recode_core::config::{McpServer, McpSettings};
use recode_core::paths::Dirs;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

mod access;
mod approval;
mod ask_clock;
mod call;
mod catalog;
mod events;
mod login;
mod offer;
mod on_demand;
mod preflight;
mod resources;
mod start;
mod status;
mod stop;

pub use status::{ServerState, ServerStatus};

/// Startup deadline used when settings give none. Longer than the ten seconds the protocol probe
/// may take against an old server that ignores it.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Time one tool call may take when [`HubOptions::call_timeout`] is not changed.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Bytes of a tool's own name quoted in a warning about it.
const NAME_IN_WARNING_BYTES: usize = 200;

/// Everything a [`Hub`] is built from.
#[derive(Clone)]
pub struct HubOptions {
    /// The merged MCP settings: every server from the user's file, the project's file and flags.
    pub settings: McpSettings,
    /// Names in `settings.servers` that came from the project's settings file. These do not
    /// start until approved.
    pub project_servers: BTreeSet<String>,
    /// Optional independent trust requirement for project-origin MCP settings. Without one,
    /// callers must enforce project trust themselves; server approval remains required either way.
    pub project_trust: Option<ProjectTrust>,
    /// The project the approvals belong to, and the working directory local servers start in.
    pub project_root: PathBuf,
    /// Where approvals are stored.
    pub approvals: Approvals,
    /// Where OAuth logins are stored. `None` turns [`Hub::login`] off.
    pub tokens_dir: Option<PathBuf>,
    /// Where tool lists are kept for next time. `None` keeps none, so every server starts at once.
    pub saved_tools: Option<SavedTools>,
    /// Reads the environment for `${NAME}` in `env` and `headers`.
    pub env: EnvReader,
    /// How long one server may take to connect and list its tools.
    pub startup_timeout: Duration,
    /// How long one tool call may take, not counting time spent waiting for the person to
    /// answer a question the server asked.
    pub call_timeout: Duration,
    /// How large a tool result may be.
    pub limits: OutputLimits,
    /// How logins are carried out.
    pub login: LoginOptions,
    /// Opens the connections.
    pub connector: Arc<dyn Connector>,
}

impl HubOptions {
    /// Options for the product: the real environment, the approvals file and login directory
    /// under `dirs`, and the SDK-backed connector. `project_servers` starts empty.
    pub fn new(settings: McpSettings, dirs: &Dirs, project_root: impl Into<PathBuf>) -> Self {
        let tokens_dir = dirs.data.join(oauth::TOKENS_DIR);
        let startup_timeout = settings
            .startup_timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_STARTUP_TIMEOUT);
        Self {
            settings,
            project_servers: BTreeSet::new(),
            project_trust: None,
            project_root: project_root.into(),
            approvals: Approvals::new(dirs.mcp_approvals_file()),
            tokens_dir: Some(tokens_dir.clone()),
            saved_tools: Some(SavedTools::new(dirs.cache.join("mcp-tools"))),
            env: process_env_with_lockbox(dirs.data.clone()),
            startup_timeout,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            limits: OutputLimits::default(),
            login: LoginOptions::default(),
            connector: Arc::new(RmcpConnector {
                tokens_dir: Some(tokens_dir),
                ..RmcpConnector::default()
            }),
        }
    }

    /// Say which server names came from the project's settings file.
    pub fn with_project_servers(
        mut self,
        names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.project_servers = names.into_iter().map(Into::into).collect();
        self
    }

    /// Require this independent project-trust store before starting or calling project servers.
    pub fn with_project_trust(mut self, trust: ProjectTrust) -> Self {
        self.project_trust = Some(trust);
        self
    }

    /// Replace the environment reader.
    pub fn with_env(mut self, env: EnvReader) -> Self {
        self.env = env;
        self
    }

    /// Replace the connector.
    pub fn with_connector(mut self, connector: Arc<dyn Connector>) -> Self {
        self.connector = connector;
        self
    }

    /// Change the startup deadline.
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Change the per-call timeout.
    pub fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Change the result size limits.
    pub fn with_limits(mut self, limits: OutputLimits) -> Self {
        self.limits = limits;
        self
    }
}

#[derive(Clone)]
struct ToolRevision {
    spec: ToolSpec,
    remote_name: String,
    revision: u64,
}

struct Slot {
    def: McpServer,
    origin: Origin,
    state: ServerState,
    error: Option<McpError>,
    client: Option<Arc<dyn McpClient>>,
    /// Actual socket handed to the local Marrow preset for this connection.
    marrow_socket: Option<PathBuf>,
    /// Tools as the server listed them, after `include_tools`.
    listed: Vec<ToolInfo>,
    filter: Option<GlobSet>,
    warnings: Vec<String>,
    identity: Option<ServerIdentity>,
    stderr_tail: String,
    last_exit: Option<String>,
    challenge: Option<String>,
    /// Changes every time the server is started, stopped or redefined, so late news about an
    /// earlier connection can be told apart and ignored. Values come from
    /// [`State::fresh_generation`] and are never used twice in one hub, not even by a server
    /// that was removed from settings and later added again under the same name.
    generation: u64,
    /// The tool revision its saved tools were offered under, once a call started it.
    offered_as: Option<u64>,
    /// Changes as soon as this connection announces a new tool list. A failed refresh keeps
    /// the old list for inspection, but its handles cannot be called until a refresh succeeds.
    tool_revision: u64,
    /// A change was announced but a complete, current listing has not yet been stored.
    tools_uncertain: bool,
    /// A close notice arrived, including while the connection was still starting.
    close_pending: bool,
    /// A listing after a tool-list change is under way for the current connection.
    relisting: bool,
    /// Another change was announced meanwhile (or before the connection was stored): list once
    /// more when the current listing is done.
    relist_again: bool,
}

impl Slot {
    fn new(def: McpServer, origin: Origin) -> Self {
        Self {
            def,
            origin,
            state: ServerState::Stopped,
            error: None,
            client: None,
            marrow_socket: None,
            listed: Vec::new(),
            filter: None,
            warnings: Vec::new(),
            identity: None,
            stderr_tail: String::new(),
            last_exit: None,
            challenge: None,
            generation: 0,
            offered_as: None,
            tool_revision: 0,
            tools_uncertain: false,
            close_pending: false,
            relisting: false,
            relist_again: false,
        }
    }

    /// Give the slot a new generation: whatever was in flight for the old one is now stale.
    fn renew(&mut self, generation: u64) {
        self.generation = generation;
        self.marrow_socket = None;
        self.offered_as = None;
        self.tool_revision = generation;
        self.tools_uncertain = false;
        self.close_pending = false;
        self.relisting = false;
        self.relist_again = false;
    }
}

#[derive(Clone)]
struct Entry {
    spec: ToolSpec,
    server: String,
    tool: String,
    revision: u64,
}

#[derive(Default)]
struct Catalog {
    /// Sorted by public name.
    entries: Vec<Entry>,
    by_name: HashMap<String, usize>,
}

struct State {
    slots: BTreeMap<String, Slot>,
    catalog: Catalog,
    started: bool,
    /// The last generation handed out. See [`Slot::generation`].
    last_generation: u64,
}

impl State {
    /// A generation no slot of this hub has had before.
    fn fresh_generation(&mut self) -> u64 {
        self.last_generation += 1;
        self.last_generation
    }
}

struct Inner {
    options: HubOptions,
    state: Mutex<State>,
    version: watch::Sender<u64>,
}

/// Owns every configured MCP server. Cheap to clone; clones share the same servers.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl Hub {
    /// The project whose approvals and working directory this hub uses.
    pub fn project_root(&self) -> &Path {
        &self.inner.options.project_root
    }

    /// Build a hub. Nothing is started and nothing is read from disk except the approvals file.
    /// Every server gets its first state: `disabled`, `awaiting-approval`, `failed` (bad
    /// settings) or `stopped`.
    pub fn new(options: HubOptions) -> Hub {
        let slots = Self::slots_for(&options.settings, &options.project_servers);
        let (version, _) = watch::channel(0);
        let hub = Hub {
            inner: Arc::new(Inner {
                options,
                state: Mutex::new(State {
                    slots,
                    catalog: Catalog::default(),
                    started: false,
                    last_generation: 0,
                }),
                version,
            }),
        };
        hub.preflight_all();
        hub
    }

    fn slots_for(settings: &McpSettings, project: &BTreeSet<String>) -> BTreeMap<String, Slot> {
        settings
            .servers
            .iter()
            .map(|(name, def)| {
                let origin = if project.contains(name) {
                    Origin::Project
                } else {
                    Origin::User
                };
                (name.clone(), Slot::new(def.clone(), origin))
            })
            .collect()
    }

    fn bump(&self) {
        self.inner.version.send_modify(|version| *version += 1);
    }

    /// A receiver whose value goes up whenever a server changes state or the set of tools
    /// changes. Wait on it to know when to ask for [`Hub::specs`] again.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.version.subscribe()
    }

    /// Change one slot if it still belongs to `generation`, then tell watchers.
    fn update(&self, name: &str, generation: u64, change: impl FnOnce(&mut Slot)) {
        {
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(name)
                && slot.generation == generation
            {
                change(slot);
            }
        }
        self.bump();
    }

    fn known(&self, name: &str) -> Result<(), McpError> {
        if lock(&self.inner.state).slots.contains_key(name) {
            Ok(())
        } else {
            Err(McpError::UnknownServer(name.to_string()))
        }
    }
}

#[cfg(test)]
mod tests;
