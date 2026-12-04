//! The Climb panel's server side. It reads the open project's Uphill setup and its last report,
//! runs `uphill` when the person asks ([`crate::uphill_run`]), and saves a target they typed
//! ([`crate::uphill_target`]). The report comes from the project's own scripts, so it is data: the
//! page shows it as text and never runs anything in it.

use crate::uphill_run::RunError;
use crate::uphill_target::{self, Kind, TargetError};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::Coded;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Where Uphill looks for its configuration, in its own order.
const CONFIGS: [&str; 6] = [
    ".agents/uphill/uphill.yaml",
    ".agents/uphill/uphill.toml",
    ".agents/uphill.yaml",
    ".agents/uphill.toml",
    "uphill.yaml",
    "uphill.toml",
];
const REPORT: &str = ".uphill/report.json";
const MAX_REPORT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_BASELINE_BYTES: u64 = 4 * 1024 * 1024;
/// A configuration larger than this is not read for its category names.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
/// Top-level keys of `uphill.yaml` that are not categories.
const NOT_CATEGORIES: [&str; 2] = ["packs", "setup"];
const MAX_REQUEST_BYTES: usize = 4 * 1024;
/// Where Uphill's install script puts it, under the home folder.
const INSTALL_DIR: &str = ".uphill/bin";

/// The project's Uphill files, relative to the project.
struct Setup {
    config: String,
    baseline: String,
    is_yaml: bool,
    /// The categories the configuration itself declares, in order; `None` when it is not read
    /// (TOML, or too large). Categories from packs are not among them.
    categories: Option<Vec<String>>,
}

/// What reading a project file gave.
enum Capped {
    Bytes(Vec<u8>),
    Missing,
    TooLarge,
    /// A folder, a link, a pipe or a device: reading a pipe would wait forever.
    NotAFile,
    Failed(std::io::Error),
}

/// Reads a project file of at most `max` bytes. It must be a regular file, and the read stops
/// past `max` even if the file grew after its size was checked.
fn read_capped(path: &Path, max: u64) -> Capped {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Capped::Missing,
        Err(error) => return Capped::Failed(error),
    };
    if !meta.is_file() {
        return Capped::NotAFile;
    }
    if meta.len() > max {
        return Capped::TooLarge;
    }
    let mut bytes = Vec::new();
    match fs::File::open(path)
        .and_then(|file| file.take(max.saturating_add(1)).read_to_end(&mut bytes))
    {
        Ok(_) if u64::try_from(bytes.len()).map_or(true, |len| len > max) => Capped::TooLarge,
        Ok(_) => Capped::Bytes(bytes),
        Err(error) => Capped::Failed(error),
    }
}

/// The top-level keys of a YAML configuration that name categories.
fn yaml_categories(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.starts_with(|c: char| c.is_ascii_alphanumeric()))
        .filter_map(|line| line.split_once(':').map(|(key, _)| key.trim()))
        .filter(|key| uphill_target::check_name(key).is_ok() && !NOT_CATEGORIES.contains(key))
        .map(str::to_string)
        .collect()
}

fn find_setup(project: &Path) -> Option<Setup> {
    CONFIGS.iter().find_map(|relative| {
        let path = crate::project_fs::check_no_symlink(project, Path::new(relative)).ok()?;
        if !path.is_file() {
            return None;
        }
        let is_yaml = relative.ends_with(".yaml");
        let folder = relative.rsplit_once('/').map_or("", |(folder, _)| folder);
        let name = if is_yaml {
            "uphill.baseline.yaml"
        } else {
            "uphill.baseline.toml"
        };
        let baseline = if folder.is_empty() {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        };
        let categories = match is_yaml.then(|| read_capped(&path, MAX_CONFIG_BYTES)) {
            Some(Capped::Bytes(bytes)) => String::from_utf8(bytes)
                .ok()
                .map(|text| yaml_categories(&text)),
            _ => None,
        };
        Some(Setup {
            config: (*relative).to_string(),
            baseline,
            is_yaml,
            categories,
        })
    })
}

