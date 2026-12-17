//! 1-click "+ Add Project" onboarding and active project switching for Rebot Home.
//!
//! Clones a GitHub repo (or attaches an existing folder) into `~/projects/<slug>`,
//! auto-provisions its Project Rebot with hard spend caps and inherited phone alerts,
//! and switches the active workspace so both desktop and mobile users never need SSH.

use crate::bots_api::{blocking, guard, parse, read_allowed};
use crate::bots_cloud_api::puck_api::active_routing_for;
use crate::{Shared, json_response};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_bots::cloud_model::{
    CloudConfig, DeliveryMode, DeployAdapterKind, NotifyConfig, NotifyFormat,
};
use recode_bots::commands;
use recode_bots::model::{Bot, BotState, NewBot};
use recode_bots::notify;
use recode_bots::store::bots::{self, BotUpdate};
use recode_ext::settings;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const MAX_RECENT_WORKSPACES: usize = 12;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RepoSpec {
    Remote {
        clone_url: String,
        slug: String,
        is_github: bool,
        display: String,
    },
    Local {
        path: PathBuf,
        slug: String,
    },
}

fn sanitize_slug(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return None;
    }
    let slug: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches(['.', '-']).to_owned();
    if slug.is_empty() || slug == "." || slug == ".." || slug.contains("..") {
        return None;
    }
    Some(slug)
}

fn valid_github_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 100
        && !seg.starts_with('-')
        && seg != "."
        && seg != ".."
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub(crate) fn parse_repo_spec(raw: &str) -> Result<RepoSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 300 {
        return Err(
            "Enter a GitHub repo (owner/name or https://...) or a local folder path.".into(),
        );
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Repository input contains invalid characters.".into());
    }

    // Local absolute or ~/ path
    if trimmed.starts_with('/') || trimmed.starts_with("~/") {
        let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or_else(|| "HOME is not set on this host.".to_owned())?;
            home.join(rest)
        } else {
            PathBuf::from(trimmed)
        };
        let slug = expanded
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(sanitize_slug)
            .ok_or_else(|| "Choose a specific project folder path.".to_owned())?;
        return Ok(RepoSpec::Local {
            path: expanded,
            slug,
        });
    }

    if trimmed.chars().any(char::is_whitespace) || trimmed.starts_with('-') {
        return Err("Repository URL must not contain spaces or start with '-'.".into());
    }

    // Explicit HTTPS URL
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let (host, path) = rest
            .split_once('/')
            .ok_or_else(|| "HTTPS repo URL must include a repository path.".to_owned())?;
        if host.is_empty() || path.trim_matches('/').is_empty() {
            return Err("HTTPS repo URL must include host and repository name.".into());
        }
        let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        let slug = sanitize_slug(last)
            .ok_or_else(|| "Could not derive a clean folder name from repo URL.".to_owned())?;
        let is_github = host.eq_ignore_ascii_case("github.com");
        let clone_url = if trimmed.ends_with(".git") {
            trimmed.to_owned()
        } else {
            format!("{}.git", trimmed.trim_end_matches('/'))
        };
        return Ok(RepoSpec::Remote {
            clone_url,
            slug,
            is_github,
            display: trimmed.trim_end_matches(".git").to_owned(),
        });
    }

    // GitHub owner/repo shorthand
    let parts: Vec<&str> = trimmed.trim_matches('/').split('/').collect();
    if parts.len() == 2 && valid_github_segment(parts[0]) && valid_github_segment(parts[1]) {
        let owner = parts[0];
        let repo = parts[1].trim_end_matches(".git");
        let slug = sanitize_slug(repo).ok_or_else(|| "Invalid repository name.".to_owned())?;
        return Ok(RepoSpec::Remote {
            clone_url: format!("https://github.com/{owner}/{repo}.git"),
            slug,
            is_github: true,
            display: format!("{owner}/{repo}"),
        });
    }

    Err("Enter `owner/repo`, an `https://` Git URL, or an existing folder path.".into())
}

fn projects_root_dir() -> Result<PathBuf, String> {
    if let Some(custom) = std::env::var_os("RECODE_PROJECTS_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(custom));
    }
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set on this host.".to_owned())?;
    Ok(home.join("projects"))
}

fn is_too_broad(canonical: &Path) -> bool {
    if canonical.parent().is_none() {
        return true;
    }
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|h| std::fs::canonicalize(h).ok())
    {
        return canonical == home || home.starts_with(canonical);
    }
    false
}

