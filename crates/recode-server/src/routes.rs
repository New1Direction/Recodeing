//! Which handler answers which path.

use crate::request_auth::{get_auth, post_auth};
use crate::session_socket::upgrade;
use crate::{
    Shared, appearance_assets, arena_api, attachment_read, automations_api, bots_cloud_api,
    changes_api, chat_visuals_assets, chatgpt_api, claude_agent_api, cli_api, computer_use_api,
    coordinator_api, corrections_api, debugger_api, field_api, files_api, gemini_agent_api,
    history_api, labs, live_ui_css, materials_api, memory_api, model_lists_api, page_files,
    panels_api, permissions_api, plugins_api, pressings_api, provider_detect, providers_api,
    push_api, rbac, router_api, sandbox_api, session, store_api, swarm_assets, toolbox_api,
    trace_vault_api, uphill_api, voice_api, wallpaper_api, workspace_api, worktree_api,
};
use axum::Router;
use axum::routing::{delete, get, post};
use std::sync::Arc;

/// Every route of the dashboard. A module that is an area of its own keeps its routes beside its handlers;
/// the other areas follow here.
pub(crate) fn router(state: Arc<Shared>) -> Router {
    Router::new()
        .merge(page_files::routes())
        .merge(appearance_assets::routes())
        .merge(appearance())
        .merge(climb())
        .merge(session())
        .merge(takes())
        .merge(models())
        .merge(tools())
        .merge(worktree_api::routes())
        .merge(automations())
        .merge(sandbox_and_cli())
        .merge(changes())
        .merge(files())
        .merge(panels_api::routes())
        .merge(plugins_api::routes())
        .merge(coordinator_api::routes())
        .merge(rbac::routes())
        .merge(push_api::routes())
        .merge(voice_api::routes())
        .merge(computer_use_api::routes())
        .merge(corrections_api::routes())
        .merge(debugger_api::routes())
        .merge(workspaces())
        .merge(permissions())
        .merge(traces_and_memory())
        .merge(field_api::routes())
        .merge(session::choices::routes())
        .merge(bots_cloud_api::routes())
        .merge(swarm_assets::swarm_routes())
        .merge(chat_visuals_assets::routes())
        .merge(labs::feature_routes())
        .merge(provider_detect::routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            labs::gate,
        ))
        .with_state(state)
}

/// How the page looks: materials, wallpapers, themes, and saving a style that was picked.
fn appearance() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/live-ui/css", post(live_ui_css::post_css_edit))
        .route(
            "/api/appearance/materials",
            get(materials_api::get_materials)
                .post(materials_api::save_materials)
                .delete(materials_api::delete_materials),
        )
        .route("/wallpaper/t/{ticket}", get(wallpaper_api::serve_ticket))
        .route("/api/wallpapers", get(wallpaper_api::list_wallpapers))
        .route(
            "/api/wallpapers/upload",
            post(wallpaper_api::upload_wallpaper).layer(axum::extract::DefaultBodyLimit::max(
                wallpaper_api::MAX_WALLPAPER_BYTES,
            )),
        )
        .route(
            "/api/wallpapers/selection",
            post(wallpaper_api::save_selection),
        )
        .route(
            "/api/wallpapers/{name}/ticket",
            post(wallpaper_api::create_ticket),
        )
        .route(
            "/api/wallpapers/{name}",
            delete(wallpaper_api::delete_wallpaper),
        )
        .route("/api/themes", get(store_api::get_themes))
        .route("/api/theme", post(store_api::set_theme))
}

/// The Climb panel, which runs `uphill`.
fn climb() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/uphill", get(uphill_api::get_status))
        .route(
            "/api/uphill/run",
            get(uphill_api::get_run).post(uphill_api::post_run),
        )
        .route("/api/uphill/stop", post(uphill_api::post_stop))
        .route("/api/uphill/target", post(uphill_api::post_target))
}

/// The page's socket and its sign-in.
fn session() -> Router<Arc<Shared>> {
    Router::new()
        .route("/session", get(upgrade))
        .route("/api/auth", get(get_auth).post(post_auth))
}

/// Stored conversations.
fn takes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/takes", get(history_api::list_takes))
        .route("/api/takes/new", post(store_api::new_take))
        .route("/api/takes/{id}", get(store_api::get_take))
        .route("/api/takes/{id}/resume", post(store_api::resume_take))
        .route("/api/takes/fork", post(store_api::fork_take))
}

/// Which model answers: the choice, the orchestrator, and the providers' sign-in.
fn models() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/model", post(store_api::switch_model))
        .route(
            "/api/orchestrator/config",
            get(router_api::get_orchestrator_config).post(router_api::set_orchestrator_config),
        )
        .route("/api/orchestrator/route", post(router_api::route_prompt))
        .route("/api/providers", get(providers_api::get_providers))
        .route(
            "/api/providers/connect",
            post(providers_api::connect_provider),
        )
        .route("/api/providers/chatgpt/start", post(chatgpt_api::start))
        .route("/api/providers/chatgpt/status", get(chatgpt_api::status))
        .route("/api/providers/chatgpt/cancel", post(chatgpt_api::cancel))
        .route(
            "/api/providers/claude-agent/status",
            get(claude_agent_api::status),
        )
        .route(
            "/api/providers/claude-agent/connect",
            post(claude_agent_api::connect),
        )
        .route(
            "/api/providers/gemini-agent/status",
            get(gemini_agent_api::status),
        )
        .route(
            "/api/providers/gemini-agent/connect",
            post(gemini_agent_api::connect),
        )
        .route("/api/models/refresh", post(model_lists_api::post_refresh))
        .route(
            "/api/models/custom",
            post(providers_api::manage_custom_model),
        )
        .route(
            "/api/orchestrator/models",
            post(providers_api::set_orchestrator_models),
        )
}