fn is_program(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// `uphill` on the commands' `PATH`, or where its install script puts it.
fn find_uphill() -> Option<PathBuf> {
    let env = recode_tools::command_environment();
    let value = |name: &str| {
        env.iter()
            .find(|(key, _)| key.as_os_str() == name)
            .map(|(_, value)| value.clone())
    };
    let on_path = value("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    let installed = value("HOME").map(|home| PathBuf::from(home).join(INSTALL_DIR));
    on_path
        .into_iter()
        .chain(installed)
        .map(|folder| folder.join("uphill"))
        .find(|candidate| candidate.is_absolute() && is_program(candidate))
}

fn modified_ms(path: &Path) -> Option<u64> {
    let elapsed = fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?;
    u64::try_from(elapsed.as_millis()).ok()
}

/// The last report, its time, or why it cannot be shown. No report yet is not an error.
fn read_report(project: &Path) -> (Option<Value>, Option<u64>, Option<String>) {
    let Ok(path) = crate::project_fs::check_no_symlink(project, Path::new(REPORT)) else {
        return (
            None,
            None,
            Some(format!("{REPORT} is a link, so it is not read.")),
        );
    };
    let refused = |message: String| (None, None, Some(message));
    let bytes = match read_capped(&path, MAX_REPORT_BYTES) {
        Capped::Bytes(bytes) => bytes,
        Capped::Missing => return (None, None, None),
        Capped::TooLarge => return refused(format!("{REPORT} is over 8 MB, so it is not shown.")),
        Capped::NotAFile => {
            return refused(format!(
                "{REPORT} is not a regular file, so it is not read."
            ));
        }
        Capped::Failed(error) => return refused(format!("{REPORT} could not be read: {error}")),
    };
    let parsed = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(|report| report.get("version").and_then(Value::as_u64) == Some(1));
    match parsed {
        Some(report) => (Some(report), modified_ms(&path), None),
        None => (
            None,
            None,
            Some(format!(
                "{REPORT} is not a version 1 Uphill report. Run Uphill 0.0.14 or later again."
            )),
        ),
    }
}

fn error_response(state: &Shared, status: StatusCode, error: &dyn CodedDisplay) -> Response {
    json_response(
        state,
        status,
        json!({ "error": error.code(), "message": error.to_string() }),
    )
}

/// An error the page shows: its code and its message.
trait CodedDisplay: Coded + std::fmt::Display {}
impl<T: Coded + std::fmt::Display> CodedDisplay for T {}

#[derive(Debug, thiserror::Error)]
enum SetupError {
    #[error(
        "Uphill is not installed. Install it with its install script or `npx uphill`, then reopen Climb."
    )]
    Missing,
    #[error("This project has no Uphill setup (.agents/uphill/uphill.yaml).")]
    NoSetup,
    #[error(
        "Targets are edited only in uphill.baseline.yaml; this project uses TOML, so edit {0} by hand."
    )]
    Toml(String),
    #[error("{0}")]
    Baseline(String),
    #[error("The request was not what Climb sends.")]
    BadRequest,
}

impl Coded for SetupError {
    fn code(&self) -> &'static str {
        match self {
            Self::Missing => "uphill_missing",
            Self::NoSetup => "uphill_no_setup",
            Self::Toml(_) => "uphill_target_toml",
            Self::Baseline(_) => "uphill_baseline",
            Self::BadRequest => "bad_request",
        }
    }
}