fn probe_gh_auth() -> (bool, Option<String>) {
    let Ok(out) = Command::new("gh").args(["auth", "status"]).output() else {
        return (false, None);
    };
    if !out.status.success() {
        return (false, None);
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let user = combined.lines().find_map(|line| {
        let idx = line.find("account ")?;
        let rest = &line[idx + "account ".len()..];
        rest.split_whitespace().next().map(|s| s.to_owned())
    });
    (true, user)
}

fn clone_into(clone_url: &str, dest: &Path, is_github: bool) -> Result<(), String> {
    if dest.join(".git").exists() {
        return Ok(());
    }
    if dest.exists() {
        return Err(format!(
            "Folder {} already exists and is not a Git repository.",
            dest.display()
        ));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create projects directory: {e}"))?;
    }

    // Prefer `gh repo clone` when signed in so private GitHub repos clone cleanly without prompts.
    let gh_ok = is_github && probe_gh_auth().0;
    let output = if gh_ok {
        Command::new("gh")
            .args(["repo", "clone", clone_url])
            .arg(dest)
            .args(["--", "--depth", "1"])
            .output()
    } else {
        Command::new("git")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["clone", "--depth", "1", "--", clone_url])
            .arg(dest)
            .output()
    }
    .map_err(|e| format!("Could not run git clone: {e}"))?;

    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.contains("Authentication failed")
        || stderr.contains("could not read Username")
        || stderr.contains("Repository not found")
    {
        return Err(
            "Private repo or repo not found. Run `gh auth login` on your box once to access private GitHub repos."
                .into(),
        );
    }
    Err(if stderr.is_empty() {
        "Git clone failed.".into()
    } else {
        format!("Git clone failed: {stderr}")
    })
}

async fn switch_active_workspace(state: &Arc<Shared>, canonical: PathBuf) {
    let canonical_str = canonical.to_string_lossy().into_owned();
    let prev_str = state.current_project().to_string_lossy().into_owned();
    let dirs_opt = state.resolve_dirs();

    let _ = tokio::task::spawn_blocking(move || {
        let Some(dirs) = dirs_opt else { return };
        let mut recent = settings::load(&dirs, None, None)
            .map(|l| l.merged_untrusted().ui.recent_workspaces.clone())
            .unwrap_or_default();
        recent.retain(|p| p != &canonical_str && p != &prev_str);
        if prev_str != canonical_str && PathBuf::from(&prev_str).is_dir() {
            recent.insert(0, prev_str);
        }
        recent.insert(0, canonical_str);
        recent.truncate(MAX_RECENT_WORKSPACES);
        if let Ok(val) = serde_json::to_value(&recent) {
            let _ = settings::write_setting(
                &dirs.settings_file(),
                &["ui", "recent_workspaces"],
                Some(&val),
            );
        }
    })
    .await;

    if let Ok(mut guard) = state.project_dir.write() {
        *guard = canonical;
    }
    if let Ok(mut cp_guard) = state.checkpoints.lock() {
        cp_guard.clear();
    }
    if let Some(manager) = state.live_manager.clone() {
        let _ = manager.start_fresh_take(state).await;
    }
}

fn project_summary(bot: &Bot, active_path: &str) -> Value {
    let cap_usd = bot
        .cloud
        .orbd
        .max_micro_usd_per_task
        .map(|m| (m as f64) / 1_000_000.0)
        .unwrap_or(5.0);
    json!({
        "bot_id": bot.id,
        "name": bot.name,
        "project_path": bot.project_path,
        "repos": bot.repos,
        "active": bot.project_path == active_path,
        "spend_cap_usd": cap_usd,
        "delivery_mode": bot.cloud.delivery.mode.as_str(),
        "alerts_enabled": bot
            .cloud
            .notify
            .url_env
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
    })
}

/// `GET /api/bots/cloud/projects` — list configured projects, active workspace, and `gh` status.
pub(crate) async fn list_projects(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    guard!(read_allowed(&state, &headers));
    let current = state.current_project().display().to_string();
    let projects_dir = projects_root_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let (gh_authenticated, gh_user) = tokio::task::spawn_blocking(probe_gh_auth)
        .await
        .unwrap_or((false, None));

    blocking(&state, move |conn| {
        let live_bots: Vec<Bot> = bots::list(conn)?
            .into_iter()
            .filter(|b| b.state != BotState::Archived)
            .collect();
        let projects: Vec<Value> = live_bots
            .iter()
            .map(|b| project_summary(b, &current))
            .collect();
        Ok(json!({
            "current_project": current,
            "projects_dir": projects_dir,
            "gh_authenticated": gh_authenticated,
            "gh_user": gh_user,
            "projects": projects,
        }))
    })
    .await
}

