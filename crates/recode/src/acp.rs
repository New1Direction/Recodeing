//! `recode acp`: Recodeing as an Agent Client Protocol agent for editors. The protocol is served
//! by the `recode-acp` crate; this module builds each session's agent the way a terminal run
//! does: the settings it acts on are the trusted ones ([`LoadedSettings::applied`]), and the
//! permission mode and booth are resolved by the same rules (flag, then the person's own
//! settings file, then `workspace` and `required`).
//!
//! An ACP session can always ask: each question goes to the editor as
//! `session/request_permission`. So the `approval_unavailable` refusal, meant for runs that
//! cannot ask, does not apply here.

use crate::folder_network::FolderNetwork;
use crate::permissions::{self, Permissions, UserChoice};
use crate::providers::saved_default;
use crate::{
    BoothArg, GateArg, ProviderArg, booth_git, make_provider_with_settings, press, resolve_model,
    run_setup,
};
use anyhow::Result;
use clap::Args;
use recode_acp::{BoxFuture, OpenError, OpenedSession, ReopenedSession, SessionFactory};
use recode_agent::budget::{RunBudget, RunLimits};
use recode_agent::{Agent, ReopenError};
use recode_core::config::{Settings, WebSearchBackend};
use recode_core::paths::Dirs;
use recode_core::{Block, Coded, Message, ServerTool, spend_ceiling};
use recode_ext::settings::{self, AppliedSettings, LoadedSettings, ProjectSettingsTrust};
use recode_store::Store;
use recode_tools::ExecutionOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Output tokens asked for per model request when a spend ceiling needs a budget, as in a
/// terminal run.
const OUTPUT_PER_REQUEST: u32 = 8192;

#[derive(Args, Clone, Debug)]
pub(crate) struct AcpArgs {
    /// AI provider. Without it, the default chosen in `recode setup`.
    #[arg(long, value_enum)]
    provider: Option<ProviderArg>,
    /// Model ID. Can also be set with RECODE_MODEL.
    #[arg(long, env = "RECODE_MODEL")]
    model: Option<String>,
    /// Use a local recode-mock@v1 script instead of an AI provider.
    #[arg(long, value_name = "FILE")]
    mock: Option<PathBuf>,
    /// Permissions: free, workspace, dev or ask. Without it, `gate.mode` in your own settings
    /// file, then `workspace`: what goes beyond the project goes to the editor for approval.
    #[arg(long, value_enum)]
    gate: Option<GateArg>,
    /// Command sandbox: off, auto or required. Without it, `booth.mode` in your own settings
    /// file, then `required`.
    #[arg(long, value_enum)]
    booth: Option<BoothArg>,
    /// Refuse `git push` and other commands that send commits away.
    #[arg(long)]
    no_push: bool,
    /// Send the model's thinking summaries to the editor.
    #[arg(long)]
    thinking: bool,
    /// Do not save conversations; session ids are then in-memory ids.
    #[arg(long)]
    no_save: bool,
    /// Run the model setup in this terminal, then exit. Editors run this for the
    /// "Set up a model" step.
    #[arg(long = "setup")]
    setup: bool,
}

pub(crate) async fn run(args: AcpArgs) -> Result<()> {
    if args.setup {
        return run_setup(false, false).await;
    }
    let factory = Arc::new(Factory { args });
    recode_acp::serve_stdio(factory, env!("CARGO_PKG_VERSION"))
        .await
        .map_err(|error| anyhow::anyhow!("{error} ({})", error.code()))
}

struct Factory {
    args: AcpArgs,
}

impl SessionFactory for Factory {
    fn model_ready(&self) -> Result<(), String> {
        // Only the person's own files: no project is involved in whether a model is set up.
        let settings = match Dirs::from_env().ok() {
            Some(dirs) => settings::load(&dirs, None, None)
                .and_then(|loaded| loaded.whole()?.applied(ProjectSettingsTrust::NotTrusted))
                .map(|applied| applied.settings)
                .map_err(|error| format!("Your settings could not be read: {error}"))?,
            None => Settings::default(),
        };
        model_for(&self.args, &settings)
            .map(|_| ())
            .map_err(|error| format!("{error:#}"))
    }

    fn open(&self, cwd: PathBuf) -> BoxFuture<Result<OpenedSession, OpenError>> {
        let args = self.args.clone();
        Box::pin(async move { Ok(open(args, cwd, None).await?.session) })
    }