fn run_status(error: &RunError) -> StatusCode {
    match error {
        RunError::Running | RunError::NotRunning => StatusCode::CONFLICT,
        RunError::Spawn(_) | RunError::State => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// `GET /api/uphill`: whether Uphill is installed, the project's setup, and the last report.
pub(crate) async fn get_status(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    // The report may be megabytes: read and parse it off the server's async threads.
    let read = tokio::task::spawn_blocking(move || {
        let setup = find_setup(&project);
        let report = read_report(&project);
        let newest_setup = setup.as_ref().and_then(|setup| {
            [&setup.config, &setup.baseline]
                .iter()
                .filter_map(|relative| modified_ms(&project.join(relative)))
                .max()
        });
        (setup, report, newest_setup, find_uphill().is_some())
    })
    .await;
    let Ok((setup, (report, report_ms, report_error), newest_setup, installed)) = read else {
        return error_response(&state, run_status(&RunError::State), &RunError::State);
    };
    let stale = matches!((newest_setup, report_ms), (Some(setup), Some(report)) if setup > report);
    let run = match state.uphill_runs.view() {
        Ok(view) => view,
        Err(error) => return error_response(&state, run_status(&error), &error),
    };
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "installed": installed,
            "setup": setup.map(|setup| json!({
                "config": setup.config,
                "baseline": setup.baseline,
                "editable": setup.is_yaml,
                "categories": setup.categories,
            })),
            "report": report,
            "report_ms": report_ms,
            "report_error": report_error,
            "stale": stale,
            "run": run,
        }),
    )
}

