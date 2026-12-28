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
use recode_core::Coded;
use recode_core::spend_ceiling::Offered;
use recode_tape::checkout::{command_with_git, git_command};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RepoSpec {
    Remote {
        clone_url: String,
        slug: String,
        is_github: bool,
        /// `owner/name` on GitHub, where the pull requests of its bot go.
        github: Option<String>,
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

    if let Some(address) = trimmed.strip_prefix("https://") {
        return repo_at(address);
    }

    let parts: Vec<&str> = trimmed.trim_matches('/').split('/').collect();
    if let [owner, name] = parts[..]
        && valid_github_segment(owner)
        && valid_github_segment(name)
    {
        return on_github(owner, name, "");
    }

    Err("Enter `owner/repo`, an `https://` Git URL, or an existing folder path.".into())
}

/// The repository at an `address` without its `https://`.
fn repo_at(address: &str) -> Result<RepoSpec, String> {
    // What a browser adds.
    let address = address.split(['?', '#']).next().unwrap_or_default();
    let (place, path) = address
        .split_once('/')
        .ok_or_else(|| "HTTPS repo URL must include a repository path.".to_owned())?;
    if path.contains('@') {
        // Otherwise a part of the login would be taken for the path, and be shown.
        return Err("There is an `@` after the first `/`. In a login, write `/` as `%2F`.".into());
    }
    // A login can stand before the host. Only Git needs it.
    let host = place.rsplit_once('@').map_or(place, |(_, host)| host);
    let login = &place[..place.len() - host.len()];
    let path = path.trim_matches('/');
    if host.is_empty() || path.is_empty() {
        return Err("HTTPS repo URL must include host and repository name.".into());
    }
    if is_github(host) {
        // What comes after the name is a page of the repository.
        let mut parts = path.split('/');
        return match (parts.next(), parts.next()) {
            (Some(owner), Some(name)) => on_github(owner, name, login),
            _ => Err("A GitHub address needs an owner and a repository name.".into()),
        };
    }
    let slug = path.rsplit('/').next().and_then(sanitize_slug);
    let slug =
        slug.ok_or_else(|| "Could not derive a clean folder name from repo URL.".to_owned())?;
    Ok(RepoSpec::Remote {
        clone_url: format!("https://{place}/{path}"),
        slug,
        is_github: false,
        github: None,
    })
}

fn is_github(host: &str) -> bool {
    let host = host.strip_suffix(":443").unwrap_or(host);
    ["github.com", "www.github.com"]
        .iter()
        .any(|own| host.eq_ignore_ascii_case(own))
}

/// `login` is empty, or ends with the `@` that stands before the host.
fn on_github(owner: &str, name: &str, login: &str) -> Result<RepoSpec, String> {
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !valid_github_segment(owner) || !valid_github_segment(name) {
        return Err("Invalid GitHub owner or repository name.".into());
    }
    let slug = sanitize_slug(name).ok_or_else(|| "Invalid repository name.".to_owned())?;
    Ok(RepoSpec::Remote {
        clone_url: format!("https://{login}github.com/{owner}/{name}.git"),
        slug,
        is_github: true,
        github: Some(format!("{owner}/{name}")),
    })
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
    let Ok(out) = command_with_git("gh").args(["auth", "status"]).output() else {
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

/// `said` without the login that `address` has.
fn without_login(said: &str, address: &str) -> String {
    let place = address.split('/').nth(2).unwrap_or_default();
    match place.rsplit_once('@') {
        Some((login, _)) => said.replace(&format!("{login}@"), ""),
        None => said.to_owned(),
    }
}

/// The host and the path of a Git address in one form, for comparing two of them: without a login, a port and `.git`.
/// `git@host:owner/name` is one too.
fn place_of(address: &str) -> Option<String> {
    let (rest, between) = match address.split_once("://") {
        Some((_, rest)) => (rest, '/'),
        None => (address, ':'),
    };
    let (place, path) = rest.split_once(between)?;
    let host = place.rsplit_once('@').map_or(place, |(_, host)| host);
    let host = host.split(':').next().unwrap_or_default();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    Some(if is_github(host) {
        format!("github.com/{}", path.to_ascii_lowercase())
    } else {
        format!("{}/{path}", host.to_ascii_lowercase())
    })
}

/// Whether the repository in `folder` has a remote at `address`.
fn is_a_clone_of(folder: &Path, address: &str) -> bool {
    let remotes = ["config", "--get-regexp", r"^remote\..*\.url$"];
    let known = recode_tape::checkout::git(folder, &remotes).unwrap_or_default();
    let wanted = place_of(address);
    let mut addresses = known.lines().filter_map(|line| line.split_once(' '));
    wanted.is_some() && addresses.any(|(_, address)| place_of(address) == wanted)
}

fn clone_into(clone_url: &str, dest: &Path, is_github: bool) -> Result<(), String> {
    if dest.join(".git").exists() {
        if is_a_clone_of(dest, clone_url) {
            return Ok(());
        }
        // Its bot would work on the files of one repository and open pull requests on another.
        return Err(format!(
            "Folder {} holds another repository. To use that one, add it by its folder. To add this one, move that folder away first.",
            dest.display()
        ));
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
        command_with_git("gh")
            .args(["repo", "clone", clone_url])
            .arg(dest)
            .args(["--", "--depth", "1"])
            .output()
    } else {
        // Not `checkout::git`: it would ask at the terminal of the dashboard for a login.
        git_command()
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["clone", "--depth", "1", "--", clone_url])
            .arg(dest)
            .output()
    }
    .map_err(|e| format!("Could not run git clone: {e}"))?;

    if output.status.success() {
        return Ok(());
    }
    let stderr = without_login(String::from_utf8_lossy(&output.stderr).trim(), clone_url);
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
        crate::workspace_api::keep_as_recent(&dirs, &canonical_str, Some(&prev_str));
    })
    .await;

    crate::project_switch::open_project(state, canonical).await;
}