#[derive(Deserialize)]
struct AddProjectBody {
    repo: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    spend_cap_usd: Option<f64>,
    #[serde(default)]
    delivery_mode: Option<String>,
    #[serde(default)]
    switch_active: Option<bool>,
}

fn parse_delivery_mode(raw: Option<&str>) -> DeliveryMode {
    match raw.map(str::trim).unwrap_or("pr_only") {
        "staged_promote" => DeliveryMode::StagedPromote,
        "auto_deploy" => DeliveryMode::AutoDeploy,
        _ => DeliveryMode::PrOnly,
    }
}

/// `POST /api/bots/cloud/projects` — clone a GitHub repo or attach a local folder, create its
/// Rebot with hard spend caps & inherited phone alerts, and optionally switch to it immediately.
pub(crate) async fn add_project(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req: AddProjectBody = guard!(parse(&state, &headers, &body));
    let spec = match parse_repo_spec(&req.repo) {
        Ok(s) => s,
        Err(msg) => {
            return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg }));
        }
    };

    let (canonical, slug, repo_display) = match spec {
        RepoSpec::Local { path, slug } => {
            let Ok(canon) = std::fs::canonicalize(&path) else {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": format!("Folder does not exist: {}", path.display()) }),
                );
            };
            if !canon.is_dir() || is_too_broad(&canon) {
                return json_response(
                    &state,
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "Choose a specific project directory (not / or your home folder)." }),
                );
            }
            (canon, slug, None)
        }
        RepoSpec::Remote {
            clone_url,
            slug,
            is_github,
            display,
        } => {
            let root = match projects_root_dir() {
                Ok(r) => r,
                Err(msg) => {
                    return json_response(
                        &state,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": msg }),
                    );
                }
            };
            let dest = root.join(&slug);
            let url_for_clone = clone_url.clone();
            let dest_for_clone = dest.clone();
            let cloned = tokio::task::spawn_blocking(move || {
                clone_into(&url_for_clone, &dest_for_clone, is_github)
            })
            .await;
            match cloned {
                Ok(Ok(())) => {}
                Ok(Err(msg)) => {
                    return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg }));
                }
                Err(e) => {
                    return json_response(
                        &state,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": format!("Clone task failed: {e}") }),
                    );
                }
            }
            let canon = std::fs::canonicalize(&dest).unwrap_or(dest);
            (canon, slug, Some(display))
        }
    };

    let display_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&slug)
        .to_owned();
    let spend_usd = req.spend_cap_usd.unwrap_or(5.0).clamp(0.5, 100.0);
    let max_micro_usd = (spend_usd * 1_000_000.0).round() as u64;
    let delivery_mode = parse_delivery_mode(req.delivery_mode.as_deref());
    let switch_active = req.switch_active.unwrap_or(true);
    let project_path = canonical.display().to_string();
    let (_, provider, model) = active_routing_for(&state);

    let canonical_for_switch = canonical.clone();
    let project_path_for_db = project_path.clone();
    let resp = blocking(&state, move |conn| {
        let existing_bots = bots::list(conn)?;
        // Inherit configured phone alert settings from existing bots or cloud.env.
        let inherited_notify = existing_bots
            .iter()
            .find(|b| {
                b.cloud
                    .notify
                    .url_env
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
            })
            .map(|b| b.cloud.notify.clone())
            .or_else(|| {
                notify::read_cloud_env_var("RECODE_NOTIFY_URL").map(|_| NotifyConfig {
                    url_env: Some("RECODE_NOTIFY_URL".into()),
                    token_env: notify::read_cloud_env_var("RECODE_NOTIFY_TOKEN")
                        .map(|_| "RECODE_NOTIFY_TOKEN".into()),
                    format: NotifyFormat::Ntfy,
                    dashboard_url: None,
                })
            })
            .unwrap_or_default();

        let apply_cloud_prefs = |cloud: &mut CloudConfig| {
            cloud.orbd.max_micro_usd_per_task = Some(max_micro_usd);
            if let Some(day) = cloud.orbd.max_micro_usd_per_day
                && day < max_micro_usd
            {
                cloud.orbd.max_micro_usd_per_day = Some(max_micro_usd);
            }
            cloud.delivery.mode = delivery_mode;
            if delivery_mode != DeliveryMode::PrOnly
                && cloud.delivery.adapter == DeployAdapterKind::None
            {
                cloud.delivery.adapter = DeployAdapterKind::Vercel;
                if cloud.delivery.token_env.is_none() {
                    cloud.delivery.token_env = Some("VERCEL_TOKEN".into());
                }
            }
        };

        let bot = if let Some(found) = existing_bots
            .into_iter()
            .find(|b| b.state != BotState::Archived && b.project_path == project_path_for_db)
        {
            let mut cloud = found.cloud.clone();
            apply_cloud_prefs(&mut cloud);
            if cloud.notify.url_env.is_none() && inherited_notify.url_env.is_some() {
                cloud.notify = inherited_notify;
            }
            let update = BotUpdate {
                name: Some(display_name),
                cloud: Some(cloud),
                ..BotUpdate::default()
            };
            commands::update_bot(conn, &found.id, &update)?
        } else {
            let mut cloud = CloudConfig::default();
            apply_cloud_prefs(&mut cloud);
            cloud.notify = inherited_notify;
            let mut new = NewBot {
                name: display_name,
                responsibility:
                    "Project assistant: coordinate tasks, preview links and always-on apps.".into(),
                project_path: project_path_for_db.clone(),
                repos: repo_display.into_iter().collect(),
                cloud: Some(cloud),
                ..NewBot::default()
            };
            new.model.provider = provider;
            new.model.model = model;
            commands::create_bot(conn, &new)?
        };

        Ok(json!({
            "project": project_summary(&bot, &project_path_for_db),
            "bot": bot,
            "switched": switch_active,
        }))
    })
    .await;

    if resp.status().is_success() && switch_active {
        switch_active_workspace(&state, canonical_for_switch).await;
    }
    resp
}

