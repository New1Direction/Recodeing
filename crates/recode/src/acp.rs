//! `recode acp`: Recodeing as an Agent Client Protocol agent for editors. The protocol is served
//! by the `recode-acp` crate; this module builds each session's agent the way a terminal run
//! does: the settings it acts on are the trusted ones ([`LoadedSettings::applied`]), and the
//! permission mode and booth are resolved by the same rules (flag, then the person's own
//! settings file, then `ask` and `required`).
//!
//! An ACP session can always ask: each question goes to the editor as
//! `session/request_permission`. So the `approval_unavailable` refusal, meant for runs that
//! cannot ask, does not apply here.

use super::permissions::{self, Permissions, UserChoice};
use super::{
    BoothArg, GateArg, ProviderArg, booth_git, build_gate_settings, make_provider_with_settings,
    press, project_notices, resolve_model, run_setup, saved_default,
};
use anyhow::Result;
use clap::Args;
use recode_acp::{BoxFuture, OpenError, OpenedSession, SessionFactory};
use recode_agent::Agent;
use recode_agent::budget::{RunBudget, RunLimits};
use recode_core::config::{GateMode, Settings, WebSearchBackend};
use recode_core::paths::Dirs;
use recode_core::{Coded, ServerTool};
use recode_ext::settings::{self, AppliedSettings, LoadedSettings, ProjectSettingsTrust};
use recode_store::Store;
use recode_tools::{Booth, ExecutionOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Output tokens asked for per model request when a spend ceiling needs a budget, as in a
/// terminal run.
const OUTPUT_PER_REQUEST: u32 = 8192;
/// Read-only tools run at most this many at a time unless the settings say otherwise.
const DEFAULT_PARALLEL_TOOLS: usize = 8;

#[derive(Args, Clone, Debug)]
pub(super) struct AcpArgs {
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
    /// file, then `ask`: each action that changes something goes to the editor for approval.
    #[arg(long, value_enum)]
    gate: Option<GateArg>,
    /// Command sandbox: off, auto or required. Without it, `booth.mode` in your own settings
    /// file, then `required`.
    #[arg(long, value_enum)]
    booth: Option<BoothArg>,
    /// Hard-block `git push` commands.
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

pub(super) async fn run(args: AcpArgs) -> Result<()> {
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
                .and_then(|loaded| loaded.applied(ProjectSettingsTrust::NotTrusted))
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
        Box::pin(async move { open(args, cwd).await })
    }
}

fn failed(code: &'static str, message: impl std::fmt::Display) -> OpenError {
    OpenError::Failed {
        code,
        message: message.to_string(),
    }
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
}

impl SessionSettings {
    fn load(dirs: Option<&Dirs>, root: &Path) -> Result<Self, OpenError> {
        let Some(dirs) = dirs else {
            return Ok(Self {
                loaded: None,
                applied: None,
            });
        };
        let loaded =
            settings::load(dirs, Some(root), None).map_err(|error| failed(error.code(), error))?;
        let applied = recode_mcp::trust::applied_settings(dirs, root, &loaded)
            .map_err(|error| failed(error.code(), error))?;
        for notice in project_notices(&applied) {
            eprintln!("[acp: {}]", super::terminal_safe(&notice));
        }
        Ok(Self {
            loaded: Some(loaded),
            applied: Some(applied),
        })
    }

    fn settings(&self) -> Settings {
        self.applied
            .as_ref()
            .map(|applied| applied.settings.clone())
            .unwrap_or_default()
    }

    /// Whether a value at `path` was written by a file that was applied, rather than being a
    /// default nobody wrote.
    fn is_set(&self, path: &[&str]) -> bool {
        self.applied
            .as_ref()
            .is_some_and(|applied| applied.is_set(path))
    }
}

async fn open(args: AcpArgs, cwd: PathBuf) -> Result<OpenedSession, OpenError> {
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
    let settings = loaded.settings();
    let perms = permissions::resolve(
        false,
        args.gate,
        args.booth,
        UserChoice::from_settings(loaded.loaded.as_ref(), &settings),
    )
    .map_err(|error| failed("gate_mode_unsupported", format!("{error:#}")))?;
    perms
        .host_network_check()
        .map_err(|error| failed("booth_network_unsupported", format!("{error:#}")))?;
    eprintln!("[acp: {}]", perms.summary());
    if let Some(notice) = perms.host_booth_notice() {
        eprintln!("[acp: {}]", super::terminal_safe(&notice));
    }
    let (provider, model) =
        model_for(&args, &settings).map_err(|error| OpenError::NoModel(format!("{error:#}")))?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.clone());
    let mut agent = Agent::new(provider, model, &root, &home).map_err(agent_error)?;
    configure(&mut agent, &args, &loaded, &perms, &root, &home)?;
    match dirs.clone() {
        Some(user_dirs) => {
            agent.enable_riff_commands(user_dirs, loaded.settings().riff_dirs.clone());
        }
        None => eprintln!("[acp: riffs cannot be run by name: your user folders are not set]"),
    }
    let session_id = attach(&mut agent, &args, dirs).await?;
    Ok(OpenedSession {
        agent,
        root,
        session_id,
    })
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
    let settings = loaded.settings();
    let writable_roots = perms
        .booth_writable(&settings.booth.writable, home)
        .map_err(|error| failed("booth_writable_invalid", format!("{error:#}")))?;
    agent.set_show_thinking(
        args.thinking || (loaded.is_set(&["ui", "show_thinking"]) && settings.ui.show_thinking),
    );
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
    agent.set_max_parallel_tools(
        usize::try_from(settings.limits.max_parallel_tools).unwrap_or(DEFAULT_PARALLEL_TOOLS),
    );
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
    let mode = match perms.gate {
        GateArg::Free => GateMode::Free,
        GateArg::Workspace | GateArg::Dev => GateMode::Workspace,
        GateArg::Ask => GateMode::Ask,
    };
    let (output_head_bytes, output_tail_bytes, overflow_log_dir) =
        crate::resolve_output_options(&settings.tools, None);
    let gate = build_gate_settings(&settings.gate, mode, perms.gate, false, args.no_push, false);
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
        booth: match perms.booth {
            BoothArg::Off => Booth::Off,
            BoothArg::Auto => Booth::Auto,
            BoothArg::Required => Booth::Required,
        },
        launcher: Some(launcher),
        protected_paths: booth_git::protected_paths(root, settings.booth.protect_git_dir),
        network: perms.network,
        writable_roots,
        // The agent sets these for each command from the gate (`deny_secret_reads`).
        unreadable_paths: Vec::new(),
        fast_build_tools: false,
        skip_shell_change_report: !settings.booth.report_shell_changes,
        booth_unavailable_hint: perms.booth_unavailable_hint(),
        output_head_bytes,
        output_tail_bytes,
        overflow_log_dir,
        // Everything else keeps its default; the agent sets what one call needs.
        ..ExecutionOptions::default()
    });
    Ok(())
}