fn project_summary(bot: &Bot, active_path: &str) -> Value {
    let cap_usd = bot
        .cloud
        .worker_cap_micro_usd()
        .map(|m| (m as f64) / 1_000_000.0);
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

/// What one task of a project may be allowed to spend.
const TASK_CEILING: Offered = Offered {
    default: 5_000_000,
    least: 500_000,
    most: 100_000_000,
};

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
    let max_micro_usd = match TASK_CEILING.read(req.spend_cap_usd) {
        Ok(cap) => cap,
        Err(error) => {
            return json_response(
                &state,
                StatusCode::BAD_REQUEST,
                json!({ "error": error.to_string(), "code": error.code() }),
            );
        }
    };
    let spec = match parse_repo_spec(&req.repo) {
        Ok(s) => s,
        Err(msg) => {
            return json_response(&state, StatusCode::BAD_REQUEST, json!({ "error": msg }));
        }
    };

    let (canonical, slug, github) = match spec {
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
            github,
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
            (canon, slug, github)
        }
    };

    let display_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&slug)
        .to_owned();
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
            // A project that is added again keeps the caps it has. One that is named holds, and is refused
            // when the cap for a day does not cover it.
            if req.spend_cap_usd.is_some() || cloud.worker_cap_micro_usd().is_none() {
                cloud.orbd.max_micro_usd_per_task = Some(max_micro_usd);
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
                repos: github.into_iter().collect(),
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
    use super::{RepoSpec, clone_into, parse_repo_spec};

    #[test]
    fn a_login_in_an_address_goes_to_git_and_nowhere_else() {
        let typed = "https://me:not-a-real-token@github.com/owner/name.git";
        assert_eq!(
            parse_repo_spec(typed),
            Ok(RepoSpec::Remote {
                clone_url: typed.into(),
                slug: "name".into(),
                is_github: true,
                github: Some("owner/name".into()),
            })
        );
        let elsewhere = parse_repo_spec("https://git.example/owner/name").unwrap();
        assert!(matches!(elsewhere, RepoSpec::Remote { github: None, .. }));
        // Nobody listens there.
        let folder = tempfile::tempdir().unwrap();
        let address = "https://me:not-a-real-token@127.0.0.1:1/owner/name.git";
        let refused = clone_into(address, &folder.path().join("name"), false).unwrap_err();
        assert!(refused.contains("127.0.0.1"), "{refused}");
        assert!(!refused.contains("not-a-real-token"), "{refused}");
    }

    #[test]
    fn the_address_of_a_page_on_github_names_its_repository() {
        for typed in [
            "https://www.github.com/owner/name",
            "https://GitHub.com:443/owner/name.git/",
            "https://github.com/owner/name?tab=readme-ov-file",
            "https://github.com/owner/name#readme",
            "https://github.com/owner/name/tree/main/src",
        ] {
            assert_eq!(
                parse_repo_spec(typed),
                parse_repo_spec("owner/name"),
                "{typed}"
            );
        }
        assert!(parse_repo_spec("https://github.com/owner").is_err());
        // A login that was not written as an address needs it.
        let refused = parse_repo_spec("https://me:not/a-real-token@github.com/owner/name");
        assert!(!refused.unwrap_err().contains("a-real-token"));
    }

    #[test]
    fn a_folder_with_another_repository_is_not_taken_for_the_one_that_was_asked_for() {
        let folder = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| recode_tape::checkout::git(folder.path(), args).unwrap();
        git(&["init", "-q"]);
        let add = |address: &str| clone_into(address, folder.path(), true);
        let wanted = "https://github.com/alice/app.git";
        assert!(add(wanted).unwrap_err().contains("another repository"));
        git(&["remote", "add", "origin", "https://github.com/bob/app"]);
        assert!(add(wanted).unwrap_err().contains("another repository"));
        // A fork has the one it came from as a second remote.
        for address in [
            "git@github.com:Alice/app.git",
            "ssh://git@github.com:22/alice/app",
        ] {
            git(&["remote", "add", "upstream", address]);
            assert_eq!(add(wanted), Ok(()), "{address}");
            git(&["remote", "remove", "upstream"]);
        }
    }

    #[test]
    fn parses_github_shorthand_https_and_rejects_flags() {
        assert_eq!(
            parse_repo_spec("New1Direction/pretexter").unwrap(),
            RepoSpec::Remote {
                clone_url: "https://github.com/New1Direction/pretexter.git".into(),
                slug: "pretexter".into(),
                is_github: true,
                github: Some("New1Direction/pretexter".into()),
            }
        );
        assert_eq!(
            parse_repo_spec("https://github.com/New1Direction/Recodeing").unwrap(),
            RepoSpec::Remote {
                clone_url: "https://github.com/New1Direction/Recodeing.git".into(),
                slug: "Recodeing".into(),
                is_github: true,
                github: Some("New1Direction/Recodeing".into()),
            }
        );
        assert!(parse_repo_spec("--upload-pack=evil").is_err());
        assert!(parse_repo_spec("http://insecure.example/a/b").is_err());
        assert!(parse_repo_spec("owner/repo;rm -rf /").is_err());
    }
}