    fn can_load(&self) -> bool {
        !self.args.no_save
    }

    fn load(&self, cwd: PathBuf, id: String) -> BoxFuture<Result<ReopenedSession, OpenError>> {
        let args = self.args.clone();
        Box::pin(async move { open(args, cwd, Some(id)).await })
    }
}

fn failed(code: &'static str, message: impl std::fmt::Display) -> OpenError {
    OpenError::Failed {
        code,
        message: message.to_string(),
    }
}

fn under_ceiling(settings: Settings) -> Result<Settings, OpenError> {
    spend_ceiling::applied(settings).map_err(|error| failed(error.code(), error))
}

/// The provider and model these flags and settings name, or why there is none.
fn model_for(
    args: &AcpArgs,
    settings: &Settings,
) -> Result<(Arc<dyn recode_core::Provider>, String)> {
    let (chosen, model) = match args.provider {
        Some(provider) => (provider, args.model.clone()),
        None if args.mock.is_some() => (ProviderArg::Anthropic, args.model.clone()),
        None => match saved_default() {
            (Some(provider), saved_model) => (provider, args.model.clone().or(saved_model)),
            (None, _) => (ProviderArg::Anthropic, args.model.clone()),
        },
    };
    let provider = make_provider_with_settings(chosen, args.mock.as_deref(), settings)?;
    let model = resolve_model(model, chosen, args.mock.is_some())?;
    Ok((provider, model))
}

/// The settings a session in `root` loads and acts on, as a terminal run there would: the
/// project file's say is checked against the person's trust in it, and what is held back is
/// reported on stderr (never stdout, which carries only ACP messages).
struct SessionSettings {
    loaded: Option<LoadedSettings>,
    applied: Option<AppliedSettings>,
    /// What the session acts on: the applied settings, or the defaults when there are no folders
    /// to load any from, under the spend ceiling in the environment.
    settings: Settings,
}

impl SessionSettings {
    fn load(dirs: Option<&Dirs>, root: &Path) -> Result<Self, OpenError> {
        let Some(dirs) = dirs else {
            return Ok(Self {
                loaded: None,
                applied: None,
                settings: under_ceiling(Settings::default())?,
            });
        };
        let loaded = settings::load(dirs, Some(root), None)
            .and_then(LoadedSettings::whole)
            .map_err(|error| failed(error.code(), error))?;
        let applied = recode_mcp::trust::applied_settings(dirs, root, &loaded)
            .map_err(|error| failed(error.code(), error))?;
        let folder = crate::run_settings::folder_notices(root);
        for notice in crate::settings_notices::lines(&applied, &loaded)
            .into_iter()
            .chain(folder)
        {
            eprintln!("[acp: {}]", crate::terminal_safe(&notice));
        }
        Ok(Self {
            settings: under_ceiling(applied.settings.clone())?,
            loaded: Some(loaded),
            applied: Some(applied),
        })
    }

    /// Whether a value at `path` was written by a file that was applied, rather than being a
    /// default nobody wrote.
    fn is_set(&self, path: &[&str]) -> bool {
        self.applied
            .as_ref()
            .is_some_and(|applied| applied.is_set(path))
    }
}

/// The permission mode and booth in force, which stderr names.
fn permissions_for(
    args: &AcpArgs,
    loaded: &SessionSettings,
    settings: &Settings,
    root: &Path,
) -> Result<(Permissions, FolderNetwork), OpenError> {
    let perms = permissions::resolve(
        false,
        args.gate,
        args.booth,
        UserChoice::from_settings(loaded.loaded.as_ref(), settings),
    )
    .map_err(|error| failed("gate_mode_unsupported", format!("{error:#}")))?;
    perms
        .host_network_check()
        .map_err(|error| failed("booth_network_unsupported", format!("{error:#}")))?;
    let read = (loaded.loaded.as_ref(), settings);
    let folder_network = FolderNetwork::of_run(&perms, !args.no_save, read, root);
    let perms = perms.with_folder(&folder_network.rule);
    eprintln!("[acp: {}]", perms.summary());
    if let Some(notice) = perms.host_booth_notice(false) {
        eprintln!("[acp: {}]", crate::terminal_safe(&notice));
    }
    Ok((perms, folder_network))
}

