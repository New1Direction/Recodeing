//! `recode press`: publish, read and serve Pressings from the command line. There is no share
//! command and no command that confirms a delete: those belong to the person, in the gallery.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::paths::Dirs;
use recode_press::files::MAX_FILES;
use recode_press::{Press, instance, mcp, ops, serve};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const AUTHOR: &str = "you (command line)";
const READ_LINES: usize = 2000;

#[derive(Subcommand)]
pub(super) enum Action {
    /// Serve pressings on this Mac until `recode press stop`.
    Serve,
    /// Offer the Pressings tools to an agent over MCP, on stdin and stdout.
    Mcp,
    /// Publish a page: one .html file (as index.html), a folder, or several files.
    Publish {
        /// The files or folder to publish.
        paths: Vec<PathBuf>,
        /// The title. Defaults to the file or folder name for a new pressing.
        #[arg(long)]
        title: Option<String>,
        /// Publish a new version of this pressing.
        #[arg(long)]
        id: Option<String>,
        /// The live version this publish replaces (needed with --id).
        #[arg(long)]
        base_version: Option<u32>,
        /// What this version changed.
        #[arg(long)]
        label: Option<String>,
        /// A served path to drop from the new version. Repeat for more.
        #[arg(long = "remove", value_name = "PATH")]
        remove: Vec<String>,
    },
    /// List pressings, newest change first.
    List {
        /// Keep pressings whose title has every one of these words.
        query: Vec<String>,
    },
    /// Show one pressing with every version.
    Get { id: String },
    /// Print a text file of a pressing.
    Read {
        id: String,
        /// The version to read. Defaults to the live one.
        #[arg(long)]
        version: Option<u32>,
        /// The file to read. Defaults to index.html.
        #[arg(long)]
        path: Option<String>,
    },
    /// Open the Pressings gallery in your browser.
    Open,
    /// Stop serving pressings.
    Stop,
}

pub(super) async fn run(action: Action) -> Result<()> {
    let dirs = Dirs::from_env().context("could not locate Recode settings")?;
    let data = dirs.data;
    match action {
        Action::Serve => Ok(serve::run(data).await?),
        Action::Mcp => {
            if autostart()
                && let Err(error) = start(&data)
            {
                eprintln!("pressings: the gallery server did not start: {error}");
            }
            Ok(mcp::serve_stdio(Arc::new(Press::open(&data)?)).await?)
        }
        Action::Publish {
            paths,
            title,
            id,
            base_version,
            label,
            remove,
        } => {
            let files = collect(&paths)?;
            let title = title.or_else(|| id.is_none().then(|| default_title(&paths)).flatten());
            let listed: Vec<Value> = files
                .iter()
                .map(|(served, path)| json!({ "as": served, "path": path }))
                .collect();
            let input = json!({
                "id": id, "base_version": base_version, "title": title, "label": label,
                "files": listed, "remove": remove,
            });
            if autostart() {
                start(&data)?;
            }
            print_json(&call(&data, "publish_pressing", input)?)
        }
        Action::List { query } => {
            let input = json!({ "query": query.join(" "), "limit": 200 });
            let found = call(&data, "list_pressings", input)?;
            let pressings = found["pressings"].as_array().cloned().unwrap_or_default();
            if pressings.is_empty() {
                println!("No pressings yet.");
            }
            for p in pressings {
                let title = p["title"].as_str().unwrap_or("");
                println!(
                    "{}  v{}  {title}",
                    p["id"].as_str().unwrap_or(""),
                    p["version"]
                );
            }
            Ok(())
        }
        Action::Get { id } => print_json(&call(&data, "get_pressing", json!({ "id": id }))?),
        Action::Read { id, version, path } => read_all(&data, &id, version, path),
        Action::Open => open(&data),
        Action::Stop => {
            if instance::stop(&data)? {
                println!("Stopped.");
            } else {
                println!("Pressings was not running.");
            }
            Ok(())
        }
    }
}

