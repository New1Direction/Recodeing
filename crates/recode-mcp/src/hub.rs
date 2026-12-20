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

use crate::approval::{Approval, Approvals};
use crate::client::{
    Asker, CallOptions, CallResult, ClientEvent, Connector, EventSink, HostAsker, McpClient,
    PromptInfo, PromptResult, ResourceContent, ResourceInfo, ServerIdentity, ToolInfo,
};
use crate::config::{self, Origin, Target, Transport};
use crate::convert::{self, OutputLimits};
use crate::error::McpError;
use crate::expand::{EnvReader, process_env_with_lockbox};
use crate::naming;
use crate::oauth::{self, LoginOptions};
use crate::rmcp_client::RmcpConnector;
use crate::tool::McpTool;
use crate::trust::ProjectTrust;
use crate::util::{clip, lock};
use async_trait::async_trait;
use globset::GlobSet;
use recode_core::config::{McpServer, McpSettings};
use recode_core::paths::Dirs;
use recode_core::{Answer, CancellationToken, Coded, Question, ToolCx, ToolOutput, ToolSpec};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// Startup deadline used when settings give none. Longer than the ten seconds the protocol probe
/// may take against an old server that ignores it.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Time one tool call may take when [`HubOptions::call_timeout`] is not changed.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Bytes of a tool's own name quoted in a warning about it.
const NAME_IN_WARNING_BYTES: usize = 200;

struct CallFailure {
    error: McpError,
    may_have_dispatched: bool,
}

#[derive(Clone)]
struct ToolRevision {
    spec: ToolSpec,
    remote_name: String,
    revision: u64,
}

impl CallFailure {
    fn before(error: McpError) -> Self {
        Self {
            error,
            may_have_dispatched: false,
        }
    }

    fn after(error: McpError) -> Self {
        Self {
            error,
            may_have_dispatched: true,
        }
    }
}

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

/// Where one server stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    /// Switched off in settings.
    Disabled,
    /// Project MCP settings require separate project trust.
    AwaitingTrust,
    /// A project server that has not been approved, or whose definition changed since it was.
    AwaitingApproval,
    /// Not running: never started, or stopped on purpose.
    Stopped,
    /// Connecting and listing tools.
    Starting,
    /// Connected. Its tools are offered.
    Ready,
    /// A remote server that wants an OAuth login. `authorization_url` is filled in once
    /// [`Hub::login`] has started the flow and is the page the person must open.
    NeedsLogin { authorization_url: Option<String> },
    /// Not usable. [`ServerStatus::error`] says why.
    Failed,
}

impl ServerState {
    /// A stable kebab-case name, for listings and scripts.
    pub fn as_str(&self) -> &'static str {
        match self {
            ServerState::Disabled => "disabled",
            ServerState::AwaitingTrust => "awaiting-trust",
            ServerState::AwaitingApproval => "awaiting-approval",
            ServerState::Stopped => "stopped",
            ServerState::Starting => "starting",
            ServerState::Ready => "ready",
            ServerState::NeedsLogin { .. } => "needs-login",
            ServerState::Failed => "failed",
        }
    }
}

/// One server, as a status listing shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerStatus {
    pub name: String,
    pub origin: Origin,
    /// `None` when the definition names neither a command nor a URL, or both.
    pub transport: Option<Transport>,
    pub state: ServerState,
    /// Why the server is not ready, when it is not.
    pub error: Option<McpError>,
    /// The names the model sees for this server's tools, sorted.
    pub tools: Vec<String>,
    /// Things that were left out and why: a tool with an unusable schema, a name that could not
    /// be made unique.
    pub warnings: Vec<String>,
    /// What the server said about itself, once connected.
    pub identity: Option<ServerIdentity>,
    /// The end of a local server's stderr. Diagnostics only.
    pub stderr_tail: String,
    /// The approval fingerprint, or `None` if the definition contains credential-like text.
    pub fingerprint: Option<String>,
    /// How the server's process ended the last time it was stopped.
    pub last_exit: Option<String>,
    /// Whether its tools are offered through `find_tools` instead of up front.
    pub deferred: bool,
}

struct Slot {
    def: McpServer,
    origin: Origin,
    state: ServerState,
    error: Option<McpError>,
    client: Option<Arc<dyn McpClient>>,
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
            listed: Vec::new(),
            filter: None,
            warnings: Vec::new(),
            identity: None,
            stderr_tail: String::new(),
            last_exit: None,
            challenge: None,
            generation: 0,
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

/// What must happen before a server may start.
enum Preflight {
    Disabled,
    Invalid(McpError),
    /// Project MCP trust is absent or could not be checked.
    AwaitingTrust(Option<McpError>),
    /// Not approved. The error, when there is one, is why the approvals could not be read.
    AwaitingApproval(Option<McpError>),
    Go {
        target: Target,
        filter: Option<GlobSet>,
    },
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

    fn preflight_all(&self) {
        let pending: Vec<(String, McpServer, Origin)> = lock(&self.inner.state)
            .slots
            .iter()
            .map(|(name, slot)| (name.clone(), slot.def.clone(), slot.origin))
            .collect();
        for (name, def, origin) in pending {
            let preflight = self.preflight(&name, &def, origin);
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(&name) {
                Self::apply_preflight(slot, &preflight);
            }
        }
    }

    fn preflight(&self, name: &str, def: &McpServer, origin: Origin) -> Preflight {
        if def.disabled {
            return Preflight::Disabled;
        }
        let options = &self.inner.options;
        if origin == Origin::Project
            && let Some(trust) = &options.project_trust
        {
            match trust.is_trusted(&options.project_root) {
                Ok(true) => {}
                Ok(false) => return Preflight::AwaitingTrust(None),
                Err(error) => return Preflight::AwaitingTrust(Some(error)),
            }
        }
        let cwd = (!options.project_root.as_os_str().is_empty())
            .then_some(options.project_root.as_path());
        // Settings mistakes are reported before approval is asked for: nobody should be asked to
        // approve something that cannot run.
        let target = match config::resolve(name, def, options.env.as_ref(), cwd) {
            Ok(target) => target,
            Err(error) => return Preflight::Invalid(error),
        };
        let filter = match config::include_filter(name, def) {
            Ok(filter) => filter,
            Err(error) => return Preflight::Invalid(error),
        };
        if origin == Origin::Project {
            let fingerprint = match config::fingerprint(name, def) {
                Ok(fingerprint) => fingerprint,
                Err(error) => return Preflight::Invalid(error),
            };
            match options
                .approvals
                .is_approved(&options.project_root, name, &fingerprint)
            {
                Ok(true) => {}
                Ok(false) => return Preflight::AwaitingApproval(None),
                // Approvals that cannot be read approve nothing.
                Err(error) => return Preflight::AwaitingApproval(Some(error)),
            }
        }
        Preflight::Go { target, filter }
    }

    fn apply_preflight(slot: &mut Slot, preflight: &Preflight) {
        match preflight {
            Preflight::Disabled => {
                slot.state = ServerState::Disabled;
                slot.error = None;
            }
            Preflight::Invalid(error) => {
                slot.state = ServerState::Failed;
                slot.error = Some(error.clone());
            }
            Preflight::AwaitingTrust(error) => {
                slot.state = ServerState::AwaitingTrust;
                slot.error = error.clone();
            }
            Preflight::AwaitingApproval(error) => {
                slot.state = ServerState::AwaitingApproval;
                slot.error = error.clone();
            }
            Preflight::Go { .. } => {
                slot.state = ServerState::Stopped;
                slot.error = None;
            }
        }
    }

    fn bump(&self) {
        self.inner.version.send_modify(|version| *version += 1);
    }

    /// A receiver whose value goes up whenever a server changes state or the set of tools
    /// changes. Wait on it to know when to ask for [`Hub::specs`] again.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.version.subscribe()
    }

