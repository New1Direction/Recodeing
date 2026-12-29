//! Opening another project folder in a running dashboard, and what goes along with it.

use crate::{DashboardConfig, Shared, project_settings, session};
use axum::http::HeaderMap;
use recode_core::paths::Dirs;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, PoisonError},
};

/// The provider and model for helper agents. `None` for each means the main one.
pub(crate) type Helper = (Option<String>, Option<String>);

/// The models the dashboard hands to the agent.
#[derive(Debug, Clone, Default)]
pub(crate) struct RoutingSelectionState {
    pub(crate) provider: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) subagent_provider: Option<String>,
    pub(crate) subagent_model: Option<String>,
    /// Whether the person chose the helper, with `--pair` or in the dashboard. It then stays when
    /// another project is opened. One that the settings name is that project's.
    pub(crate) helper_chosen: bool,
}

impl RoutingSelectionState {
    pub(crate) fn at_start(config: &DashboardConfig, dirs: Option<&Dirs>) -> Self {
        let subagent_provider = config.initial_subagent_provider.clone();
        let subagent_model = config.initial_subagent_model.clone();
        let from_env = dirs.is_none().then(|| Dirs::from_env().ok()).flatten();
        let named = named_helper(dirs.or(from_env.as_ref()), &config.project);
        Self {
            provider: config.intro.provider.clone(),
            model: config.intro.model.clone(),
            helper_chosen: subagent_model.is_some()
                && (&subagent_provider, &subagent_model) != (&named.0, &named.1),
            subagent_provider,
            subagent_model,
        }
    }

    /// The models of the chat that a request is about. Without one they are those that were chosen last.
    pub(crate) async fn of_request(state: &Shared, headers: &HeaderMap) -> Self {
        if let Some(chat) = session::chats::asked_for(state, headers) {
            return chat.models().await;
        }
        let chosen = state.routing_state.lock();
        chosen.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// What the person picked in the dashboard, which can be none.
    pub(crate) fn choose_helper(&mut self, helper: Helper) {
        (self.subagent_provider, self.subagent_model) = helper;
        self.helper_chosen = true;
    }
}

/// The helper that the person's settings and those of a project they trust name.
fn named_helper(dirs: Option<&Dirs>, project: &Path) -> Helper {
    let ui = project_settings::applied(dirs, project).map(|applied| applied.settings.ui);
    ui.map(|ui| (ui.subagent_provider, ui.subagent_model))
        .unwrap_or_default()
}

/// Go on in `folder`, with a new conversation.
pub(crate) async fn open_project(state: &Arc<Shared>, folder: PathBuf) {
    if let Ok(mut guard) = state.project_dir.write() {
        guard.clone_from(&folder);
    }
    let dirs = state.resolve_dirs();
    let named = tokio::task::spawn_blocking(move || named_helper(dirs.as_ref(), &folder)).await;
    let helper = match state.routing_state.lock() {
        Ok(mut routing) if !routing.helper_chosen => named.ok().inspect(|helper| {
            (routing.subagent_provider, routing.subagent_model) = helper.clone();
        }),
        _ => None,
    };
    if let Some(manager) = state.live_manager.clone() {
        if let Some(helper) = helper {
            manager.set_helper(helper).await;
        }
        let _ = manager.start_fresh_take(state).await;
    }
}