/// Builds a session's agent. With `resume`, it goes on in that saved conversation, as `--resume`
/// does, and only by the whole ID: a client never types one.
async fn open(
    args: AcpArgs,
    cwd: PathBuf,
    resume: Option<String>,
) -> Result<ReopenedSession, OpenError> {
    let root = cwd
        .canonicalize()
        .ok()
        .filter(|root| root.is_dir())
        .ok_or_else(|| {
            failed(
                "cwd_unusable",
                format!("the session's cwd {} is not a folder", cwd.display()),
            )
        })?;
    let dirs = Dirs::from_env().ok();
    let loaded = SessionSettings::load(dirs.as_ref(), &root)?;
    let settings = &loaded.settings;
    let (perms, folder_network) = permissions_for(&args, &loaded, settings, &root)?;
    let (provider, model) =
        model_for(&args, settings).map_err(|error| OpenError::NoModel(format!("{error:#}")))?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.clone());
    let mut agent = Agent::new(provider, model, &root, &home).map_err(agent_error)?;
    configure(&mut agent, &args, &loaded, &perms, &root, &home)?;
    folder_network.give_to(&mut agent);
    match dirs.clone() {
        Some(user_dirs) => {
            crate::riff_cli::enable(&mut agent, user_dirs, settings, &Default::default());
        }
        None => eprintln!("[acp: riffs cannot be run by name: your user folders are not set]"),
    }
    let mut messages = attach(&mut agent, &args, dirs, &root, resume).await?;
    if !shows_thinking(&args, &loaded) {
        messages = messages.into_iter().map(without_thinking).collect();
    }
    let session = OpenedSession {
        session_id: agent.current_take_id().to_string(),
        agent,
        root,
    };
    Ok(ReopenedSession { session, messages })
}

fn shows_thinking(args: &AcpArgs, loaded: &SessionSettings) -> bool {
    args.thinking || (loaded.is_set(&["ui", "show_thinking"]) && loaded.settings.ui.show_thinking)
}

fn without_thinking(message: Message) -> Message {
    let blocks = message.blocks.into_iter();
    let blocks = blocks.filter(|block| !matches!(block, Block::Thinking { .. }));
    Message {
        blocks: blocks.collect(),
        ..message
    }
}

fn agent_error(error: recode_agent::AgentError) -> OpenError {
    failed(error.code(), error)
}

/// Everything a terminal run sets from settings and flags, with ACP's own choices: deltas
/// streamed and redacted, and no choice tool.
fn configure(
    agent: &mut Agent,
    args: &AcpArgs,
    loaded: &SessionSettings,
    perms: &Permissions,
    root: &Path,
    home: &Path,
) -> Result<(), OpenError> {
    let settings = &loaded.settings;
    crate::permissions::env_allow(&settings.booth)
        .map_err(|error| failed("booth_env_allow_invalid", format!("{error:#}")))?;
    let writable_roots = perms
        .booth_writable(&settings.booth, home)
        .map_err(|error| failed("booth_writable_invalid", format!("{error:#}")))?;
    agent.set_show_thinking(shows_thinking(args, loaded));
    agent.set_stream_deltas(true);
    agent.set_redact_prose(true);
    agent.set_offer_choices(false);
    let bounce_explicit = loaded.loaded.as_ref().is_some_and(|loaded| {
        loaded.origin_of(&["bounce", "enabled"]).is_some()
            || loaded.origin_of(&["bounce", "threshold_percent"]).is_some()
    });
    if args.mock.is_none() || bounce_explicit {
        agent.set_bounce(settings.bounce.clone());
    }
    agent.keep_settings(settings);
    if loaded.is_set(&["web", "search"]) && settings.web.search == WebSearchBackend::Provider {
        agent.set_server_tools(vec![ServerTool::WebSearch { max_uses: None }]);
    }
    // A spend ceiling in settings needs a budget to enforce it, in every front end.
    if let Some(limit) = settings.limits.max_cost_micro_usd {
        let budget = RunBudget::new(RunLimits {
            max_requests: u32::MAX,
            output_per_request: OUTPUT_PER_REQUEST,
            max_requested_output: None,
        })
        .and_then(|budget| budget.with_spend_limit(Some(limit)))
        .map_err(|error| failed(error.code(), error))?;
        agent.set_budget(Arc::new(budget));
    }
    let (output_head_bytes, output_tail_bytes, overflow_log_dir) =
        crate::bench_cli::resolve_output_options(&settings.tools, None);
    let blocks = crate::permissions::Blocks {
        no_push: args.no_push,
        ..Default::default()
    };
    let gate = blocks.add_to(&settings.gate, perms.gate);
    crate::permissions::apply_gate(agent, gate, !args.no_save).map_err(agent_error)?;
    let launcher = std::env::current_exe().map_err(|error| {
        failed(
            "launcher_unavailable",
            format!("cannot find recode: {error}"),
        )
    })?;
    booth_git::check(!matches!(perms.booth, BoothArg::Off), &settings.booth, root)
        .map_err(|error| failed("booth_git_unkeepable", error.to_string()))?;
    agent.set_execution_options(ExecutionOptions {
        booth: perms.booth.into(),
        launcher: Some(launcher),
        network: perms.run_network,
        writable_roots,
        fast_build_tools: false,
        skip_shell_change_report: !settings.booth.report_shell_changes,
        booth_unavailable_hint: perms.booth_unavailable_hint(),
        output_head_bytes,
        output_tail_bytes,
        overflow_log_dir,
        // The guard on git, and defaults for the rest: the agent sets what one call needs, the
        // unreadable paths among it (`hide_credentials`).
        ..booth_git::guarded(root, settings)
    });
    Ok(())
}

