//! Starting the full-screen terminal with a conversation's agent.

use crate::args::Args;
use crate::model_list::ModelLists;
use crate::permissions::Permissions;
use crate::prompt_context::{PromptContext, add_context};
use crate::providers::Connection;
use crate::{model_switch, update_check};
use anyhow::Result;
use recode_agent::Agent;
use recode_core::CancellationToken;
use recode_core::config::Settings;
use recode_core::paths::Dirs;
use recode_ext::own_servers;
use recode_tui::AccessHook;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the screen shows when it opens.
pub(crate) struct Opening {
    pub(crate) context: Option<PromptContext>,
    pub(crate) notices: Vec<String>,
    /// What `/access` does.
    pub(crate) access: AccessHook,
    /// Cancelled when the program is asked to end.
    pub(crate) stop: CancellationToken,
}

pub(crate) async fn run(
    agent: &mut Agent,
    args: &Args,
    settings: &Settings,
    modes: &Permissions,
    connection: &Connection,
    cwd: &Path,
    opening: Opening,
) -> Result<()> {
    let mut notices = opening.notices;
    if let Ok(dirs) = Dirs::from_env()
        && let Some(notice) = update_check::check_on_startup(
            &dirs,
            env!("CARGO_PKG_VERSION"),
            std::env::current_exe().ok().as_deref(),
            settings.ui.check_updates,
            true,
            args.mock.is_some(),
        )
    {
        notices.push(format!("[{notice}]"));
    }
    let initial_context = if opening.context.is_some() {
        let with_ctx = add_context("", opening.context)?;
        let trimmed = with_ctx.trim().to_owned();
        (!trimmed.is_empty()).then_some(trimmed)
    } else {
        None
    };
    let tui_provider = connection.provider.connection().to_owned();
    let tui_model = connection.model.clone();
    let gate_label = modes.gate.label();
    let (tui_theme, available_themes) = if let Ok(dirs) = Dirs::from_env() {
        let set = recode_ext::themes::discover(&dirs, Some(cwd));
        let active = set.resolve(settings.ui.theme.as_deref());
        let all = set.themes.into_iter().map(|t| t.theme).collect();
        (active, all)
    } else {
        (
            recode_core::theme::ThemePack::builtin_default(),
            recode_core::theme::builtin_themes(),
        )
    };
    let lists = ModelLists::start(settings, args.mock.is_none());
    let socket = mcp_socket(args);
    // Whoever reaches it can press keys here, so commands are kept from it.
    let _record = match (&socket, Dirs::from_env()) {
        (Some(socket), Ok(dirs)) => {
            let server = own_servers::Server::Socket(socket.clone());
            Some(own_servers::record(&dirs.own_servers_dir(), &server)?)
        }
        _ => None,
    };
    recode_tui::run(
        agent,
        recode_tui::TuiConfig {
            available_models: lists.rows(&tui_provider, &tui_model),
            model_list: lists.hook(),
            model: tui_model,
            provider: tui_provider,
            gate_mode: gate_label.into(),
            booth: Some(modes.booth.label().to_owned()),
            network: modes.shown_network().map(str::to_owned),
            show_thinking: args.thinking || settings.ui.show_thinking,
            initial_context,
            startup_notices: notices,
            theme: tui_theme,
            available_themes,
            checklist_path: args.checklist_in(cwd),
            mcp_socket: socket,
            unplugged: args.unplugged,
            access: opening.access,
            model_switcher: model_switch::build_tui_hook(
                settings.clone(),
                args.mock.as_ref().map(|_| Arc::clone(&connection.provider)),
            ),
            web_teleporter: model_switch::build_web_teleport_hook(cwd.to_owned()),
            has_dashboard: crate::optional::Feature::Dashboard.is_built(),
            stop: opening.stop,
        },
    )
    .await
    .map_err(|error| anyhow::anyhow!("{error}"))
}

/// Where other programs reach the screen, when a flag asks for that.
fn mcp_socket(args: &Args) -> Option<PathBuf> {
    args.mcp_socket.clone().or_else(|| {
        if args.mcp {
            Some(
                Dirs::from_env()
                    .map(|d| {
                        d.cache
                            .join("run")
                            .join(format!("tui-{}.sock", std::process::id()))
                    })
                    .unwrap_or_else(|_| {
                        std::env::temp_dir().join(format!("recode-tui-{}.sock", std::process::id()))
                    }),
            )
        } else {
            None
        }
    })
}