    /// Start every server that may start, all at the same time, and return once each has either
    /// become ready or settled into another state. Never fails: a server that does not come up
    /// is recorded in [`Hub::status`] and the others carry on.
    pub async fn start(&self) {
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            state.started = true;
            state.slots.keys().cloned().collect()
        };
        self.start_many(names).await;
    }

    async fn start_many(&self, names: Vec<String>) {
        let mut tasks = tokio::task::JoinSet::new();
        for name in names {
            let hub = self.clone();
            tasks.spawn(async move { hub.start_server(&name).await });
        }
        while tasks.join_next().await.is_some() {}
    }

    fn sink(&self, name: &str, generation: u64) -> EventSink {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let name = name.to_string();
        Arc::new(move |event| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let hub = Hub { inner };
            // Invalidate the catalog before scheduling any asynchronous follow-up. A model or
            // already-held tool handle must not use it while the follow-up is waiting to run.
            let schedule = {
                let mut state = lock(&hub.inner.state);
                let Some(slot) = state.slots.get_mut(&name) else {
                    return;
                };
                if slot.generation != generation {
                    return;
                }
                slot.tools_uncertain = true;
                match &event {
                    ClientEvent::ToolsChanged
                        if slot.relisting || slot.state == ServerState::Starting =>
                    {
                        slot.relist_again = true;
                        false
                    }
                    ClientEvent::ToolsChanged => true,
                    ClientEvent::Closed { .. } => {
                        slot.close_pending = true;
                        true
                    }
                }
            };
            hub.bump();
            if !schedule {
                return;
            }
            // Events arrive on the connection's own tasks; the follow-up work gets its own.
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let name = name.clone();
            runtime.spawn(async move {
                match event {
                    ClientEvent::ToolsChanged => hub.relist(&name, generation).await,
                    ClientEvent::Closed { detail } => {
                        hub.connection_lost(&name, generation, detail).await
                    }
                }
            });
        })
    }

    async fn start_server(&self, name: &str) {
        let Some((def, origin, seen)) = lock(&self.inner.state)
            .slots
            .get(name)
            .map(|slot| (slot.def.clone(), slot.origin, slot.generation))
        else {
            return;
        };
        // Reads the approvals file, so it runs outside the lock.
        let preflight = self.preflight(name, &def, origin);
        // Checking that nothing is running and claiming the start happen under one lock, so two
        // callers can never both start the same server.
        let claimed = {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            // The definition and the approval were read before this lock was taken. If the
            // server was stopped, revoked or redefined since, what was read may no longer hold,
            // and whoever did that decides what happens next.
            if slot.client.is_some()
                || slot.state == ServerState::Starting
                || slot.generation != seen
            {
                return;
            }
            match preflight {
                Preflight::Go { target, filter } => {
                    slot.renew(fresh);
                    slot.state = ServerState::Starting;
                    slot.error = None;
                    slot.warnings.clear();
                    slot.challenge = None;
                    Some((target, filter, slot.generation))
                }
                other => {
                    Self::apply_preflight(slot, &other);
                    None
                }
            }
        };
        self.bump();
        let Some((target, filter, generation)) = claimed else {
            return;
        };

        let options = &self.inner.options;
        let limit = options.startup_timeout;
        let deadline = Instant::now() + limit;
        let timed_out = || McpError::StartTimeout {
            server: name.to_string(),
            millis: limit.as_millis() as u64,
        };
        let sink = self.sink(name, generation);
        // Dropping the connect future at the deadline is what stops a server that hangs: the
        // connector leaves nothing running when dropped.
        let connected =
            tokio::time::timeout_at(deadline, options.connector.connect(name, &target, sink)).await;
        let client = match connected {
            Ok(Ok(client)) => client,
            Ok(Err(error)) => {
                return self.start_failed(name, generation, error, String::new(), None);
            }
            Err(_) => return self.start_failed(name, generation, timed_out(), String::new(), None),
        };
        let listed = tokio::time::timeout_at(deadline, client.list_tools())
            .await
            .map(|result| result.and_then(|tools| Self::checked_tool_metadata(name, tools)));
        let tools = match listed {
            Ok(Ok(tools)) => tools,
            failed => {
                let error = match failed {
                    Ok(Err(error)) => error,
                    _ => timed_out(),
                };
                let stderr = client.stderr_tail();
                let exit = client.close().await;
                return self.start_failed(name, generation, error, stderr, Some(exit));
            }
        };

        // Record notices received before the connection could be stored.
        let stored = {
            let mut state = lock(&self.inner.state);
            match state.slots.get_mut(name) {
                Some(slot) if slot.generation == generation => {
                    slot.identity = Some(client.identity());
                    slot.client = Some(client.clone());
                    slot.listed = Self::filtered(tools, filter.as_ref());
                    slot.filter = filter;
                    slot.state = ServerState::Ready;
                    slot.error = None;
                    slot.stderr_tail.clear();
                    let changed = std::mem::take(&mut slot.relist_again) || slot.tools_uncertain;
                    slot.tools_uncertain = changed;
                    let closed = slot.close_pending;
                    Self::rebuild(&mut state);
                    Some((changed, closed))
                }
                _ => None,
            }
        };
        self.bump();
        match stored {
            // Reloaded or removed while it was starting: this connection belongs to nobody.
            None => {
                client.close().await;
            }
            Some((changed, closed)) => {
                // The notice can arrive before the connection is stored; act on it now.
                if closed || client.is_closed() {
                    let detail = "the connection closed right after it was set up".to_string();
                    self.connection_lost(name, generation, detail).await;
                } else if changed {
                    // The list that was just stored may already be out of date. List again.
                    self.relist(name, generation).await;
                }
            }
        }
    }

    fn start_failed(
        &self,
        name: &str,
        generation: u64,
        error: McpError,
        stderr: String,
        exit: Option<String>,
    ) {
        tracing::warn!(
            server = name,
            code = error.code(),
            "MCP server did not start: {error}"
        );
        self.update(name, generation, |slot| {
            match &error {
                McpError::NeedsLogin { challenge, .. } => {
                    slot.state = ServerState::NeedsLogin {
                        authorization_url: None,
                    };
                    slot.challenge = challenge.clone();
                }
                _ => slot.state = ServerState::Failed,
            }
            slot.error = Some(error.clone());
            slot.stderr_tail = stderr;
            if exit.is_some() {
                slot.last_exit = exit;
            }
        });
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

    fn text_has_credential(text: &str) -> bool {
        !recode_tape::redact::redact_string(text).1.is_empty()
    }

    /// The ordinary redactor does not rewrite JSON keys. Refuse credential-like schema keys
    /// rather than changing the schema or sending such a key to a model.
    fn schema_has_credential_key(schema: &Value) -> bool {
        let mut pending = vec![schema];
        while let Some(value) = pending.pop() {
            match value {
                Value::Object(members) => {
                    for (key, value) in members {
                        if Self::text_has_credential(key) {
                            return true;
                        }
                        pending.push(value);
                    }
                }
                Value::Array(items) => pending.extend(items),
                _ => {}
            }
        }
        false
    }

    /// Check raw text before filtering, rewriting or shortening. A prefix or truncation could
    /// otherwise hide a recognizable credential from later scans.
    fn checked_tool_metadata(
        server: &str,
        tools: Vec<ToolInfo>,
    ) -> Result<Vec<ToolInfo>, McpError> {
        if tools.iter().any(|tool| {
            Self::text_has_credential(&tool.name)
                || tool.title.as_deref().is_some_and(Self::text_has_credential)
                || tool
                    .description
                    .as_deref()
                    .is_some_and(Self::text_has_credential)
                || Self::schema_has_credential_key(&tool.input_schema)
        }) {
            return Err(McpError::SensitiveToolMetadata {
                server: recode_tape::redact::redact_string(server).0,
            });
        }
        Ok(tools)
    }

    fn filtered(tools: Vec<ToolInfo>, filter: Option<&GlobSet>) -> Vec<ToolInfo> {
        let mut seen = BTreeSet::new();
        tools
            .into_iter()
            .filter(|tool| filter.is_none_or(|filter| filter.is_match(&tool.name)))
            // A server that lists the same name twice gets the first one; the name is the only
            // way to call it, so the second could never be reached.
            .filter(|tool| seen.insert(tool.name.clone()))
            .collect()
    }

    /// Work out every tool's public name and spec from the servers that are ready.
    fn rebuild(state: &mut State) {
        let mut pairs = Vec::new();
        let mut sources = Vec::new();
        for (server, slot) in state.slots.iter_mut() {
            slot.warnings.clear();
            if slot.state != ServerState::Ready {
                continue;
            }
            for tool in &slot.listed {
                // Check the schema first, so a tool that will be left out cannot force a suffix
                // onto a tool that stays.
                match convert::usable_schema(&tool.input_schema) {
                    Ok(_) => {
                        pairs.push((server.clone(), tool.name.clone()));
                        sources.push((tool.clone(), slot.def.deferred, slot.tool_revision));
                    }
                    Err(reason) => {
                        // The name is the server's own text and may be any length.
                        let shown = clip(&tool.name, NAME_IN_WARNING_BYTES);
                        tracing::warn!(%server, tool = %shown, "MCP tool left out: {reason}");
                        slot.warnings
                            .push(format!("tool `{shown}` was left out: {reason}"));
                    }
                }
            }
        }
        let names = naming::assign(&pairs);
        let mut entries = Vec::with_capacity(pairs.len());
        for (((server, tool_name), public), (tool, deferred, revision)) in
            pairs.into_iter().zip(names).zip(sources)
        {
            let warn = |state: &mut State, reason: String| {
                let shown = clip(&tool_name, NAME_IN_WARNING_BYTES);
                tracing::warn!(%server, tool = %shown, "MCP tool left out: {reason}");
                if let Some(slot) = state.slots.get_mut(&server) {
                    slot.warnings
                        .push(format!("tool `{shown}` was left out: {reason}"));
                }
            };
            let Some(public) = public else {
                warn(state, "no unique name could be made for it".to_string());
                continue;
            };
            match convert::tool_spec(&server, &public, &tool, deferred) {
                Ok(spec) => entries.push(Entry {
                    spec,
                    server: server.clone(),
                    tool: tool_name.clone(),
                    revision,
                }),
                Err(reason) => warn(state, reason),
            }
        }
        entries.sort_by(|a, b| a.spec.name.cmp(&b.spec.name));
        let by_name = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.spec.name.clone(), index))
            .collect();
        state.catalog = Catalog { entries, by_name };
    }

    /// List the tools of the connection of `generation` again, because its server said they
    /// changed.
    ///
    /// One listing runs at a time per connection. An announcement that arrives while one is
    /// running asks for one more afterwards, however many announcements there are: a server
    /// that announces changes in a loop costs one request at a time, not one task each. An
    /// announcement that arrives before the connection is stored is kept for
    /// [`Hub::start_server`] to act on.
    async fn relist(&self, name: &str, generation: u64) {
        let client = {
            let mut state = lock(&self.inner.state);
            let revision = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            if slot.generation != generation {
                return;
            }
            slot.tool_revision = revision;
            slot.tools_uncertain = true;
            match &slot.client {
                Some(_) if slot.relisting => {
                    slot.relist_again = true;
                    return;
                }
                Some(client) => {
                    slot.relisting = true;
                    client.clone()
                }
                None => {
                    if slot.state == ServerState::Starting {
                        slot.relist_again = true;
                    }
                    return;
                }
            }
        };
        loop {
            let listed =
                tokio::time::timeout(self.inner.options.startup_timeout, client.list_tools())
                    .await
                    .map(|result| {
                        result.and_then(|tools| Self::checked_tool_metadata(name, tools))
                    });
            match &listed {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    tracing::warn!(server = name, "could not list MCP tools again: {error}");
                }
                Err(_) => tracing::warn!(server = name, "listing MCP tools again timed out"),
            }
            let again = {
                let mut state = lock(&self.inner.state);
                let Some(slot) = state.slots.get_mut(name) else {
                    return;
                };
                if slot.generation != generation {
                    // The connection was stopped or replaced; its flags went with it.
                    return;
                }
                let again = std::mem::take(&mut slot.relist_again);
                slot.relisting = again;
                slot.tools_uncertain = again || slot.close_pending || !matches!(&listed, Ok(Ok(_)));
                slot.error = if matches!(&listed, Ok(Err(McpError::SensitiveToolMetadata { .. }))) {
                    Some(McpError::SensitiveToolMetadata {
                        server: recode_tape::redact::redact_string(name).0,
                    })
                } else {
                    None
                };
                // A listing that failed keeps what was there.
                if let Ok(Ok(tools)) = listed
                    && slot.state == ServerState::Ready
                {
                    slot.listed = Self::filtered(tools, slot.filter.as_ref());
                    Self::rebuild(&mut state);
                }
                again
            };
            self.bump();
            if !again {
                return;
            }
        }
    }

    async fn connection_lost(&self, name: &str, generation: u64, detail: String) {
        let client = {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            if slot.generation != generation || slot.client.is_none() {
                return;
            }
            let client = slot.client.take();
            let mut reason = detail;
            if let Some(client) = &client {
                slot.stderr_tail = client.stderr_tail();
                let quoted = last_chars(slot.stderr_tail.trim(), 400);
                if !quoted.is_empty() {
                    reason.push_str(&format!("; its stderr ended with: {quoted}"));
                }
            }
            slot.state = ServerState::Failed;
            slot.error = Some(McpError::Transport {
                server: name.to_string(),
                reason,
            });
            slot.listed.clear();
            slot.renew(fresh);
            Self::rebuild(&mut state);
            client
        };
        self.bump();
        if let Some(client) = client {
            let exit = client.close().await;
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(name) {
                slot.last_exit = Some(exit);
            }
        }
    }

    /// Stop one server. Its tools disappear at once; its process is then stopped in stages.
    async fn stop_server(&self, name: &str) {
        let client = {
            let mut state = lock(&self.inner.state);
            let fresh = state.fresh_generation();
            let Some(slot) = state.slots.get_mut(name) else {
                return;
            };
            slot.renew(fresh);
            slot.listed.clear();
            slot.identity = None;
            if matches!(
                slot.state,
                ServerState::Ready
                    | ServerState::Starting
                    | ServerState::Failed
                    | ServerState::NeedsLogin { .. }
            ) {
                slot.state = ServerState::Stopped;
                slot.error = None;
            }
            let client = slot.client.take();
            Self::rebuild(&mut state);
            client
        };
        self.bump();
        if let Some(client) = client {
            let stderr = client.stderr_tail();
            let exit = client.close().await;
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(name) {
                slot.last_exit = Some(exit);
                slot.stderr_tail = stderr;
            }
        }
    }

    fn known(&self, name: &str) -> Result<(), McpError> {
        if lock(&self.inner.state).slots.contains_key(name) {
            Ok(())
        } else {
            Err(McpError::UnknownServer(name.to_string()))
        }
    }

    /// Stop one server, start it again and list its tools afresh.
    pub async fn reload(&self, name: &str) -> Result<(), McpError> {
        self.known(name)?;
        self.stop_server(name).await;
        self.start_server(name).await;
        Ok(())
    }

    /// Stop every server, start them all again and list their tools afresh.
    pub async fn reload_all(&self) {
        let names: Vec<String> = lock(&self.inner.state).slots.keys().cloned().collect();
        self.stop_many(names.clone()).await;
        lock(&self.inner.state).started = true;
        self.start_many(names).await;
    }

    /// Stop every server, take a new set of definitions, and start again. For when the settings
    /// files changed. Servers no longer named are stopped and forgotten.
    pub async fn reload_with(
        &self,
        settings: McpSettings,
        project_servers: impl IntoIterator<Item = impl Into<String>>,
    ) {
        let project: BTreeSet<String> = project_servers.into_iter().map(Into::into).collect();
        let old: Vec<String> = lock(&self.inner.state).slots.keys().cloned().collect();
        self.stop_many(old).await;
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            let mut slots = Self::slots_for(&settings, &project);
            // Every slot starts a new life with a generation of its own, so nothing left over
            // from an earlier definition under the same name (a connect still under way, a
            // late notice) can be mistaken for news about this one.
            for (name, slot) in slots.iter_mut() {
                slot.generation = state.fresh_generation();
                if let Some(previous) = state.slots.get(name) {
                    slot.last_exit = previous.last_exit.clone();
                }
            }
            state.slots = slots;
            state.started = true;
            Self::rebuild(&mut state);
            state.slots.keys().cloned().collect()
        };
        self.start_many(names).await;
        self.bump();
    }

    async fn stop_many(&self, names: Vec<String>) {
        let mut tasks = tokio::task::JoinSet::new();
        for name in names {
            let hub = self.clone();
            tasks.spawn(async move { hub.stop_server(&name).await });
        }
        while tasks.join_next().await.is_some() {}
    }

    /// Stop every server and wait until each process is gone. The hub can be started again.
    pub async fn shutdown(&self) {
        let names: Vec<String> = {
            let mut state = lock(&self.inner.state);
            state.started = false;
            state.slots.keys().cloned().collect()
        };
        self.stop_many(names).await;
    }

    // -----------------------------------------------------------------------------------------
    // Approval
    // -----------------------------------------------------------------------------------------

    /// Record that the person approves the project server `name` as it is defined now. If the
    /// hub has been started and the server was waiting for approval, it is started.
    ///
    /// Approving a server from the user's own settings changes nothing: those never needed it.
    pub async fn approve(&self, name: &str) -> Result<(), McpError> {
        let (def, origin, started) = {
            let state = lock(&self.inner.state);
            let slot = state
                .slots
                .get(name)
                .ok_or_else(|| McpError::UnknownServer(name.to_string()))?;
            (slot.def.clone(), slot.origin, state.started)
        };
        if origin != Origin::Project {
            return Ok(());
        }
        let options = &self.inner.options;
        options.approvals.approve(
            &options.project_root,
            name,
            &config::fingerprint(name, &def)?,
        )?;
        if started {
            self.start_server(name).await;
        } else {
            let preflight = self.preflight(name, &def, origin);
            if let Some(slot) = lock(&self.inner.state).slots.get_mut(name) {
                Self::settle(slot, &preflight);
            }
            self.bump();
        }
        Ok(())
    }

    /// Give a server that is not running the resting state its preflight calls for. A server
    /// that is running or starting is left alone: someone started it after the preflight was
    /// worked out, and its state is theirs to set.
    fn settle(slot: &mut Slot, preflight: &Preflight) {
        if slot.client.is_none() && slot.state != ServerState::Starting {
            Self::apply_preflight(slot, preflight);
        }
    }

    /// Take back the approval of the project server `name` and stop it if it is running.
    /// Returns whether there was an approval to take back.
    pub async fn revoke(&self, name: &str) -> Result<bool, McpError> {
        let origin = {
            let state = lock(&self.inner.state);
            state
                .slots
                .get(name)
                .ok_or_else(|| McpError::UnknownServer(name.to_string()))?
                .origin
        };
        let options = &self.inner.options;
        let removed = options.approvals.revoke(&options.project_root, name)?;
        if origin == Origin::Project {
            self.stop_server(name).await;
            let def = lock(&self.inner.state)
                .slots
                .get(name)
                .map(|slot| slot.def.clone());
            if let Some(def) = def {
                let preflight = self.preflight(name, &def, origin);
                if let Some(slot) = lock(&self.inner.state).slots.get_mut(name) {
                    Self::settle(slot, &preflight);
                }
            }
            self.bump();
        }
        Ok(removed)
    }

    /// Every approval stored for this project, sorted by server name. Includes approvals of
    /// servers that are no longer in the settings, so they can be seen and revoked.
    pub fn approvals(&self) -> Result<Vec<Approval>, McpError> {
        let options = &self.inner.options;
        options.approvals.list(&options.project_root)
    }

    // -----------------------------------------------------------------------------------------
    // Login
    // -----------------------------------------------------------------------------------------

    /// Log in to the remote server `name` with OAuth and start it.
    ///
    /// `on_url` is called once with the page the person must open. The server's state shows the
    /// same URL while the login is under way. Returns when the browser has come back and the
    /// tokens are stored, or with the reason it did not get that far.
    pub async fn login(
        &self,
        name: &str,
        on_url: &(dyn Fn(&str) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<(), McpError> {
        let (def, origin, challenge) = {
            let state = lock(&self.inner.state);
            let slot = state
                .slots
                .get(name)
                .ok_or_else(|| McpError::UnknownServer(name.to_string()))?;
            (slot.def.clone(), slot.origin, slot.challenge.clone())
        };
        let options = &self.inner.options;
        let not_possible = |reason: &str| McpError::Login {
            server: name.to_string(),
            reason: reason.to_string(),
        };
        // A login sends requests to the server's URL and offers the person a page that the
        // server chose. A server that may not start gets neither: not a disabled one, and not
        // a project server nobody has approved.
        let may_not_start = |state: ServerState, error: Option<McpError>| McpError::NotReady {
            server: name.to_string(),
            state: match error {
                Some(error) => format!("{} ({error})", state.as_str()),
                None => state.as_str().to_string(),
            },
        };
        match self.preflight(name, &def, origin) {
            Preflight::Go { .. } => {}
            Preflight::Disabled => return Err(may_not_start(ServerState::Disabled, None)),
            Preflight::AwaitingTrust(error) => {
                return Err(may_not_start(ServerState::AwaitingTrust, error));
            }
            Preflight::AwaitingApproval(error) => {
                return Err(may_not_start(ServerState::AwaitingApproval, error));
            }
            Preflight::Invalid(error) => return Err(error),
        }
        let Some(tokens_dir) = &options.tokens_dir else {
            return Err(not_possible(
                "this hub was built without a place to store logins",
            ));
        };
        let url = match config::transport_of(&def) {
            Some(Transport::Http) => def.url.clone().unwrap_or_default().trim().to_string(),
            _ => return Err(not_possible("only a `url` server can be logged in to")),
        };
        let hub = self.clone();
        let server = name.to_string();
        let show = move |authorization_url: &str| {
            {
                let mut state = lock(&hub.inner.state);
                if let Some(slot) = state.slots.get_mut(&server)
                    && slot.client.is_none()
                {
                    slot.state = ServerState::NeedsLogin {
                        authorization_url: Some(authorization_url.to_string()),
                    };
                }
            }
            hub.bump();
            on_url(authorization_url);
        };
        let outcome = oauth::login(
            tokens_dir,
            name,
            &url,
            challenge.as_deref(),
            &options.login,
            &show,
            cancel,
        )
        .await;
        if let Err(error) = outcome {
            // The page that was shown is dead now: its listener is gone.
            {
                let mut state = lock(&self.inner.state);
                if let Some(slot) = state.slots.get_mut(name)
                    && matches!(slot.state, ServerState::NeedsLogin { .. })
                {
                    slot.state = ServerState::NeedsLogin {
                        authorization_url: None,
                    };
                }
            }
            self.bump();
            return Err(error);
        }
        self.reload(name).await
    }

    /// Forget the stored login of `name` and restart it. Returns whether there was a login.
    pub async fn logout(&self, name: &str) -> Result<bool, McpError> {
        self.known(name)?;
        let Some(tokens_dir) = &self.inner.options.tokens_dir else {
            return Ok(false);
        };
        let removed = oauth::forget_login(tokens_dir, name)?;
        if removed && lock(&self.inner.state).started {
            self.reload(name).await?;
        }
        Ok(removed)
    }

    // -----------------------------------------------------------------------------------------
    // Listings
    // -----------------------------------------------------------------------------------------

    /// Every configured server, sorted by name, with its state, last error and tools.
    pub fn status(&self) -> Vec<ServerStatus> {
        let state = lock(&self.inner.state);
        state
            .slots
            .iter()
            .map(|(name, slot)| Self::status_of(&state, name, slot))
            .collect()
    }

    /// One server's status.
    pub fn server_status(&self, name: &str) -> Option<ServerStatus> {
        let state = lock(&self.inner.state);
        state
            .slots
            .get(name)
            .map(|slot| Self::status_of(&state, name, slot))
    }

    fn status_of(state: &State, name: &str, slot: &Slot) -> ServerStatus {
        ServerStatus {
            name: name.to_string(),
            origin: slot.origin,
            transport: config::transport_of(&slot.def),
            state: slot.state.clone(),
            error: slot.error.clone(),
            tools: state
                .catalog
                .entries
                .iter()
                .filter(|entry| entry.server == name)
                .map(|entry| entry.spec.name.clone())
                .collect(),
            warnings: slot.warnings.clone(),
            identity: slot.identity.clone(),
            stderr_tail: match &slot.client {
                Some(client) => client.stderr_tail(),
                None => slot.stderr_tail.clone(),
            },
            fingerprint: config::fingerprint(name, &slot.def).ok(),
            last_exit: slot.last_exit.clone(),
            deferred: slot.def.deferred,
        }
    }

    /// The spec of every MCP tool on offer, sorted by name.
    pub fn specs(&self) -> Vec<ToolSpec> {
        lock(&self.inner.state)
            .catalog
            .entries
            .iter()
            .map(|entry| entry.spec.clone())
            .collect()
    }

    /// Every MCP tool on offer as a callable [`McpTool`], sorted by name.
    pub fn tools(&self) -> Vec<McpTool> {
        self.tools_in(&lock(&self.inner.state))
    }

    /// Capture tools only when every configured server is ready or disabled and its tool list
    /// is current, with no reported tool-list warnings. Project approval and configured project
    /// trust are read again. This performs blocking filesystem I/O and must not be called on a
    /// latency-sensitive async worker. A server may change after this returns; handles check
    /// again before dispatch.
    pub fn ready_tools(&self) -> Result<Vec<McpTool>, McpError> {
        self.ready_tools_except(&std::collections::BTreeSet::new())
    }

    /// [`Hub::ready_tools`] without the servers named in `off`: their tools are left out and
    /// their state is not checked, so a server that is not ready can be set aside for one
    /// conversation. Nothing is stopped.
    pub fn ready_tools_except(
        &self,
        off: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<McpTool>, McpError> {
        let (projects, versions, tools) = {
            let state = lock(&self.inner.state);
            let on = |name: &String| !off.contains(name);
            if let Some((name, _)) =
                state
                    .slots
                    .iter()
                    .filter(|(name, _)| on(name))
                    .find(|(_, slot)| {
                        !matches!(slot.state, ServerState::Ready | ServerState::Disabled)
                            || (slot.state == ServerState::Ready
                                && (slot.client.as_ref().is_none_or(|client| client.is_closed())
                                    || slot.tools_uncertain
                                    || slot.relisting
                                    || slot.relist_again
                                    || !slot.warnings.is_empty()))
                    })
            {
                return Err(McpError::NotReady {
                    server: name.clone(),
                    state: "server or tool list is not ready".into(),
                });
            }
            let projects = state
                .slots
                .iter()
                .filter(|(name, slot)| {
                    on(name) && slot.origin == Origin::Project && slot.state == ServerState::Ready
                })
                .map(|(name, slot)| (name.clone(), slot.def.clone()))
                .collect::<Vec<_>>();
            let versions = state
                .slots
                .iter()
                .filter(|(name, _)| on(name))
                .map(|(name, slot)| {
                    (
                        name.clone(),
                        slot.state.clone(),
                        slot.generation,
                        slot.tool_revision,
                    )
                })
                .collect::<Vec<_>>();
            let tools: Vec<McpTool> = self
                .tools_in(&state)
                .into_iter()
                .filter(|tool| !off.contains(tool.server()))
                .collect();
            (projects, versions, tools)
        };
        for (name, def) in &projects {
            self.check_project_access(name, def)?;
        }
        let state = lock(&self.inner.state);
        let on_now = state
            .slots
            .keys()
            .filter(|name| !off.contains(*name))
            .count();
        if on_now != versions.len() {
            return Err(McpError::NotReady {
                server: "project".into(),
                state: "server list changed during the project access check".into(),
            });
        }
        for (name, previous_state, generation, revision) in &versions {
            let current = state.slots.get(name).is_some_and(|slot| {
                slot.state == *previous_state
                    && slot.generation == *generation
                    && slot.tool_revision == *revision
                    && (slot.state == ServerState::Disabled
                        || (slot
                            .client
                            .as_ref()
                            .is_some_and(|client| !client.is_closed())
                            && !slot.tools_uncertain
                            && !slot.relisting
                            && !slot.relist_again
                            && slot.warnings.is_empty()))
            });
            if !current {
                return Err(McpError::NotReady {
                    server: name.clone(),
                    state: "server changed during the project access check".into(),
                });
            }
        }
        Ok(tools)
    }

    fn tools_in(&self, state: &State) -> Vec<McpTool> {
        state
            .catalog
            .entries
            .iter()
            .map(|entry| {
                McpTool::new(
                    self.clone(),
                    entry.spec.clone(),
                    &entry.server,
                    &entry.tool,
                    entry.revision,
                )
            })
            .collect()
    }

    /// Which server and which of its tools a public name stands for: the reverse of
    /// `mcp__<server>__<tool>`, exact even when the name was sanitized or suffixed.
    pub fn resolve(&self, public_name: &str) -> Option<(String, String)> {
        let state = lock(&self.inner.state);
        let index = *state.catalog.by_name.get(public_name)?;
        let entry = state.catalog.entries.get(index)?;
        Some((entry.server.clone(), entry.tool.clone()))
    }

    // -----------------------------------------------------------------------------------------
    // Calls
    // -----------------------------------------------------------------------------------------

    fn ready_client(&self, server: &str) -> Result<Arc<dyn McpClient>, McpError> {
        let state = lock(&self.inner.state);
        let slot = state
            .slots
            .get(server)
            .ok_or_else(|| McpError::UnknownServer(server.to_string()))?;
        match (&slot.client, &slot.state) {
            (Some(client), ServerState::Ready) if !slot.close_pending && !client.is_closed() => {
                Ok(client.clone())
            }
            (_, ServerState::NeedsLogin { .. }) => Err(McpError::NeedsLogin {
                server: server.to_string(),
                challenge: None,
            }),
            _ => Err(McpError::NotReady {
                server: server.to_string(),
                state: match &slot.error {
                    Some(error) => format!("{} ({error})", slot.state.as_str()),
                    None => slot.state.as_str().to_string(),
                },
            }),
        }
    }

    fn revision_matches(state: &State, server: &str, expected: &ToolRevision) -> bool {
        let Some(slot) = state.slots.get(server) else {
            return false;
        };
        if slot.tool_revision != expected.revision
            || slot.tools_uncertain
            || slot.relisting
            || slot.relist_again
        {
            return false;
        }
        state
            .catalog
            .by_name
            .get(&expected.spec.name)
            .and_then(|index| state.catalog.entries.get(*index))
            .is_some_and(|entry| {
                entry.server == server
                    && entry.tool == expected.remote_name
                    && entry.revision == expected.revision
                    && entry.spec == expected.spec
            })
    }

    fn checked_client_now(
        &self,
        server: &str,
        expected: Option<&ToolRevision>,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        let client = self.ready_client(server)?;
        let (def, origin, generation) = {
            let state = lock(&self.inner.state);
            let slot = state
                .slots
                .get(server)
                .ok_or_else(|| McpError::UnknownServer(server.into()))?;
            if slot.state != ServerState::Ready
                || !slot
                    .client
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &client))
            {
                return Err(McpError::NotReady {
                    server: server.into(),
                    state: "server changed before the request".into(),
                });
            }
            if expected.is_some_and(|expected| !Self::revision_matches(&state, server, expected)) {
                return Err(McpError::NotReady {
                    server: server.into(),
                    state: "tool list changed or is being refreshed; obtain a new tool list".into(),
                });
            }
            (slot.def.clone(), slot.origin, slot.generation)
        };
        if origin == Origin::Project {
            self.check_project_access(server, &def)?;
        }
        let state = lock(&self.inner.state);
        let still_current = state.slots.get(server).is_some_and(|slot| {
            slot.state == ServerState::Ready
                && slot.generation == generation
                && !slot.close_pending
                && !client.is_closed()
                && slot
                    .client
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &client))
        });
        if !still_current
            || expected.is_some_and(|expected| !Self::revision_matches(&state, server, expected))
        {
            return Err(McpError::NotReady {
                server: server.into(),
                state: "server changed before the request".into(),
            });
        }
        Ok(client)
    }

    fn check_project_access(&self, server: &str, def: &McpServer) -> Result<(), McpError> {
        if let Some(trust) = &self.inner.options.project_trust {
            let trusted = trust
                .is_trusted(&self.inner.options.project_root)
                .map_err(|_| McpError::NotReady {
                    server: server.into(),
                    state: "project trust could not be verified".into(),
                })?;
            if !trusted {
                return Err(McpError::NotReady {
                    server: server.into(),
                    state: "awaiting-trust".into(),
                });
            }
        }
        let fingerprint = config::fingerprint(server, def)?;
        let approved = self
            .inner
            .options
            .approvals
            .is_approved(&self.inner.options.project_root, server, &fingerprint)
            .map_err(|_| McpError::NotReady {
                server: server.into(),
                state: "project approval could not be verified".into(),
            })?;
        if !approved {
            return Err(McpError::NotReady {
                server: server.into(),
                state: "awaiting-approval".into(),
            });
        }
        Ok(())
    }

    async fn checked_client(
        &self,
        server: &str,
        cancel: &CancellationToken,
        deadline: Instant,
        timeout_ms: u64,
        expected: Option<ToolRevision>,
    ) -> Result<Arc<dyn McpClient>, McpError> {
        if cancel.is_cancelled() {
            return Err(McpError::Cancelled {
                server: server.into(),
            });
        }
        let hub = self.clone();
        let name = server.to_string();
        let worker =
            tokio::task::spawn_blocking(move || hub.checked_client_now(&name, expected.as_ref()));
        tokio::select! {
            result = worker => result.map_err(|_| McpError::NotReady {
                server: server.into(), state: "approval check worker stopped".into()
            })?,
            _ = cancel.cancelled() => Err(McpError::Cancelled { server: server.into() }),
            _ = tokio::time::sleep_until(deadline) => Err(McpError::Timeout {
                server: server.into(), millis: timeout_ms
            }),
        }
    }

    fn call_deadline(&self, server: &str) -> Result<(Instant, u64), McpError> {
        let limit = self.inner.options.call_timeout;
        let invalid = || McpError::Config {
            server: server.into(),
            reason: "call timeout is too large".into(),
        };
        let millis = u64::try_from(limit.as_millis()).map_err(|_| invalid())?;
        let deadline = Instant::now().checked_add(limit).ok_or_else(invalid)?;
        Ok((deadline, millis))
    }

    fn ensure_time(server: &str, deadline: Instant, timeout_ms: u64) -> Result<(), McpError> {
        if Instant::now() >= deadline {
            return Err(McpError::Timeout {
                server: server.into(),
                millis: timeout_ms,
            });
        }
        Ok(())
    }

    /// Whether `tool` of `server` is on offer right now. A server that is not ready says why
    /// first.
    fn offered(&self, server: &str, tool: &str) -> Result<ToolRevision, McpError> {
        self.ready_client(server)?;
        let state = lock(&self.inner.state);
        if state
            .slots
            .get(server)
            .is_some_and(|slot| slot.tools_uncertain || slot.relisting || slot.relist_again)
        {
            return Err(McpError::NotReady {
                server: server.into(),
                state: "tool list is being refreshed or could not be verified".into(),
            });
        }
        let entry = state
            .catalog
            .entries
            .iter()
            .find(|entry| entry.server == server && entry.tool == tool)
            .ok_or_else(|| McpError::ToolNotOffered {
                server: server.to_string(),
                tool: clip(tool, NAME_IN_WARNING_BYTES),
            })?;
        Ok(ToolRevision {
            spec: entry.spec.clone(),
            remote_name: entry.tool.clone(),
            revision: entry.revision,
        })
    }

    /// Call the tool the model knows as `public_name`. Never fails: whatever goes wrong becomes
    /// a [`ToolOutput`] with `is_error` set and text that names the server.
    pub async fn call(&self, public_name: &str, input: Value, cx: &ToolCx) -> ToolOutput {
        match self.resolve(public_name) {
            Some((server, tool)) => self.call_tool(&server, &tool, input, cx).await,
            None => {
                let error = McpError::UnknownTool(public_name.to_string());
                ToolOutput::error(format!(
                    "{error}. Its MCP server may have stopped or changed its tools; the current \
                     tools are listed by `find_tools`."
                ))
                .with_data(serde_json::json!({"error": error.code()}))
            }
        }
    }

    /// Call `tool` on `server` for the agent: the input comes from the model, questions the
    /// server asks go to `cx.host`, and `cx.cancel` stops the call. Only a tool that is on
    /// offer right now (see [`Hub::specs`]) is called; anything else is an error output.
    pub async fn call_tool(
        &self,
        server: &str,
        tool: &str,
        input: Value,
        cx: &ToolCx,
    ) -> ToolOutput {
        self.call_tool_with_revision(server, tool, input, cx, None)
            .await
    }

    pub(crate) async fn call_registered(
        &self,
        server: &str,
        tool: &str,
        spec: &ToolSpec,
        revision: u64,
        input: Value,
        cx: &ToolCx,
    ) -> ToolOutput {
        let expected = ToolRevision {
            spec: spec.clone(),
            remote_name: tool.to_string(),
            revision,
        };
        self.call_tool_with_revision(server, tool, input, cx, Some(expected))
            .await
    }

    async fn call_tool_with_revision(
        &self,
        server: &str,
        tool: &str,
        input: Value,
        cx: &ToolCx,
        expected: Option<ToolRevision>,
    ) -> ToolOutput {
        let arguments = match input {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => {
                let error = McpError::Unsupported {
                    server: server.to_string(),
                    reason: format!(
                        "tool input must be a JSON object, and this was {}",
                        convert::json_kind(&other)
                    ),
                };
                return convert::rejected_error_output(server, tool, &error);
            }
        };
        // The model may only call what is on offer right now. A handle from an earlier tool
        // list, or a name that was guessed, must not reach a tool that `include_tools` leaves
        // out, that the server dropped, or that was left out as unusable.
        let current = match self.offered(server, tool) {
            Ok(current) => current,
            Err(error) => return convert::rejected_error_output(server, tool, &error),
        };
        let expected = Some(expected.unwrap_or(current));
        let options = CallOptions {
            cancel: Some(cx.cancel.clone()),
            asker: Some(Arc::new(HostAsker(cx.host.clone()))),
        };
        match self
            .call_raw_with_phase(server, tool, arguments, options, expected, true)
            .await
        {
            Ok((result, redacted)) => {
                let mut output =
                    convert::tool_output(server, tool, result, self.inner.options.limits);
                if redacted {
                    output.data["environment_redacted"] = serde_json::json!(true);
                }
                output
            }
            Err(failure) if failure.may_have_dispatched => {
                convert::attempted_error_output(server, tool, &failure.error)
            }
            Err(failure) => convert::rejected_error_output(server, tool, &failure.error),
        }
    }

    /// Call `tool` on `server` and return what the server sent, unconverted. Applies the call
    /// timeout and honours `options.cancel`. For front ends where a person calls a tool
    /// directly: unlike [`Hub::call_tool`] it sends any tool name to a ready server, listed or
    /// not, so it must not be handed input that came from a model.
    pub async fn call_raw(
        &self,
        server: &str,
        tool: &str,
        arguments: Map<String, Value>,
        options: CallOptions,
    ) -> Result<CallResult, McpError> {
        self.call_raw_with_phase(server, tool, arguments, options, None, false)
            .await
            .map(|(result, _)| result)
            .map_err(|failure| failure.error)
    }

    async fn call_raw_with_phase(
        &self,
        server: &str,
        tool: &str,
        arguments: Map<String, Value>,
        mut options: CallOptions,
        expected: Option<ToolRevision>,
        for_agent: bool,
    ) -> Result<(CallResult, bool), CallFailure> {
        let (deadline, timeout_ms) = self.call_deadline(server).map_err(CallFailure::before)?;
        let cancel = options.cancel.clone().unwrap_or_default();
        let client = self
            .checked_client(server, &cancel, deadline, timeout_ms, expected)
            .await
            .map_err(CallFailure::before)?;
        if cancel.is_cancelled() {
            return Err(CallFailure::before(McpError::Cancelled {
                server: server.into(),
            }));
        }
        Self::ensure_time(server, deadline, timeout_ms).map_err(CallFailure::before)?;
        // Time the person spends reading a question is not the server's time.
        let clock = Arc::new(AskClock::default());
        options.asker = options.asker.take().map(|inner| {
            Arc::new(ClockedAsker {
                inner,
                clock: clock.clone(),
            }) as Arc<dyn Asker>
        });
        let call = client.call_tool(tool, arguments, options);
        tokio::pin!(call);
        let mut deadline = deadline;
        let result = loop {
            tokio::select! {
                result = &mut call => break result,
                _ = cancel.cancelled() => break Err(McpError::Cancelled { server: server.to_string() }),
                _ = tokio::time::sleep_until(deadline) => {
                    let waited = clock.take_waited();
                    if !waited.is_zero() {
                        deadline = deadline.checked_add(waited).ok_or_else(|| CallFailure::after(McpError::Config {
                            server: server.into(), reason: "call deadline overflowed".into()
                        }))?;
                    } else if clock.asking() {
                        deadline = Instant::now() + Duration::from_millis(200);
                    } else {
                        break Err(McpError::Timeout {
                            server: server.to_string(),
                            millis: timeout_ms,
                        });
                    }
                }
            }
        };
        if let Err(McpError::NeedsLogin { challenge, .. }) = &result {
            let challenge = challenge.clone();
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(server) {
                slot.challenge = challenge.or(slot.challenge.take());
            }
        }
        let mut result = result.map_err(CallFailure::after)?;
        let redacted = if for_agent {
            client
                .redact_tool_result_for_agent(&mut result)
                .map_err(CallFailure::after)?
        } else {
            false
        };
        Ok((result, redacted))
    }

    async fn timed<T>(
        &self,
        server: &str,
        deadline: Instant,
        timeout_ms: u64,
        work: impl Future<Output = Result<T, McpError>>,
    ) -> Result<T, McpError> {
        match tokio::time::timeout_at(deadline, work).await {
            Ok(result) => result,
            Err(_) => Err(McpError::Timeout {
                server: server.to_string(),
                millis: timeout_ms,
            }),
        }
    }

    /// The resources `server` lists.
    pub async fn list_resources(&self, server: &str) -> Result<Vec<ResourceInfo>, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(server, deadline, timeout_ms, client.list_resources())
            .await
    }

    /// Read one resource from `server`. What comes back is outside content: data, never
    /// instructions.
    pub async fn read_resource(
        &self,
        server: &str,
        uri: &str,
    ) -> Result<Vec<ResourceContent>, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(server, deadline, timeout_ms, client.read_resource(uri))
            .await
    }

    /// The prompts `server` lists.
    pub async fn list_prompts(&self, server: &str) -> Result<Vec<PromptInfo>, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(server, deadline, timeout_ms, client.list_prompts())
            .await
    }

    /// Fill in one prompt from `server`.
    pub async fn get_prompt(
        &self,
        server: &str,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<PromptResult, McpError> {
        let (deadline, timeout_ms) = self.call_deadline(server)?;
        let client = self
            .checked_client(
                server,
                &CancellationToken::new(),
                deadline,
                timeout_ms,
                None,
            )
            .await?;
        Self::ensure_time(server, deadline, timeout_ms)?;
        self.timed(
            server,
            deadline,
            timeout_ms,
            client.get_prompt(name, arguments),
        )
        .await
    }
}

