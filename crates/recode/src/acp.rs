//! `recode acp`: Recodeing as an Agent Client Protocol agent for editors. The protocol is served
//! by the `recode-acp` crate; this module builds each session's agent the way a terminal run
//! does, from the person's settings and these flags.

use super::{
    BoothArg, GateArg, ProviderArg, build_gate_settings, default_protected_paths,
    make_provider_with_settings, press, resolve_model, run_setup,
};
use anyhow::Result;
use clap::Args;
use recode_acp::{BoxFuture, OpenError, OpenedSession, SessionFactory};
use recode_agent::Agent;
use recode_agent::budget::{RunBudget, RunLimits};
use recode_core::config::{GateMode, Settings, WebSearchBackend};
use recode_core::paths::Dirs;
use recode_core::{Coded, ServerTool};
use recode_ext::settings::{self, LoadedSettings};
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
    /// AI provider, selected explicitly.
    #[arg(long, value_enum, default_value = "anthropic")]
    provider: ProviderArg,
    /// Model ID. Can also be set with RECODE_MODEL.
    #[arg(long, env = "RECODE_MODEL")]
    model: Option<String>,
    /// Use a local recode-mock@v1 script instead of an AI provider.
    #[arg(long, value_name = "FILE")]
    mock: Option<PathBuf>,
    /// Permissions. `ask` (the default here) sends each action that changes something to the
    /// editor for approval; `free` asks nothing.
    #[arg(long, value_enum, default_value = "ask")]
    gate: GateArg,
    /// Command sandbox: off, auto (report fallback), or required (fail closed).
    #[arg(long, value_enum, default_value = "off")]
    booth: BoothArg,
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
        return run_setup(false).await;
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
        let settings = Dirs::from_env()
            .ok()
            .map(|dirs| settings::load(&dirs, None, None))
            .transpose()
            .map_err(|error| format!("Your settings could not be read: {error}"))?;
        let (settings, _) = trusted(settings.as_ref()).map_err(|error| error.to_string())?;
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

/// The settings a project may not override removed, and the keys that were ignored.
fn trusted(loaded: Option<&LoadedSettings>) -> Result<(Settings, Vec<String>), OpenError> {
    match loaded {
        Some(loaded) => loaded
            .without_project_authority()
            .map_err(|error| failed(error.code(), error)),
        None => Ok((Settings::default(), Vec::new())),
    }
}

/// The provider and model these flags and settings name, or why there is none.
fn model_for(
    args: &AcpArgs,
    settings: &Settings,
) -> Result<(Arc<dyn recode_core::Provider>, String)> {
    let provider = make_provider_with_settings(args.provider, args.mock.as_deref(), settings)?;
    let model = resolve_model(args.model.clone(), args.provider, args.mock.is_some())?;
    Ok((provider, model))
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
    let loaded = dirs
        .as_ref()
        .map(|dirs| settings::load(dirs, Some(&root), None))
        .transpose()
        .map_err(|error| failed(error.code(), error))?;
    let (settings, ignored) = trusted(loaded.as_ref())?;
    if !ignored.is_empty() {
        eprintln!(
            "[acp: ignored from this project's .recode/settings.json: {}. A project cannot set these; put them in your own settings file if you want them.]",
            ignored.join(", ")
        );
    }
    let (provider, model) =
        model_for(&args, &settings).map_err(|error| OpenError::NoModel(format!("{error:#}")))?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.clone());
    let mut agent = Agent::new(provider, model, &root, &home).map_err(agent_error)?;
    configure(&mut agent, &args, &settings, loaded.as_ref(), &root)?;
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
    settings: &Settings,
    loaded: Option<&LoadedSettings>,
    root: &Path,
) -> Result<(), OpenError> {
    let explicit = |path: &[&str]| loaded.is_some_and(|loaded| loaded.origin_of(path).is_some());
    agent.set_show_thinking(
        args.thinking || (explicit(&["ui", "show_thinking"]) && settings.ui.show_thinking),
    );
    agent.set_stream_deltas(true);
    agent.set_redact_prose(true);
    agent.set_offer_choices(false);
    if args.mock.is_none()
        || explicit(&["bounce", "enabled"])
        || explicit(&["bounce", "threshold_percent"])
    {
        agent.set_bounce(settings.bounce.clone());
    }
    agent.set_max_parallel_tools(
        usize::try_from(settings.limits.max_parallel_tools).unwrap_or(DEFAULT_PARALLEL_TOOLS),
    );
    if explicit(&["web", "search"]) && settings.web.search == WebSearchBackend::Provider {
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
    let mode = match args.gate {
        GateArg::Free => GateMode::Free,
        GateArg::Workspace | GateArg::Dev => GateMode::Workspace,
        GateArg::Ask => GateMode::Ask,
    };
    agent
        .set_gate_settings(build_gate_settings(
            &settings.gate,
            mode,
            args.gate,
            false,
            args.no_push,
        ))
        .map_err(agent_error)?;
    let launcher = std::env::current_exe().map_err(|error| {
        failed(
            "launcher_unavailable",
            format!("cannot find recode: {error}"),
        )
    })?;
    agent.set_execution_options(ExecutionOptions {
        booth: match args.booth {
            BoothArg::Off => Booth::Off,
            BoothArg::Auto => Booth::Auto,
            BoothArg::Required => Booth::Required,
        },
        launcher: Some(launcher),
        protected_paths: default_protected_paths(root, settings.booth.protect_git_dir),
        read_allowed: None,
        vm: None,
        cancel: None,
        fast_build_tools: false,
        skip_shell_change_report: !settings.booth.report_shell_changes,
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