/// `POST /api/bots/cloud/projects/{bot_id}/activate` — switch active workspace to a Bot's project.
pub(crate) async fn activate_project(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let _: Value = guard!(parse(&state, &headers, &body));
    let Some(runtime) = state.bots.clone() else {
        return json_response(
            &state,
            StatusCode::NOT_FOUND,
            json!({ "error": "Bots are not enabled." }),
        );
    };
    let bot_res = tokio::task::spawn_blocking(move || {
        let conn = runtime.open()?;
        bots::get(&conn, &bot_id)
    })
    .await;
    let bot = match bot_res {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => {
            return json_response(
                &state,
                StatusCode::NOT_FOUND,
                json!({ "error": e.to_string() }),
            );
        }
        Err(e) => {
            return json_response(
                &state,
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": e.to_string() }),
            );
        }
    };

    let Ok(canon) = std::fs::canonicalize(&bot.project_path) else {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": format!("Project folder missing on disk: {}", bot.project_path) }),
        );
    };
    if !canon.is_dir() || is_too_broad(&canon) {
        return json_response(
            &state,
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid project directory." }),
        );
    }

    switch_active_workspace(&state, canon).await;
    let active_str = state.current_project().display().to_string();
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "project": project_summary(&bot, &active_str),
            "current_project": active_str,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::{RepoSpec, parse_repo_spec};

    #[test]
    fn parses_github_shorthand_https_and_rejects_flags() {
        assert_eq!(
            parse_repo_spec("New1Direction/pretexter").unwrap(),
            RepoSpec::Remote {
                clone_url: "https://github.com/New1Direction/pretexter.git".into(),
                slug: "pretexter".into(),
                is_github: true,
                display: "New1Direction/pretexter".into(),
            }
        );
        assert_eq!(
            parse_repo_spec("https://github.com/New1Direction/Recodeing").unwrap(),
            RepoSpec::Remote {
                clone_url: "https://github.com/New1Direction/Recodeing.git".into(),
                slug: "Recodeing".into(),
                is_github: true,
                display: "https://github.com/New1Direction/Recodeing".into(),
            }
        );
        assert!(parse_repo_spec("--upload-pack=evil").is_err());
        assert!(parse_repo_spec("http://insecure.example/a/b").is_err());
        assert!(parse_repo_spec("owner/repo;rm -rf /").is_err());
    }
}