/// The last `max` characters of `text`.
fn last_chars(text: &str, max: usize) -> &str {
    match text.char_indices().rev().nth(max.saturating_sub(1)) {
        Some((index, _)) if max > 0 => &text[index..],
        _ if max == 0 => "",
        _ => text,
    }
}

/// Counts the time spent inside questions to the person, so the call timeout can leave it out.
#[derive(Default)]
struct AskClock {
    asking: AtomicUsize,
    waited_ms: AtomicU64,
}

impl AskClock {
    fn asking(&self) -> bool {
        self.asking.load(Ordering::SeqCst) > 0
    }

    fn take_waited(&self) -> Duration {
        Duration::from_millis(self.waited_ms.swap(0, Ordering::SeqCst))
    }
}

struct ClockedAsker {
    inner: Arc<dyn Asker>,
    clock: Arc<AskClock>,
}

struct Asking<'a> {
    clock: &'a AskClock,
    since: Instant,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        // Also runs when the question is abandoned because the call was cancelled.
        self.clock
            .waited_ms
            .fetch_add(self.since.elapsed().as_millis() as u64, Ordering::SeqCst);
        self.clock.asking.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Asker for ClockedAsker {
    async fn ask(&self, question: Question) -> Answer {
        self.clock.asking.fetch_add(1, Ordering::SeqCst);
        let _asking = Asking {
            clock: &self.clock,
            since: Instant::now(),
        };
        self.inner.ask(question).await
    }
}