/// Whether to start the server when a command needs it; `RECODE_PRESS_AUTOSTART=0` turns it off.
fn autostart() -> bool {
    std::env::var("RECODE_PRESS_AUTOSTART").as_deref() != Ok("0")
}

/// Whether Recodeing's agent starts the server before a Pressings call. Never for a scripted
/// (`--mock`) run, whose temporary home would keep a server running after it ends.
fn agent_starts_server(mock: bool, autostart: bool) -> bool {
    autostart && !mock
}

/// What Recodeing's agent runs before a Pressings call, so the link in its result opens: start
/// the server for `data` if it isn't running. `None` when it should start nothing.
pub(super) fn agent_server(
    data: PathBuf,
    mock: bool,
) -> Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>> {
    if !agent_starts_server(mock, autostart()) {
        return None;
    }
    Some(Arc::new(move || {
        start(&data)
            .map(|_| ())
            .map_err(|error| format!("{error:#}"))
    }))
}

/// What the dashboard does about Pressings when it starts.
#[cfg(any(test, feature = "dashboard"))]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DashboardPressings {
    /// Start the server if it isn't running, and frame it.
    Start,
    /// Frame the server if it is already running; start nothing. For scripted (`--mock`) runs,
    /// whose temporary homes would otherwise keep a server running after they end, and when
    /// `RECODE_PRESS_AUTOSTART=0` is set.
    Attach,
    /// No Pressings view: the offline demo.
    Off,
}

#[cfg(any(test, feature = "dashboard"))]
pub(super) fn dashboard_plan(demo: bool, mock: bool, autostart: bool) -> DashboardPressings {
    if demo {
        DashboardPressings::Off
    } else if mock || !autostart {
        DashboardPressings::Attach
    } else {
        DashboardPressings::Start
    }
}

/// The Pressings origin for the dashboard, or `None`. A failure to start is one warning line;
/// the dashboard goes on without the view.
#[cfg(feature = "dashboard")]
pub(super) async fn dashboard_origin(demo: bool, mock: bool) -> Option<String> {
    let plan = dashboard_plan(demo, mock, autostart());
    if plan == DashboardPressings::Off {
        return None;
    }
    let data = Dirs::from_env().ok()?.data;
    let found = tokio::task::spawn_blocking(move || match plan {
        DashboardPressings::Start => start(&data).map(Some),
        _ => Ok(instance::running(&data)?),
    })
    .await;
    match found {
        Ok(Ok(info)) => info.map(|info| instance::local_origin(info.port)),
        Ok(Err(error)) => {
            eprintln!("Pressings did not start, so its view is off: {error:#}");
            None
        }
        Err(error) => {
            eprintln!("Pressings did not start, so its view is off: {error}");
            None
        }
    }
}

fn start(data: &Path) -> Result<instance::ServerInfo> {
    let exe = std::env::current_exe().context("could not find the recode program")?;
    Ok(instance::ensure_running(data, &exe)?)
}