/// Helper agents, the project's toolbox, the inline shell and attachments.
fn tools() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/agents/oracle", post(toolbox_api::run_oracle))
        .route("/api/agents/librarian", post(toolbox_api::run_librarian))
        .route("/api/toolbox", get(toolbox_api::get_toolbox))
        .route("/api/toolbox/run", post(toolbox_api::run_toolbox_tool))
        .route(
            "/api/toolbox/create-starter",
            post(toolbox_api::create_starter),
        )
        .route("/api/shell/exec", post(toolbox_api::exec_inline_shell))
        .route("/api/attachments", post(toolbox_api::save_attachment))
        .route(
            "/api/attachments/{name}",
            get(attachment_read::get_attachment),
        )
}

/// Jobs that run on a schedule.
fn automations() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/automations",
            get(automations_api::list_automations).post(automations_api::save_automation),
        )
        .route(
            "/api/automations/{id}/run",
            post(automations_api::run_automation_now),
        )
        .route(
            "/api/automations/runs/{run_id}/read",
            post(automations_api::mark_run_read),
        )
        .route(
            "/api/automations/{id}",
            delete(automations_api::delete_automation),
        )
}

/// The sandbox, and `recode` commands run from the page.
fn sandbox_and_cli() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/sandbox", get(sandbox_api::get_status))
        .route("/api/sandbox/start", post(sandbox_api::start_sandbox))
        .route("/api/sandbox/exec", post(sandbox_api::exec_sandbox))
        .route("/api/sandbox/stop", post(sandbox_api::stop_sandbox))
        .route("/api/cli/status", get(cli_api::get_status))
        .route("/api/cli/run", post(cli_api::run_cli))
        .route("/api/cli/input", post(cli_api::send_cli_input))
        .route("/api/cli/stop", post(cli_api::stop_cli))
        .route("/api/cli/clear", post(cli_api::clear_cli))
}

/// What changed in the project, its checkpoints, and the way to a pull request.
fn changes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/changes", get(changes_api::get_changes))
        .route(
            "/api/changes/checkpoint",
            post(changes_api::create_checkpoint),
        )
        .route("/api/changes/revert-file", post(changes_api::revert_file))
        .route("/api/changes/revert-hunk", post(changes_api::revert_hunk))
        .route("/api/changes/rewind", post(changes_api::rewind_checkpoint))
        .route("/api/changes/keep", post(changes_api::keep_changes))
        .route("/api/changes/commit", post(changes_api::commit_changes))
        .route("/api/changes/push", post(changes_api::push_changes))
        .route("/api/changes/review", post(changes_api::review_changes))
        .route("/api/changes/pr-status", get(changes_api::get_pr_status))
        .route("/api/changes/pr-create", post(changes_api::create_pr))
        .route("/api/changes/ci-logs", post(changes_api::get_ci_logs))
}

/// The project's files, their graph, and the pages agents published.
fn files() -> Router<Arc<Shared>> {
    Router::new()
        .route("/pressings-view.js", get(pressings_api::view_js))
        .route("/api/files", get(files_api::list_files))
        .route("/api/files/read", post(files_api::read_file))
        .route("/api/pressings/session", post(pressings_api::session))
        .route("/api/files/write", post(files_api::write_file))
        .route("/api/files/delete", post(files_api::delete_file))
        .route("/api/files/rename", post(files_api::rename_file))
        .route("/api/files/search", post(files_api::search_files))
        .route("/api/graph", get(files_api::get_graph))
}

/// Which project is open, what was learned in it, and the arena.
fn workspaces() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/workspaces", get(workspace_api::get_workspaces))
        .route("/api/workspaces/pick", post(workspace_api::pick_workspace))
        .route(
            "/api/workspaces/switch",
            post(workspace_api::switch_workspace),
        )
        .route("/api/dogu/toggle", post(workspace_api::toggle_dogu))
        .route(
            "/api/learn/suggestions",
            get(arena_api::get_learn_suggestions),
        )
        .route("/api/learn/apply", post(arena_api::apply_learn_rules))
        .route("/api/arena/run", post(arena_api::run_arena))
}

/// What an agent may do without asking.
fn permissions() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/permissions",
            get(permissions_api::get_permissions).post(permissions_api::set_permissions),
        )
        .route(
            "/api/gate/config",
            get(permissions_api::get_gate_config).post(permissions_api::set_gate_config),
        )
}

/// The trace vault and the search over earlier takes.
fn traces_and_memory() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/traces/vault", get(trace_vault_api::get_vault_status))
        .route(
            "/api/traces/vault/config",
            post(trace_vault_api::update_vault_config),
        )
        .route(
            "/api/traces/vault/export",
            post(trace_vault_api::export_now),
        )
        .route(
            "/api/traces/vault/download/{filename}",
            get(trace_vault_api::download_bundle),
        )
        .route("/api/memory/status", get(memory_api::get_memory_status))
        .route("/api/memory/backfill", post(memory_api::backfill_memory))
        .route(
            "/api/memory/search",
            post(memory_api::search_memory_endpoint),
        )
}