/// Save the conversation unless `--no-save`, or go on in the saved one `resume`, then load
/// guidance and Pressings. Returns the conversation so far.
async fn attach(
    agent: &mut Agent,
    args: &AcpArgs,
    dirs: Option<Dirs>,
    root: &Path,
    resume: Option<String>,
) -> Result<Vec<Message>, OpenError> {
    let mut messages = Vec::new();
    if !args.no_save {
        let dirs = dirs.clone().ok_or_else(|| {
            failed(
                "no_home",
                "conversations cannot be saved: no home folder is configured; pass --no-save",
            )
        })?;
        messages = attach_store(agent, dirs.db_file(), root, resume).await?;
        agent.set_memory_dir(recode_tape::memory::resolve_memory_dir(&dirs.data));
    } else if resume.is_some() {
        return Err(OpenError::Refused {
            code: "session_not_saved",
            message: "`recode acp --no-save` saves no sessions and opens none; start it without --no-save".into(),
        });
    }
    match dirs {
        Some(dirs) => {
            for warning in agent
                .load_guidance_book(dirs.clone())
                .await
                .map_err(agent_error)?
            {
                eprintln!("[acp guidance: {}]", crate::terminal_safe(&warning));
            }
            if let Some(start) = press::agent_server(dirs.data.clone(), args.mock.is_some()) {
                agent.set_pressings_server(start);
            }
            agent.set_pressings_folder(dirs.data);
        }
        None => eprintln!("[acp: guidance unavailable: no home directory is configured]"),
    }
    Ok(messages)
}

/// A new saved conversation, or the one called `resume` with what is in it.
async fn attach_store(
    agent: &mut Agent,
    database: PathBuf,
    root: &Path,
    resume: Option<String>,
) -> Result<Vec<Message>, OpenError> {
    let root = root.to_path_buf();
    let opened = tokio::task::spawn_blocking(move || -> Result<_, OpenError> {
        let store = Store::open(database).map_err(|error| failed(error.code(), error))?;
        let take = resume.map(|id| recode_agent::check_reopen(&store, &root, &id));
        let take = take.transpose().map_err(reopen_error)?;
        Ok((Arc::new(store), take))
    });
    let (store, take) = opened
        .await
        .map_err(|error| failed("store_unavailable", error))??;
    let id = take.as_ref().map(ToString::to_string);
    let attached = agent.attach_store(store.clone(), id).await;
    let Some(take) = take else {
        return attached.map(|_| Vec::new()).map_err(agent_error);
    };
    // Another process can have been quicker, and an old conversation can hold what this version
    // would not send: the saved session is there and cannot go on.
    attached.map_err(|error| OpenError::Refused {
        code: error.code(),
        message: error.to_string(),
    })?;
    let shown = recode_agent::shown_messages(store, take).await;
    shown.map_err(agent_error)
}

fn reopen_error(error: ReopenError) -> OpenError {
    let message = error.to_string();
    match error {
        ReopenError::Unknown(_) => OpenError::Unknown(message),
        ReopenError::Store(error) => failed(error.code(), message),
        refused => OpenError::Refused {
            code: refused.code(),
            message,
        },
    }
}