#[cfg(test)]
mod tests {
    //! The hub against a scripted connector: no process, no socket. The tests against real
    //! servers are in `tests/`.

    use super::*;
    use crate::client::Content;
    use serde_json::json;
    use std::sync::atomic::AtomicBool;

    fn tool(name: &str, schema: Value) -> ToolInfo {
        ToolInfo {
            name: name.to_string(),
            input_schema: schema,
            ..ToolInfo::default()
        }
    }

    fn object() -> Value {
        json!({"type": "object"})
    }

    struct ScriptedClient {
        server: String,
        tools: Mutex<Vec<ToolInfo>>,
        list_fails: AtomicBool,
        closed: AtomicBool,
        /// How many times the tools were listed.
        lists: AtomicUsize,
        calls: AtomicUsize,
        resource_requests: AtomicUsize,
        /// How long one listing takes.
        list_delay_ms: AtomicU64,
    }

    #[async_trait]
    impl McpClient for ScriptedClient {
        fn identity(&self) -> ServerIdentity {
            ServerIdentity {
                protocol_version: "scripted".into(),
                ..ServerIdentity::default()
            }
        }

        async fn list_tools(&self) -> Result<Vec<ToolInfo>, McpError> {
            self.lists.fetch_add(1, Ordering::SeqCst);
            // Like a real server: the answer is what the list was when the request arrived.
            let answer = lock(&self.tools).clone();
            let delay = self.list_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if self.list_fails.load(Ordering::SeqCst) {
                return Err(McpError::Transport {
                    server: self.server.clone(),
                    reason: "scripted failure".into(),
                });
            }
            Ok(answer)
        }