/// Save the conversation unless `--no-save`, load guidance and Pressings, and return the
/// session id: the saved take's id, or the in-memory one.
async fn attach(
    agent: &mut Agent,
    args: &AcpArgs,
    dirs: Option<Dirs>,
) -> Result<String, OpenError> {
    if !args.no_save {
        let dirs = dirs.clone().ok_or_else(|| {
            failed(
                "no_home",
                "conversations cannot be saved: no home folder is configured; pass --no-save",
            )
        })?;
        let path = dirs.db_file();
        let store = tokio::task::spawn_blocking(move || Store::open(path))
            .await
            .map_err(|error| failed("store_unavailable", error))?
            .map_err(|error| failed(error.code(), error))?;
        agent
            .attach_store(Arc::new(store), None)
            .await
            .map_err(agent_error)?;
        agent.set_memory_dir(recode_tape::memory::resolve_memory_dir(&dirs.data));
    }
    match dirs {
        Some(dirs) => {
            for warning in agent
                .load_guidance_book(dirs.clone())
                .await
                .map_err(agent_error)?
            {
                eprintln!("[acp guidance: {}]", super::terminal_safe(&warning));
            }
            if let Some(start) = press::agent_server(dirs.data.clone(), args.mock.is_some()) {
                agent.set_pressings_server(start);
            }
            agent.set_pressings_folder(dirs.data);
        }
        None => eprintln!("[acp: guidance unavailable: no home directory is configured]"),
    }
    Ok(agent.current_take_id().to_string())
}