fn call(data: &Path, tool: &str, input: Value) -> Result<Value> {
    let press = Press::open(data)?;
    ops::call(&press, tool, input, AUTHOR).map_err(|e| anyhow::anyhow!(e.0))
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn read_all(data: &Path, id: &str, version: Option<u32>, path: Option<String>) -> Result<()> {
    let mut offset = 1;
    loop {
        let input = json!({ "id": id, "version": version, "path": path, "offset": offset, "limit": READ_LINES });
        let part = call(data, "read_pressing", input)?;
        print!("{}", part["text"].as_str().unwrap_or(""));
        match part["next_offset"].as_u64() {
            Some(next) => offset = usize::try_from(next)?,
            None => return Ok(()),
        }
    }
}

fn open(data: &Path) -> Result<()> {
    if autostart() {
        start(data)?;
    }
    let Some(info) = instance::running(data)? else {
        bail!("Pressings is not running; start it with `recode press serve`.");
    };
    let token = instance::gallery_token(&instance::paths(data).dir)?;
    let url = format!("{}/#token={token}", instance::local_origin(info.port));
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let status = std::process::Command::new(opener)
        .arg(&url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    // The link carries the gallery token, so it is never printed, even when opening fails.
    match status {
        Ok(status) if status.success() => Ok(()),
        _ => bail!("Could not open a browser. Open Pressings from Recodeing instead."),
    }
}

/// The files to publish, as (served path, path on disk), counted before any is read.
fn collect(paths: &[PathBuf]) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for path in paths {
        let absolute = std::path::absolute(path).with_context(|| format!("{}", path.display()))?;
        let meta = std::fs::metadata(&absolute)
            .with_context(|| format!("cannot find {}", path.display()))?;
        if meta.is_dir() {
            walk(&absolute, &absolute, &mut files)?;
        } else {
            let name = absolute
                .file_name()
                .and_then(|n| n.to_str())
                .context("a file name is not text")?;
            let lone_page = paths.len() == 1 && is_html(name);
            files.push((
                if lone_page {
                    "index.html".to_owned()
                } else {
                    name.to_owned()
                },
                absolute,
            ));
        }
        if files.len() > MAX_FILES {
            break;
        }
    }
    if files.len() > MAX_FILES {
        let total = count_all(paths);
        bail!("{total} files; the limit is {MAX_FILES} per publish");
    }
    Ok(files)
}

fn is_html(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

/// Add the files under `dir`, skipping hidden ones (such as `.DS_Store`) and linked folders.
fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot list {}", dir.display()))?
        .collect::<std::io::Result<_>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type()?;
        let is_dir = kind.is_dir();
        let is_file = kind.is_file() || (kind.is_symlink() && path.is_file());
        if is_dir {
            walk(root, &path, files)?;
        } else if is_file {
            let relative = path
                .strip_prefix(root)?
                .to_str()
                .context("a file name is not text")?;
            files.push((relative.replace(std::path::MAIN_SEPARATOR, "/"), path));
        }
    }
    Ok(())
}

/// How many files the paths hold in all, for an honest count in the refusal.
fn count_all(paths: &[PathBuf]) -> usize {
    let mut files = Vec::new();
    for path in paths {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => {
                let _ = walk(path, path, &mut files);
            }
            Ok(_) => files.push((String::new(), path.clone())),
            Err(_) => {}
        }
    }
    files.len()
}

fn default_title(paths: &[PathBuf]) -> Option<String> {
    let first = paths.first()?;
    let name = std::path::absolute(first)
        .ok()?
        .file_name()?
        .to_str()?
        .to_owned();
    let stem = if is_html(&name) {
        name.rsplit_once('.')
            .map_or(name.clone(), |(s, _)| s.to_owned())
    } else {
        name
    };
    Some(stem)
}

#[cfg(test)]
mod tests {
    use super::{DashboardPressings, agent_starts_server, dashboard_plan};

    #[test]
    fn the_agent_starts_pressings_only_for_a_real_session() {
        assert!(agent_starts_server(false, true));
        assert!(
            !agent_starts_server(true, true),
            "a scripted run leaves no server behind"
        );
        assert!(
            !agent_starts_server(false, false),
            "RECODE_PRESS_AUTOSTART=0 is respected"
        );
    }

    #[test]
    fn the_dashboard_starts_pressings_only_for_a_real_session() {
        assert_eq!(
            dashboard_plan(false, false, true),
            DashboardPressings::Start
        );
        assert_eq!(
            dashboard_plan(false, true, true),
            DashboardPressings::Attach
        );
        assert_eq!(
            dashboard_plan(false, false, false),
            DashboardPressings::Attach
        );
        assert_eq!(dashboard_plan(true, false, true), DashboardPressings::Off);
        assert_eq!(dashboard_plan(true, true, false), DashboardPressings::Off);
    }
}