/// `GET /api/uphill/run`: the current run, for the page to poll while it goes.
pub(crate) async fn get_run(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    match state.uphill_runs.view() {
        Ok(view) => json_response(&state, StatusCode::OK, json!(view)),
        Err(error) => error_response(&state, run_status(&error), &error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunRequest {
    #[serde(default)]
    category: Option<String>,
}

/// `POST /api/uphill/run`: runs `uphill`, or `uphill <category>`, in the open project.
pub(crate) async fn post_run(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let request = (body.len() <= MAX_REQUEST_BYTES)
        .then(|| serde_json::from_slice::<RunRequest>(&body).ok())
        .flatten();
    let Some(request) = request else {
        return error_response(&state, StatusCode::BAD_REQUEST, &SetupError::BadRequest);
    };
    if let Some(category) = request.category.as_deref()
        && let Err(error) = uphill_target::check_name(category)
    {
        return error_response(&state, StatusCode::BAD_REQUEST, &error);
    }
    let project = state.current_project();
    let Some(binary) = find_uphill() else {
        return error_response(&state, StatusCode::CONFLICT, &SetupError::Missing);
    };
    if find_setup(&project).is_none() {
        return error_response(&state, StatusCode::CONFLICT, &SetupError::NoSetup);
    }
    match state
        .uphill_runs
        .start(&binary, &project, request.category.as_deref())
    {
        Ok(view) => {
            eprintln!(
                "Climb: started uphill {:?} in {:?}",
                request.category.as_deref().unwrap_or("(every category)"),
                project
            );
            json_response(&state, StatusCode::ACCEPTED, json!(view))
        }
        Err(error) => {
            eprintln!("Climb: uphill did not start: {error} ({})", error.code());
            error_response(&state, run_status(&error), &error)
        }
    }
}

/// `POST /api/uphill/stop`: stops the run and every script it started.
pub(crate) async fn post_stop(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    match state.uphill_runs.stop() {
        Ok(()) => json_response(&state, StatusCode::OK, json!({ "stopping": true })),
        Err(error) => error_response(&state, run_status(&error), &error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetRequest {
    category: String,
    metric: String,
    kind: Kind,
    value: String,
    /// The default target the page showed, in base units, or `null` when it showed none.
    #[serde(default)]
    expected: Option<f64>,
}

/// One target save at a time, so two quick saves cannot both read the old file.
static TARGET_LOCK: Mutex<()> = Mutex::new(());

enum SaveError {
    Setup(SetupError),
    Target(TargetError),
}

fn save_target(project: &Path, request: &TargetRequest) -> Result<String, SaveError> {
    let target =
        uphill_target::parse_target(&request.value, request.kind).map_err(SaveError::Target)?;
    let setup = find_setup(project).ok_or(SaveError::Setup(SetupError::NoSetup))?;
    if !setup.is_yaml {
        return Err(SaveError::Setup(SetupError::Toml(setup.baseline)));
    }
    let baseline_error = |message: String| SaveError::Setup(SetupError::Baseline(message));
    let _guard = TARGET_LOCK
        .lock()
        .map_err(|_| baseline_error("Another save failed midway; restart the dashboard.".into()))?;
    let path = crate::project_fs::check_no_symlink(project, Path::new(&setup.baseline))
        .map_err(baseline_error)?;
    let name = &setup.baseline;
    let existing = match read_capped(&path, MAX_BASELINE_BYTES) {
        Capped::Bytes(bytes) => Some(
            String::from_utf8(bytes)
                .map_err(|_| baseline_error(format!("{name} is not UTF-8 text.")))?,
        ),
        Capped::Missing => None,
        Capped::TooLarge => return Err(baseline_error(format!("{name} is over 4 MB."))),
        Capped::NotAFile => {
            return Err(baseline_error(format!("{name} is not a regular file.")));
        }
        Capped::Failed(error) => {
            return Err(baseline_error(format!("{name} could not be read: {error}")));
        }
    };
    let updated = uphill_target::set_target(
        existing.as_deref().unwrap_or(""),
        &request.category,
        &request.metric,
        &target,
        request.expected,
    )
    .map_err(SaveError::Target)?;
    let written = match existing {
        Some(_) => crate::atomic_file::replace(&path, updated.as_bytes()),
        None => crate::atomic_file::create(&path, updated.as_bytes()),
    };
    written.map_err(|error| {
        baseline_error(format!("{} could not be saved: {error}", setup.baseline))
    })?;
    Ok(target.text)
}

/// `POST /api/uphill/target`: sets one metric's default target in the baseline file.
pub(crate) async fn post_target(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let request = (body.len() <= MAX_REQUEST_BYTES)
        .then(|| serde_json::from_slice::<TargetRequest>(&body).ok())
        .flatten();
    let Some(request) = request else {
        return error_response(&state, StatusCode::BAD_REQUEST, &SetupError::BadRequest);
    };
    match save_target(&state.current_project(), &request) {
        Ok(text) => {
            // Debug formatting escapes anything that could fake a log line.
            eprintln!(
                "Climb: set the {:?} {:?} target to {text}",
                request.category, request.metric
            );
            json_response(
                &state,
                StatusCode::OK,
                json!({ "ok": true, "target": text }),
            )
        }
        Err(SaveError::Target(error)) => {
            let status = match error {
                TargetError::Changed => StatusCode::CONFLICT,
                TargetError::Unsupported(_) => StatusCode::UNPROCESSABLE_ENTITY,
                _ => StatusCode::BAD_REQUEST,
            };
            error_response(&state, status, &error)
        }
        Err(SaveError::Setup(error)) => {
            let status = match error {
                SetupError::NoSetup | SetupError::Toml(_) | SetupError::Missing => {
                    StatusCode::CONFLICT
                }
                SetupError::BadRequest => StatusCode::BAD_REQUEST,
                SetupError::Baseline(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            eprintln!(
                "Climb: the target was not saved: {error} ({})",
                error.code()
            );
            error_response(&state, status, &error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn finds_the_setup_where_uphill_looks_first() {
        let temp = tempfile::tempdir().unwrap();
        assert!(find_setup(temp.path()).is_none());
        write(temp.path(), "uphill.toml", "");
        let setup = find_setup(temp.path()).unwrap();
        assert_eq!(
            (setup.config.as_str(), setup.baseline.as_str()),
            ("uphill.toml", "uphill.baseline.toml")
        );
        assert!(!setup.is_yaml);
        write(temp.path(), ".agents/uphill/uphill.yaml", "");
        let setup = find_setup(temp.path()).unwrap();
        assert_eq!(setup.baseline, ".agents/uphill/uphill.baseline.yaml");
        assert!(setup.is_yaml);
    }

    #[test]
    fn names_the_categories_the_configuration_declares() {
        let text = "# A comment\nsetup: pnpm install\npacks:\n  - { pack: x }\nfootprint:\n  run: sh f.sh\n  bundle-size: {}\n\nspeed: # timing\n  run: sh s.sh\n";
        assert_eq!(yaml_categories(text), ["footprint", "speed"]);
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), ".agents/uphill/uphill.yaml", text);
        let setup = find_setup(temp.path()).unwrap();
        assert_eq!(setup.categories.unwrap(), ["footprint", "speed"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_in_place_of_the_report_or_baseline_is_refused_without_waiting() {
        let temp = tempfile::tempdir().unwrap();
        write(
            temp.path(),
            ".agents/uphill/uphill.yaml",
            "speed:\n  run: sh s.sh\n",
        );
        std::fs::create_dir_all(temp.path().join(".uphill")).unwrap();
        for relative in [REPORT, ".agents/uphill/uphill.baseline.yaml"] {
            let status = std::process::Command::new("mkfifo")
                .arg(temp.path().join(relative))
                .status()
                .unwrap();
            assert!(status.success());
        }
        let (report, _, error) = read_report(temp.path());
        assert!(report.is_none());
        assert!(error.unwrap().contains("not a regular file"));
        let refused = save_target(temp.path(), &request("2kB", None));
        assert!(
            matches!(&refused, Err(SaveError::Setup(SetupError::Baseline(message))) if message.contains("not a regular file")),
            "a pipe is refused, not waited on"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_setup_or_report_is_not_read() {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "uphill.yaml", "");
        write(outside.path(), "report.json", "{\"version\":1}");
        std::os::unix::fs::symlink(
            outside.path().join("uphill.yaml"),
            temp.path().join("uphill.yaml"),
        )
        .unwrap();
        assert!(find_setup(temp.path()).is_none());
        fs::create_dir(temp.path().join(".uphill")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("report.json"), temp.path().join(REPORT))
            .unwrap();
        let (report, _, error) = read_report(temp.path());
        assert!(report.is_none());
        assert!(error.unwrap().contains("is a link"));
    }

    #[test]
    fn reads_only_a_version_1_report() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(read_report(temp.path()), (None, None, None));
        write(temp.path(), REPORT, "{\"version\":2}");
        assert!(
            read_report(temp.path())
                .2
                .unwrap()
                .contains("not a version 1")
        );
        write(temp.path(), REPORT, "{\"version\":1,\"score\":59}");
        let (report, at, error) = read_report(temp.path());
        assert_eq!(report.unwrap()["score"], 59);
        assert!(at.is_some() && error.is_none());
    }

    fn request(value: &str, expected: Option<f64>) -> TargetRequest {
        TargetRequest {
            category: "footprint".into(),
            metric: "first-load".into(),
            kind: Kind::Size,
            value: value.into(),
            expected,
        }
    }

    #[test]
    fn saves_a_target_into_the_baseline_file_beside_the_configuration() {
        let temp = tempfile::tempdir().unwrap();
        assert!(matches!(
            save_target(temp.path(), &request("120kB", None)),
            Err(SaveError::Setup(SetupError::NoSetup))
        ));
        write(
            temp.path(),
            ".agents/uphill/uphill.yaml",
            "footprint:\n  run: true\n  first-load: {}\n",
        );
        // No baseline file yet: it is created with the one target.
        assert_eq!(
            save_target(temp.path(), &request("150 kB", None))
                .ok()
                .as_deref(),
            Some("150kB")
        );
        let baseline = temp.path().join(".agents/uphill/uphill.baseline.yaml");
        assert_eq!(
            fs::read_to_string(&baseline).unwrap(),
            "footprint:\n  first-load: { target: 150kB }\n"
        );
        assert_eq!(
            save_target(temp.path(), &request("120kB", Some(150_000.0)))
                .ok()
                .as_deref(),
            Some("120kB")
        );
        assert!(matches!(
            save_target(temp.path(), &request("100kB", Some(150_000.0))),
            Err(SaveError::Target(TargetError::Changed))
        ));
        assert_eq!(
            fs::read_to_string(&baseline).unwrap(),
            "footprint:\n  first-load: { target: 120kB }\n"
        );
    }

    #[test]
    fn a_toml_setup_is_not_edited() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), "uphill.toml", "");
        assert!(matches!(
            save_target(temp.path(), &request("1kB", None)),
            Err(SaveError::Setup(SetupError::Toml(_)))
        ));
    }
}