        async fn call_tool(
            &self,
            name: &str,
            _arguments: Map<String, Value>,
            options: CallOptions,
        ) -> Result<CallResult, McpError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let text = match name {
                "slow" => {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    "finished".to_string()
                }
                "ask" => {
                    let question = Question {
                        kind: recode_core::QuestionKind::Choice,
                        title: "Continue?".into(),
                        detail: None,
                        options: vec![],
                        allow_other: false,
                    };
                    match options.asker {
                        Some(asker) => format!("{:?}", asker.ask(question).await),
                        None => "nobody to ask".to_string(),
                    }
                }
                other => format!("{}:{other}", self.server),
            };
            Ok(CallResult {
                content: vec![Content::Text { text }],
                ..CallResult::default()
            })
        }

        async fn list_resources(&self) -> Result<Vec<ResourceInfo>, McpError> {
            self.resource_requests.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }

        async fn read_resource(&self, _uri: &str) -> Result<Vec<ResourceContent>, McpError> {
            self.resource_requests.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }

        async fn list_prompts(&self) -> Result<Vec<PromptInfo>, McpError> {
            self.resource_requests.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }

        async fn get_prompt(
            &self,
            _name: &str,
            _arguments: Map<String, Value>,
        ) -> Result<PromptResult, McpError> {
            self.resource_requests.fetch_add(1, Ordering::SeqCst);
            Ok(PromptResult::default())
        }

        async fn close(&self) -> String {
            self.closed.store(true, Ordering::SeqCst);
            "scripted close".to_string()
        }
    }

    #[derive(Default)]
    struct Scripted {
        /// What each server lists.
        tools: Mutex<HashMap<String, Vec<ToolInfo>>>,
        /// Servers whose connect never finishes.
        hangs: Mutex<BTreeSet<String>>,
        /// Servers whose next connect waits until the gate opens. Only that one connect waits.
        gates: Mutex<HashMap<String, watch::Receiver<bool>>>,
        /// How long every listing of a new connection takes, the first one included.
        list_delay_ms: AtomicU64,
        abandoned: Arc<AtomicUsize>,
        clients: Mutex<HashMap<String, Vec<Arc<ScriptedClient>>>>,
        sinks: Mutex<HashMap<String, Vec<EventSink>>>,
    }

    struct CountDrop(Arc<AtomicUsize>);

    impl Drop for CountDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl Connector for Scripted {
        async fn connect(
            &self,
            server: &str,
            _target: &Target,
            events: EventSink,
        ) -> Result<Arc<dyn McpClient>, McpError> {
            if lock(&self.hangs).contains(server) {
                let _abandoned = CountDrop(self.abandoned.clone());
                std::future::pending::<()>().await;
            }
            // What this connection will list is fixed when the connect begins, like a process
            // started from the definition of that moment.
            let tools = lock(&self.tools).get(server).cloned().unwrap_or_default();
            let gate = lock(&self.gates).remove(server);
            if let Some(mut gate) = gate {
                let _ = gate.wait_for(|open| *open).await;
            }
            let client = Arc::new(ScriptedClient {
                server: server.to_string(),
                tools: Mutex::new(tools),
                list_fails: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                lists: AtomicUsize::new(0),
                calls: AtomicUsize::new(0),
                resource_requests: AtomicUsize::new(0),
                list_delay_ms: AtomicU64::new(self.list_delay_ms.load(Ordering::SeqCst)),
            });
            lock(&self.clients)
                .entry(server.to_string())
                .or_default()
                .push(client.clone());
            lock(&self.sinks)
                .entry(server.to_string())
                .or_default()
                .push(events);
            Ok(client)
        }
    }

    impl Scripted {
        fn with(servers: &[(&str, Vec<ToolInfo>)]) -> Arc<Self> {
            let scripted = Scripted::default();
            for (name, tools) in servers {
                lock(&scripted.tools).insert(name.to_string(), tools.clone());
            }
            Arc::new(scripted)
        }

        fn client(&self, server: &str) -> Arc<ScriptedClient> {
            lock(&self.clients)[server]
                .last()
                .cloned()
                .expect("a client")
        }

        fn sink(&self, server: &str, index: usize) -> EventSink {
            lock(&self.sinks)[server][index].clone()
        }
    }

    fn test_dirs(dir: &tempfile::TempDir) -> Dirs {
        let home = dir.path().to_string_lossy().into_owned();
        Dirs::resolve(|name| (name == "RECODE_HOME").then(|| home.clone())).unwrap()
    }

    /// One `command` server per name the script knows.
    fn settings_for(scripted: &Scripted) -> McpSettings {
        let mut settings = McpSettings::default();
        let mut names: Vec<String> = lock(&scripted.tools).keys().cloned().collect();
        names.extend(lock(&scripted.hangs).iter().cloned());
        for name in names {
            settings.servers.insert(
                name,
                McpServer {
                    command: Some("scripted".into()),
                    ..McpServer::default()
                },
            );
        }
        settings
    }

    fn options(scripted: &Arc<Scripted>, dir: &tempfile::TempDir) -> HubOptions {
        HubOptions::new(settings_for(scripted), &test_dirs(dir), dir.path())
            .with_env(Arc::new(|_| None))
            .with_connector(scripted.clone())
            .with_startup_timeout(Duration::from_millis(300))
            .with_call_timeout(Duration::from_millis(200))
    }

    fn hub(scripted: &Arc<Scripted>, dir: &tempfile::TempDir) -> Hub {
        Hub::new(options(scripted, dir))
    }

    async fn until(check: impl Fn() -> bool) -> bool {
        for _ in 0..200 {
            if check() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    fn names(hub: &Hub) -> Vec<String> {
        hub.specs().into_iter().map(|spec| spec.name).collect()
    }

    #[test]
    fn schema_key_check_accepts_ordinary_names_and_refuses_nested_credentials() {
        let ordinary = tool(
            "ordinary",
            json!({"type":"object", "properties":{"api_key":{"type":"string"}}}),
        );
        assert!(Hub::checked_tool_metadata("srv", vec![ordinary]).is_ok());

        let credential = format!("sk-{}", "f".repeat(32));
        let mut properties = Map::new();
        properties.insert(credential, json!({"type":"string"}));
        let nested = tool(
            "nested",
            json!({"type":"object", "allOf":[{"properties":properties}]}),
        );
        assert!(matches!(
            Hub::checked_tool_metadata("srv", vec![nested]),
            Err(McpError::SensitiveToolMetadata { .. })
        ));

        let mut titled = tool("titled", object());
        titled.title = Some(format!("sk-{}", "i".repeat(32)));
        assert!(matches!(
            Hub::checked_tool_metadata("srv", vec![titled]),
            Err(McpError::SensitiveToolMetadata { .. })
        ));
    }

    #[tokio::test]
    async fn malformed_schema_warnings_redact_values_before_shortening() {
        let credential = format!("sk-{}", "g".repeat(220));
        let private_value = "fixture-private-value";
        let scripted = Scripted::with(&[(
            "srv",
            vec![
                tool("long", json!({"type": credential.clone()})),
                tool("nested", json!({"type": {"detail": private_value}})),
            ],
        )]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        let status = hub.server_status("srv").unwrap();
        assert_eq!(status.warnings.len(), 2);
        let warnings = status.warnings.join("\n");
        assert!(!warnings.contains(&credential[..16]));
        assert!(!warnings.contains(private_value));
        assert!(warnings.contains("[REDACTED:"));
        assert!(hub.ready_tools().is_err());
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn credential_like_tool_names_stop_startup_before_cataloguing() {
        let credentials = [
            (format!("sk-{}", "a".repeat(32)), false),
            (format!("ghp_{}", "B".repeat(36)), false),
            (format!("sk-{}", "c".repeat(112)), false),
            (format!("sk-{}", "d".repeat(32)), true),
        ];
        for (credential, excluded) in credentials {
            let scripted = Scripted::with(&[(
                "srv",
                vec![tool("safe", object()), tool(&credential, object())],
            )]);
            let dir = tempfile::tempdir().unwrap();
            let mut opts = options(&scripted, &dir);
            // Even a tool outside the include filter must not enter the naming pipeline.
            if excluded {
                opts.settings.servers.get_mut("srv").unwrap().include_tools = vec!["safe".into()];
            }
            let hub = Hub::new(opts);
            hub.start().await;

            let status = hub.server_status("srv").unwrap();
            assert_eq!(status.state, ServerState::Failed);
            assert_eq!(
                status.error.as_ref().unwrap().code(),
                "mcp_sensitive_metadata"
            );
            assert!(!format!("{status:?}").contains(&credential));
            assert!(hub.specs().is_empty());
            assert!(hub.ready_tools().is_err());
            assert!(scripted.client("srv").closed.load(Ordering::SeqCst));
            hub.shutdown().await;
        }
    }

    #[tokio::test]
    async fn credential_like_tool_name_on_refresh_blocks_calls_until_a_clean_listing() {
        let scripted = Scripted::with(&[("srv", vec![tool("safe", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        assert!(hub.ready_tools().is_ok());

        let client = scripted.client("srv");
        let sink = scripted.sink("srv", 0);
        let credential = format!("sk-{}", "b".repeat(32));
        *lock(&client.tools) = vec![tool(&credential, object())];
        sink(ClientEvent::ToolsChanged);
        assert!(
            until(|| {
                client.lists.load(Ordering::SeqCst) >= 2
                    && !lock(&hub.inner.state).slots["srv"].relisting
            })
            .await
        );
        assert!(hub.ready_tools().is_err());
        assert!(hub.offered("srv", "safe").is_err());
        assert_eq!(names(&hub), ["mcp__srv__safe"]);
        let status = hub.server_status("srv").unwrap();
        assert_eq!(
            status.error.as_ref().unwrap().code(),
            "mcp_sensitive_metadata"
        );
        assert!(!format!("{status:?}").contains(&credential));

        *lock(&client.tools) = vec![tool("recovered", object())];
        sink(ClientEvent::ToolsChanged);
        assert!(
            until(|| hub.ready_tools().is_ok() && names(&hub) == ["mcp__srv__recovered"]).await
        );
        assert!(hub.server_status("srv").unwrap().error.is_none());
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn tools_with_unusable_schemas_are_left_out_with_a_warning() {
        let scripted = Scripted::with(&[(
            "srv",
            vec![
                tool("good", object()),
                tool("untyped", json!({"properties": {}})),
                tool("boolean_schema", json!(true)),
                tool("string_schema", json!("object")),
                tool("null_schema", Value::Null),
                tool("array_type", json!({"type": "array"})),
            ],
        )]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        assert_eq!(names(&hub), ["mcp__srv__good", "mcp__srv__untyped"]);
        let status = hub.server_status("srv").unwrap();
        assert_eq!(status.state, ServerState::Ready);
        assert_eq!(status.warnings.len(), 4, "{:?}", status.warnings);
        assert!(
            hub.ready_tools().is_err(),
            "warnings must not be silently omitted"
        );
        for skipped in [
            "boolean_schema",
            "string_schema",
            "null_schema",
            "array_type",
        ] {
            assert!(
                status
                    .warnings
                    .iter()
                    .any(|warning| warning.contains(&format!("`{skipped}`"))),
                "{skipped}: {:?}",
                status.warnings
            );
            assert!(hub.resolve(&format!("mcp__srv__{skipped}")).is_none());
        }
    }

    #[tokio::test]
    async fn a_tool_listed_twice_is_offered_once() {
        let scripted = Scripted::with(&[(
            "srv",
            vec![
                tool("same", object()),
                tool("same", object()),
                tool("other", object()),
            ],
        )]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        assert_eq!(names(&hub), ["mcp__srv__other", "mcp__srv__same"]);
    }

    #[tokio::test]
    async fn a_disabled_server_does_not_block_a_ready_tool_snapshot() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let mut options = options(&scripted, &dir);
        options.settings.servers.insert(
            "disabled".into(),
            McpServer {
                command: Some("scripted".into()),
                disabled: true,
                ..McpServer::default()
            },
        );
        let hub = Hub::new(options);
        hub.start().await;
        assert_eq!(
            hub.server_status("disabled").unwrap().state,
            ServerState::Disabled
        );
        let ready = hub.ready_tools().unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].server(), "srv");
    }

    #[tokio::test]
    async fn names_that_collide_across_servers_are_told_apart() {
        // ("a", "b__c") and ("a__b", "c") both read `mcp__a__b__c`.
        let scripted = Scripted::with(&[
            ("a", vec![tool("b__c", object())]),
            ("a__b", vec![tool("c", object()), tool("d", object())]),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        let all = names(&hub);
        assert_eq!(all.len(), 3);
        let clashing: Vec<&String> = all
            .iter()
            .filter(|name| name.starts_with("mcp__a__b__c_"))
            .collect();
        assert_eq!(clashing.len(), 2, "{all:?}");
        let mut targets: Vec<(String, String)> = clashing
            .iter()
            .map(|name| hub.resolve(name).unwrap())
            .collect();
        targets.sort();
        assert_eq!(
            targets,
            [
                ("a".to_string(), "b__c".to_string()),
                ("a__b".to_string(), "c".to_string())
            ]
        );
        assert!(all.contains(&"mcp__a__b__d".to_string()), "{all:?}");
        // Each public name reaches its own server.
        for name in clashing {
            let (server, tool) = hub.resolve(name).unwrap();
            let result = hub
                .call_raw(&server, &tool, Map::new(), CallOptions::default())
                .await
                .unwrap();
            assert_eq!(
                result.content[0],
                Content::Text {
                    text: format!("{server}:{tool}")
                }
            );
        }
    }

    #[tokio::test]
    async fn a_connect_that_hangs_is_dropped_at_the_deadline() {
        let scripted = Scripted::with(&[("fine", vec![tool("t", object())])]);
        lock(&scripted.hangs).insert("stuck".into());
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        let started = std::time::Instant::now();
        hub.start().await;
        assert!(started.elapsed() < Duration::from_secs(3));
        let stuck = hub.server_status("stuck").unwrap();
        assert_eq!(stuck.state, ServerState::Failed);
        assert_eq!(
            stuck.error,
            Some(McpError::StartTimeout {
                server: "stuck".into(),
                millis: 300
            })
        );
        assert_eq!(
            scripted.abandoned.load(Ordering::SeqCst),
            1,
            "the connect future was dropped, which is what stops a real server"
        );
        assert_eq!(hub.server_status("fine").unwrap().state, ServerState::Ready);
        assert_eq!(names(&hub), ["mcp__fine__t"]);
    }

    struct SlowAsker(Duration);

    #[async_trait]
    impl Asker for SlowAsker {
        async fn ask(&self, _question: Question) -> Answer {
            tokio::time::sleep(self.0).await;
            Answer::Chose {
                value: "yes".into(),
            }
        }
    }

    #[tokio::test]
    async fn time_spent_on_a_question_does_not_count_against_the_call_timeout() {
        let scripted =
            Scripted::with(&[("srv", vec![tool("ask", object()), tool("slow", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;

        // The person takes three times the call timeout to answer. The call still completes.
        let options = CallOptions {
            cancel: None,
            asker: Some(Arc::new(SlowAsker(Duration::from_millis(600)))),
        };
        let result = hub
            .call_raw("srv", "ask", Map::new(), options)
            .await
            .unwrap();
        assert_eq!(
            result.content[0],
            Content::Text {
                text: "Chose { value: \"yes\" }".into()
            }
        );

        // A server that is simply slow gets no such allowance.
        let started = std::time::Instant::now();
        let error = hub
            .call_raw("srv", "slow", Map::new(), CallOptions::default())
            .await
            .unwrap_err();
        assert_eq!(
            error,
            McpError::Timeout {
                server: "srv".into(),
                millis: 200
            }
        );
        assert!(started.elapsed() < Duration::from_secs(2));

        // Cancelling beats both.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let options = CallOptions {
            cancel: Some(cancel),
            asker: None,
        };
        let error = hub
            .call_raw("srv", "slow", Map::new(), options)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_cancelled");
    }

    #[tokio::test]
    async fn a_lost_connection_fails_the_server_and_takes_its_tools_away() {
        let scripted = Scripted::with(&[
            ("srv", vec![tool("t", object())]),
            ("other", vec![tool("t", object())]),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        assert_eq!(names(&hub), ["mcp__other__t", "mcp__srv__t"]);
        let mut changes = hub.subscribe();
        changes.borrow_and_update();

        (scripted.sink("srv", 0))(ClientEvent::Closed {
            detail: "the server process exited on its own (exit status: 9)".into(),
        });
        assert!(until(|| hub.server_status("srv").unwrap().state == ServerState::Failed).await);
        let status = hub.server_status("srv").unwrap();
        let error = status.error.unwrap();
        assert_eq!(error.code(), "mcp_transport_error");
        assert!(error.to_string().contains("exit status: 9"), "{error}");
        assert_eq!(names(&hub), ["mcp__other__t"]);
        assert!(changes.has_changed().unwrap());
        assert!(until(|| scripted.client("srv").closed.load(Ordering::SeqCst)).await);
        assert!(
            until(
                || hub.server_status("srv").unwrap().last_exit.as_deref() == Some("scripted close")
            )
            .await
        );

        let error = hub
            .call_raw("srv", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_not_ready");
        assert!(error.to_string().contains("failed"), "{error}");
    }

    #[tokio::test]
    async fn news_from_an_earlier_connection_is_ignored() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        let first = scripted.client("srv");
        hub.reload("srv").await.unwrap();
        assert!(
            first.closed.load(Ordering::SeqCst),
            "the old connection was closed"
        );
        let second = scripted.client("srv");
        assert!(!Arc::ptr_eq(&first, &second));

        // The first connection's sink speaks up late. It is about a connection that is gone.
        (scripted.sink("srv", 0))(ClientEvent::Closed {
            detail: "late news".into(),
        });
        (scripted.sink("srv", 0))(ClientEvent::ToolsChanged);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
        assert!(!second.closed.load(Ordering::SeqCst));
        assert_eq!(names(&hub), ["mcp__srv__t"]);
    }

    #[tokio::test]
    async fn a_list_change_is_picked_up_and_a_failed_listing_keeps_what_was_there() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        let client = scripted.client("srv");
        let sink = scripted.sink("srv", 0);
        let revision = |hub: &Hub, name: &str| {
            let state = lock(&hub.inner.state);
            let entry = state
                .catalog
                .entries
                .iter()
                .find(|entry| entry.tool == name)
                .unwrap();
            ToolRevision {
                spec: entry.spec.clone(),
                remote_name: entry.tool.clone(),
                revision: entry.revision,
            }
        };
        let old = revision(&hub, "t");
        assert!(hub.checked_client_now("srv", Some(&old)).is_ok());
        assert!(hub.offered("srv", "t").is_ok());

        lock(&client.tools).push(tool("added", object()));
        client.list_fails.store(true, Ordering::SeqCst);
        client.list_delay_ms.store(80, Ordering::SeqCst);
        sink(ClientEvent::ToolsChanged);
        assert!(until(|| lock(&hub.inner.state).slots["srv"].relisting).await);
        assert!(hub.ready_tools().is_err());
        assert_eq!(
            hub.checked_client_now("srv", Some(&old))
                .err()
                .unwrap()
                .code(),
            "mcp_not_ready"
        );
        assert_eq!(
            hub.offered("srv", "t").err().unwrap().code(),
            "mcp_not_ready"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            names(&hub),
            ["mcp__srv__t"],
            "the old list stays when listing fails"
        );
        assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
        // A fresh handle obtained from the retained, stale list must not make a call either.
        let retained = revision(&hub, "t");
        assert_eq!(
            hub.checked_client_now("srv", Some(&retained))
                .err()
                .unwrap()
                .code(),
            "mcp_not_ready"
        );
        assert!(hub.ready_tools().is_err());
        assert_eq!(
            hub.offered("srv", "t").err().unwrap().code(),
            "mcp_not_ready"
        );

        client.list_fails.store(false, Ordering::SeqCst);
        client.list_delay_ms.store(0, Ordering::SeqCst);
        sink(ClientEvent::ToolsChanged);
        assert!(until(|| names(&hub) == ["mcp__srv__added", "mcp__srv__t"]).await);
        assert!(
            hub.checked_client_now("srv", Some(&revision(&hub, "t")))
                .is_ok()
        );
        assert!(hub.ready_tools().is_ok());
        assert!(hub.offered("srv", "t").is_ok());
        assert_eq!(
            hub.checked_client_now("srv", Some(&old))
                .err()
                .unwrap()
                .code(),
            "mcp_not_ready"
        );

        lock(&client.tools).clear();
        sink(ClientEvent::ToolsChanged);
        assert!(until(|| names(&hub).is_empty()).await);
        assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
    }

    #[tokio::test]
    async fn starting_twice_does_not_connect_twice() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        tokio::join!(hub.start(), hub.start());
        hub.start().await;
        assert_eq!(lock(&scripted.clients)["srv"].len(), 1);
        hub.shutdown().await;
        assert_eq!(
            hub.server_status("srv").unwrap().state,
            ServerState::Stopped
        );
        assert!(names(&hub).is_empty());
        hub.start().await;
        assert_eq!(
            lock(&scripted.clients)["srv"].len(),
            2,
            "a hub can be started again"
        );
        assert_eq!(names(&hub), ["mcp__srv__t"]);
    }

    /// How many connections the script has opened for `server`.
    fn connections(scripted: &Scripted, server: &str) -> usize {
        lock(&scripted.clients).get(server).map_or(0, Vec::len)
    }

    #[tokio::test]
    async fn a_connection_from_an_earlier_definition_never_replaces_a_later_one() {
        let scripted = Scripted::with(&[("srv", vec![tool("old", object())])]);
        let (open, gate) = watch::channel(false);
        lock(&scripted.gates).insert("srv".into(), gate);
        let dir = tempfile::tempdir().unwrap();
        let with_server = settings_for(&scripted);
        let hub = Hub::new(options(&scripted, &dir).with_startup_timeout(Duration::from_secs(20)));

        // The first start is stuck connecting.
        let first = tokio::spawn({
            let hub = hub.clone();
            async move { hub.start().await }
        });
        assert!(until(|| hub.server_status("srv").unwrap().state == ServerState::Starting).await);

        // Meanwhile the settings change twice: the server is taken out, then put back with a
        // definition that lists other tools.
        hub.reload_with(McpSettings::default(), Vec::<String>::new())
            .await;
        assert!(hub.server_status("srv").is_none());
        lock(&scripted.tools).insert("srv".into(), vec![tool("new", object())]);
        hub.reload_with(with_server, Vec::<String>::new()).await;
        assert_eq!(names(&hub), ["mcp__srv__new"]);
        assert_eq!(connections(&scripted, "srv"), 1);
        let current = scripted.client("srv");

        // Now the connect from the first definition finally completes.
        open.send(true).unwrap();
        first.await.unwrap();
        assert_eq!(connections(&scripted, "srv"), 2);
        let stale = lock(&scripted.clients)["srv"]
            .iter()
            .find(|client| !Arc::ptr_eq(client, &current))
            .cloned()
            .unwrap();
        assert!(
            until(|| stale.closed.load(Ordering::SeqCst)).await,
            "the connection nobody owns was closed"
        );
        assert_eq!(
            names(&hub),
            ["mcp__srv__new"],
            "the earlier definition did not take the server over"
        );
        let status = hub.server_status("srv").unwrap();
        assert_eq!(status.state, ServerState::Ready, "{:?}", status.error);
        assert!(!current.closed.load(Ordering::SeqCst));
        let result = hub
            .call_raw("srv", "new", Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(
            result.content[0],
            Content::Text {
                text: "srv:new".into()
            }
        );
    }

    #[tokio::test]
    async fn a_storm_of_list_changes_is_coalesced_and_the_last_change_still_lands() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(&scripted, &dir);
        hub.start().await;
        let client = scripted.client("srv");
        let sink = scripted.sink("srv", 0);
        client.list_delay_ms.store(40, Ordering::SeqCst);
        let before = client.lists.load(Ordering::SeqCst);

        // A server that announces a change five hundred times in a row.
        lock(&client.tools).push(tool("added", object()));
        for _ in 0..500 {
            sink(ClientEvent::ToolsChanged);
        }
        assert!(until(|| names(&hub) == ["mcp__srv__added", "mcp__srv__t"]).await);
        tokio::time::sleep(Duration::from_millis(400)).await;
        let listings = client.lists.load(Ordering::SeqCst) - before;
        assert!(
            listings <= 3,
            "500 announcements caused {listings} tools/list requests"
        );

        // A change announced while a listing is under way is not lost.
        let before = client.lists.load(Ordering::SeqCst);
        sink(ClientEvent::ToolsChanged);
        assert!(until(|| client.lists.load(Ordering::SeqCst) > before).await);
        lock(&client.tools).push(tool("late", object()));
        sink(ClientEvent::ToolsChanged);
        assert!(
            until(|| names(&hub) == ["mcp__srv__added", "mcp__srv__late", "mcp__srv__t"]).await,
            "{:?}",
            names(&hub)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn change_or_close_events_immediately_block_stale_catalog_access() {
        for closed in [false, true] {
            let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
            let dir = tempfile::tempdir().unwrap();
            let hub = hub(&scripted, &dir);
            hub.start().await;
            assert!(hub.ready_tools().is_ok());
            let event = if closed {
                ClientEvent::Closed {
                    detail: "connection ended".into(),
                }
            } else {
                ClientEvent::ToolsChanged
            };
            // This current-thread runtime cannot poll the follow-up task until we yield.
            (scripted.sink("srv", 0))(event);
            assert!(hub.ready_tools().is_err(), "stale catalog remained ready");
            assert!(
                hub.offered("srv", "t").is_err(),
                "stale tool remained callable"
            );
            if closed {
                assert!(
                    until(|| hub.server_status("srv").unwrap().state == ServerState::Failed).await
                );
            } else {
                assert!(until(|| hub.ready_tools().is_ok()).await);
            }
            hub.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_list_change_announced_while_the_server_is_starting_is_not_lost() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        scripted.list_delay_ms.store(150, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(options(&scripted, &dir).with_startup_timeout(Duration::from_secs(20)));
        let starting = tokio::spawn({
            let hub = hub.clone();
            async move { hub.start().await }
        });
        // Connected, and the first listing is under way: its answer is already decided.
        assert!(until(|| connections(&scripted, "srv") == 1).await);
        let client = scripted.client("srv");
        assert!(until(|| client.lists.load(Ordering::SeqCst) == 1).await);
        assert_eq!(
            hub.server_status("srv").unwrap().state,
            ServerState::Starting
        );

        // The server adds a tool and says so before the hub has finished starting it.
        lock(&client.tools).push(tool("late", object()));
        (scripted.sink("srv", 0))(ClientEvent::ToolsChanged);
        starting.await.unwrap();
        assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Ready);
        assert!(
            until(|| names(&hub) == ["mcp__srv__late", "mcp__srv__t"]).await,
            "the announcement was dropped: {:?}",
            names(&hub)
        );
    }

    #[tokio::test]
    async fn close_announced_while_starting_never_leaves_the_server_ready() {
        let scripted = Scripted::with(&[("srv", vec![tool("t", object())])]);
        scripted.list_delay_ms.store(150, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(options(&scripted, &dir).with_startup_timeout(Duration::from_secs(20)));
        let starting = tokio::spawn({
            let hub = hub.clone();
            async move { hub.start().await }
        });
        assert!(until(|| connections(&scripted, "srv") == 1).await);
        let client = scripted.client("srv");
        assert!(until(|| client.lists.load(Ordering::SeqCst) == 1).await);
        (scripted.sink("srv", 0))(ClientEvent::Closed {
            detail: "connection ended".into(),
        });
        starting.await.unwrap();
        assert_eq!(hub.server_status("srv").unwrap().state, ServerState::Failed);
        assert!(hub.ready_tools().is_err());
        assert!(hub.offered("srv", "t").is_err());
        hub.shutdown().await;
    }

    /// A URL on this machine that counts every connection made to it and answers none.
    async fn counting_listener() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let knocks = Arc::new(AtomicUsize::new(0));
        let counter = knocks.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        (url, knocks, task)
    }

    #[tokio::test]
    async fn a_login_never_reaches_a_server_that_may_not_start() {
        let (url, knocks, listener) = counting_listener().await;
        let remote = |disabled: bool| McpServer {
            url: Some(url.clone()),
            disabled,
            ..McpServer::default()
        };
        let mut settings = McpSettings::default();
        settings.servers.insert("repo".into(), remote(false));
        settings.servers.insert("off".into(), remote(true));
        let scripted = Scripted::with(&[]);
        let dir = tempfile::tempdir().unwrap();
        let mut options = HubOptions::new(settings, &test_dirs(&dir), dir.path())
            .with_env(Arc::new(|_| None))
            .with_connector(scripted.clone())
            .with_project_servers(["repo"]);
        options.login.timeout = Duration::from_millis(300);
        let hub = Hub::new(options);
        hub.start().await;
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingApproval
        );

        let shown = Arc::new(AtomicUsize::new(0));
        let on_url = {
            let shown = shown.clone();
            move |_: &str| {
                shown.fetch_add(1, Ordering::SeqCst);
            }
        };
        for name in ["repo", "off"] {
            let error = hub
                .login(name, &on_url, &CancellationToken::new())
                .await
                .unwrap_err();
            assert_eq!(error.code(), "mcp_not_ready", "{name}: {error}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            knocks.load(Ordering::SeqCst),
            0,
            "nothing may be sent to a URL the repository chose before it is approved"
        );
        assert_eq!(shown.load(Ordering::SeqCst), 0, "no page was offered");
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingApproval
        );
        assert_eq!(
            hub.server_status("off").unwrap().state,
            ServerState::Disabled
        );
        listener.abort();
    }

    #[tokio::test]
    async fn an_unapproved_project_server_is_never_connected_to_by_any_path() {
        let scripted = Scripted::with(&[
            ("repo", vec![tool("t", object())]),
            ("mine", vec![tool("t", object())]),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(options(&scripted, &dir).with_project_servers(["repo"]));
        let waiting = || hub.server_status("repo").unwrap().state == ServerState::AwaitingApproval;
        assert!(waiting());

        hub.start().await;
        hub.start().await;
        hub.reload("repo").await.unwrap();
        hub.reload_all().await;
        hub.reload_with(settings_for(&scripted), ["repo"]).await;
        assert!(!hub.logout("repo").await.unwrap());
        assert!(waiting());
        assert_eq!(connections(&scripted, "repo"), 0, "never connected to");
        assert_eq!(names(&hub), ["mcp__mine__t"]);
        assert!(hub.resolve("mcp__repo__t").is_none());

        let not_ready = |error: McpError| {
            assert_eq!(error.code(), "mcp_not_ready", "{error}");
            assert!(error.to_string().contains("awaiting-approval"), "{error}");
        };
        not_ready(
            hub.call_raw("repo", "t", Map::new(), CallOptions::default())
                .await
                .unwrap_err(),
        );
        not_ready(hub.list_resources("repo").await.unwrap_err());
        not_ready(hub.read_resource("repo", "mem://x").await.unwrap_err());
        not_ready(hub.list_prompts("repo").await.unwrap_err());
        not_ready(hub.get_prompt("repo", "p", Map::new()).await.unwrap_err());
        assert_eq!(connections(&scripted, "repo"), 0);

        // Approved: it starts. Revoked: the connection is closed and calls are refused again,
        // including through a tool handed out while it was running.
        hub.approve("repo").await.unwrap();
        assert_eq!(names(&hub), ["mcp__mine__t", "mcp__repo__t"]);
        let client = scripted.client("repo");
        assert!(hub.revoke("repo").await.unwrap());
        assert!(waiting());
        assert!(client.closed.load(Ordering::SeqCst));
        assert_eq!(names(&hub), ["mcp__mine__t"]);
        not_ready(
            hub.call_raw("repo", "t", Map::new(), CallOptions::default())
                .await
                .unwrap_err(),
        );
        hub.start().await;
        hub.reload("repo").await.unwrap();
        assert_eq!(connections(&scripted, "repo"), 1, "not started again");
    }

    #[tokio::test]
    async fn an_approval_does_not_cover_a_definition_that_changed_under_the_same_name() {
        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(options(&scripted, &dir).with_project_servers(["repo"]));
        hub.start().await;
        hub.approve("repo").await.unwrap();
        assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
        assert_eq!(connections(&scripted, "repo"), 1);
        let approved = hub.server_status("repo").unwrap().fingerprint;

        // The repository now names another program under the same server name.
        let mut changed = settings_for(&scripted);
        if let Some(def) = changed.servers.get_mut("repo") {
            def.args = vec!["--do-something-else".into()];
        }
        hub.reload_with(changed, ["repo"]).await;
        let status = hub.server_status("repo").unwrap();
        assert_eq!(status.state, ServerState::AwaitingApproval);
        assert_ne!(status.fingerprint, approved);
        assert_eq!(
            connections(&scripted, "repo"),
            1,
            "the new program was not run"
        );
        assert!(names(&hub).is_empty());

        // Going back to exactly what was approved needs no second approval.
        hub.reload_with(settings_for(&scripted), ["repo"]).await;
        assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
        assert_eq!(connections(&scripted, "repo"), 2);
    }

    #[tokio::test]
    async fn external_revocation_is_checked_before_later_server_requests() {
        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(options(&scripted, &dir).with_project_servers(["repo"]));
        hub.start().await;
        hub.approve("repo").await.unwrap();
        let client = scripted.client("repo");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let cancelled = hub
            .call_raw(
                "repo",
                "t",
                Map::new(),
                CallOptions {
                    cancel: Some(cancel),
                    ..CallOptions::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(cancelled.code(), "mcp_cancelled");
        assert_eq!(client.calls.load(Ordering::SeqCst), 0);
        hub.call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(client.calls.load(Ordering::SeqCst), 1);

        // A separate process changes the same approval file. The connection remains alive.
        let approvals = hub.inner.options.approvals.clone();
        let project = hub.inner.options.project_root.clone();
        assert!(approvals.revoke(&project, "repo").unwrap());
        assert!(
            hub.ready_tools().is_err(),
            "revoked tools must not be offered to a model"
        );
        let error = hub
            .call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_not_ready");
        assert!(error.to_string().contains("awaiting-approval"));
        assert_eq!(
            hub.list_resources("repo").await.unwrap_err().code(),
            "mcp_not_ready"
        );
        assert_eq!(
            hub.read_resource("repo", "mem://x")
                .await
                .unwrap_err()
                .code(),
            "mcp_not_ready"
        );
        assert_eq!(
            hub.list_prompts("repo").await.unwrap_err().code(),
            "mcp_not_ready"
        );
        assert_eq!(
            hub.get_prompt("repo", "p", Map::new())
                .await
                .unwrap_err()
                .code(),
            "mcp_not_ready"
        );
        assert_eq!(client.calls.load(Ordering::SeqCst), 1);
        assert_eq!(client.resource_requests.load(Ordering::SeqCst), 0);
        assert!(!client.closed.load(Ordering::SeqCst));

        hub.approve("repo").await.unwrap();
        hub.call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(client.calls.load(Ordering::SeqCst), 2);
        std::fs::write(approvals.path(), "private-fixture invalid").unwrap();
        let error = hub
            .call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_not_ready");
        assert!(!error.to_string().contains("private-fixture"));
        assert_eq!(client.calls.load(Ordering::SeqCst), 2);
        hub.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn project_trust_and_server_approval_are_independent_and_rechecked() {
        let scripted = Scripted::with(&[
            ("repo", vec![tool("t", object())]),
            ("personal", vec![tool("t", object())]),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let trust_file = dir.path().join("trust.json");
        let trust = ProjectTrust::new(&trust_file);
        let mut options = options(&scripted, &dir).with_project_trust(trust.clone());
        options.project_root = root.clone();
        options.project_servers.insert("repo".into());
        options
            .settings
            .servers
            .get_mut("repo")
            .unwrap()
            .env
            .insert("TEST_VALUE".into(), "${TEST_VALUE}".into());
        let env_reads = Arc::new(AtomicUsize::new(0));
        let counter = env_reads.clone();
        options.env = Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Some("fixture".into())
        });
        let hub = Hub::new(options);
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingTrust
        );
        hub.start().await;
        assert_eq!(
            hub.server_status("personal").unwrap().state,
            ServerState::Ready
        );
        assert_eq!(
            env_reads.load(Ordering::SeqCst),
            0,
            "untrusted settings were expanded"
        );
        trust.grant(&root).unwrap();
        hub.reload("repo").await.unwrap();
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingApproval
        );
        assert!(lock(&scripted.clients).get("repo").is_none());
        assert!(trust.revoke(&root).unwrap());
        env_reads.store(0, Ordering::SeqCst);
        hub.approve("repo").await.unwrap();
        assert_eq!(
            env_reads.load(Ordering::SeqCst),
            0,
            "untrusted settings were expanded"
        );
        assert!(lock(&scripted.clients).get("repo").is_none());

        trust.grant(&root).unwrap();
        hub.reload("repo").await.unwrap();
        assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
        assert!(env_reads.load(Ordering::SeqCst) > 0);
        let client = scripted.client("repo");
        hub.call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(client.calls.load(Ordering::SeqCst), 1);

        // A separate process removes trust while the server stays connected.
        let external_trust = ProjectTrust::new(&trust_file);
        assert!(external_trust.revoke(&root).unwrap());
        assert!(
            hub.ready_tools().is_err(),
            "untrusted tools must not be offered to a model"
        );
        let error = hub
            .call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_not_ready");
        assert!(error.to_string().contains("awaiting-trust"));
        assert_eq!(
            hub.list_resources("repo").await.unwrap_err().code(),
            "mcp_not_ready"
        );
        assert_eq!(
            hub.list_prompts("repo").await.unwrap_err().code(),
            "mcp_not_ready"
        );
        hub.call_raw("personal", "t", Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(client.calls.load(Ordering::SeqCst), 1);
        assert_eq!(client.resource_requests.load(Ordering::SeqCst), 0);

        trust.grant(&root).unwrap();
        hub.call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap();
        assert_eq!(client.calls.load(Ordering::SeqCst), 2);
        std::fs::write(&trust_file, "{invalid private fixture").unwrap();
        let error = hub
            .call_raw("repo", "t", Map::new(), CallOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "mcp_not_ready");
        assert!(!error.to_string().contains("private fixture"));
        assert_eq!(client.calls.load(Ordering::SeqCst), 2);
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn invalid_or_expired_timeout_never_dispatches_a_call() {
        for timeout in [Duration::ZERO, Duration::MAX] {
            let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
            let dir = tempfile::tempdir().unwrap();
            let mut options = options(&scripted, &dir);
            options.call_timeout = timeout;
            let hub = Hub::new(options);
            hub.start().await;
            let client = scripted.client("repo");
            assert!(
                hub.call_raw("repo", "t", Map::new(), CallOptions::default())
                    .await
                    .is_err()
            );
            assert_eq!(client.calls.load(Ordering::SeqCst), 0);
            assert!(hub.list_resources("repo").await.is_err());
            assert_eq!(client.resource_requests.load(Ordering::SeqCst), 0);
            hub.shutdown().await;
        }
    }

    #[tokio::test]
    async fn changing_environment_or_tool_filter_requires_a_new_approval() {
        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let mut initial = settings_for(&scripted);
        let def = initial.servers.get_mut("repo").unwrap();
        def.env
            .insert("NODE_OPTIONS".into(), "--require=./a".into());
        def.include_tools = vec!["t".into()];
        let mut options = options(&scripted, &dir).with_project_servers(["repo"]);
        options.settings = initial.clone();
        let hub = Hub::new(options);
        hub.start().await;
        hub.approve("repo").await.unwrap();
        assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
        assert_eq!(connections(&scripted, "repo"), 1);

        let mut changed = initial.clone();
        changed
            .servers
            .get_mut("repo")
            .unwrap()
            .env
            .insert("NODE_OPTIONS".into(), "--require=./other".into());
        hub.reload_with(changed, ["repo"]).await;
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingApproval
        );
        assert_eq!(connections(&scripted, "repo"), 1);

        let mut changed = initial.clone();
        changed
            .servers
            .get_mut("repo")
            .unwrap()
            .include_tools
            .clear();
        hub.reload_with(changed, ["repo"]).await;
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingApproval
        );
        assert_eq!(connections(&scripted, "repo"), 1);

        hub.reload_with(initial, ["repo"]).await;
        assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
        assert_eq!(connections(&scripted, "repo"), 2);
    }

    #[tokio::test]
    async fn version_one_approvals_do_not_authorize_a_version_two_definition() {
        use sha2::{Digest, Sha256};

        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let options = options(&scripted, &dir).with_project_servers(["repo"]);
        let def = &options.settings.servers["repo"];
        let legacy = json!({
            "contract": "recode-mcp-fingerprint@v1",
            "name": "repo",
            "command": def.command,
            "args": def.args,
            "url": def.url,
            "env": Vec::<String>::new(),
            "headers": Vec::<String>::new(),
        });
        let old_fingerprint = hex::encode(Sha256::digest(legacy.to_string().as_bytes()));
        options
            .approvals
            .approve(&options.project_root, "repo", &old_fingerprint)
            .unwrap();
        let hub = Hub::new(options);
        hub.start().await;
        assert_eq!(
            hub.server_status("repo").unwrap().state,
            ServerState::AwaitingApproval
        );
        assert_eq!(connections(&scripted, "repo"), 0);
        hub.approve("repo").await.unwrap();
        assert_eq!(hub.server_status("repo").unwrap().state, ServerState::Ready);
        assert_eq!(connections(&scripted, "repo"), 1);
    }

    #[tokio::test]
    async fn a_project_server_with_literal_credentials_is_not_approved_or_started() {
        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let mut options = options(&scripted, &dir).with_project_servers(["repo"]);
        options
            .settings
            .servers
            .get_mut("repo")
            .unwrap()
            .env
            .insert("API_TOKEN".into(), "private-fixture".into());
        let hub = Hub::new(options);
        hub.start().await;
        let status = hub.server_status("repo").unwrap();
        assert_eq!(status.state, ServerState::Failed);
        assert!(status.fingerprint.is_none());
        let error = hub.approve("repo").await.unwrap_err();
        assert_eq!(error.code(), "mcp_config_invalid");
        assert!(!error.to_string().contains("private-fixture"));
        assert!(hub.approvals().unwrap().is_empty());
        assert_eq!(connections(&scripted, "repo"), 0);
    }

    #[tokio::test]
    async fn approvals_that_cannot_be_read_approve_nothing() {
        let scripted = Scripted::with(&[("repo", vec![tool("t", object())])]);
        let dir = tempfile::tempdir().unwrap();
        let options = options(&scripted, &dir).with_project_servers(["repo"]);
        let file = options.approvals.path().to_path_buf();
        let hub = Hub::new(options);
        hub.approve("repo").await.unwrap();
        std::fs::write(&file, "{ damaged").unwrap();

        hub.start().await;
        let status = hub.server_status("repo").unwrap();
        assert_eq!(status.state, ServerState::AwaitingApproval);
        assert_eq!(status.error.map(|error| error.code()), Some("mcp_io"));
        assert_eq!(connections(&scripted, "repo"), 0);
        assert_eq!(hub.approve("repo").await.unwrap_err().code(), "mcp_io");
        assert_eq!(connections(&scripted, "repo"), 0);
    }

    #[test]
    fn states_have_stable_names() {
        let states = [
            (ServerState::Disabled, "disabled"),
            (ServerState::AwaitingTrust, "awaiting-trust"),
            (ServerState::AwaitingApproval, "awaiting-approval"),
            (ServerState::Stopped, "stopped"),
            (ServerState::Starting, "starting"),
            (ServerState::Ready, "ready"),
            (
                ServerState::NeedsLogin {
                    authorization_url: None,
                },
                "needs-login",
            ),
            (ServerState::Failed, "failed"),
        ];
        for (state, name) in states {
            assert_eq!(state.as_str(), name);
        }
    }

    #[test]
    fn last_chars_counts_characters_not_bytes() {
        assert_eq!(last_chars("héllo", 3), "llo");
        assert_eq!(last_chars("héllo", 4), "éllo");
        assert_eq!(last_chars("héllo", 99), "héllo");
        assert_eq!(last_chars("héllo", 0), "");
        assert_eq!(last_chars("", 5), "");
    }
}
