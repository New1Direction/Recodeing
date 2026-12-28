//! Home panels: pages an agent published that the person put on Home, with live data they allowed.
//!
//! | Route | Does |
//! | --- | --- |
//! | `GET /api/panels` | The panels on Home, and pages that ask to be one |
//! | `POST /api/panels/pin` | Puts a page on Home and allows what the person saw it asks to read |
//! | `POST /api/panels/unpin`, `/hide` | Takes one off Home; stops offering one |
//! | `POST /api/panels/undo` | Makes the version before the live one live again, as a new version |
//! | `GET /api/panels/data` | For each panel, what it may read now |
//! | `GET /panel-frame/{id}/{version}/` | A page of ours that holds the panel's frame and keeps it there |
//! | `GET /panel/{id}/{version}/…` | A panel's own files |
//!
//! An agent makes the page, and only the person puts it on Home. What a panel may read is decided here
//! and not in the page: [`data`] gives each panel only the parts that were allowed for it. A version that
//! asks for more shows as `waiting` until the person allows it.
//!
//! A panel runs in an opaque origin without network ([`recode_press::csp::panel_policy`]), so it cannot
//! read the dashboard or its token and cannot send what it was given to another host. A frame cannot send
//! the token, so a panel's files are served to whoever on this computer knows the page's id, as Pressings
//! does; the data is not in them.
//!
//! A sandboxed page can still send its own frame elsewhere, with what it was given in the address. So the
//! dashboard frames a page of ours, whose policy lets the frame in it go nowhere but to the panel's files.
//!
//! Reading the runs takes longer the more there are, so a slow answer is used again for a while. `generated_ms`
//! says when it was read.
//!
//! Limits: the data is of all projects on this computer, except the corrections, which are the open
//! project's. A panel's scripts run on this computer's processor without a bound. Policies do not cover
//! every way a browser can reach the network: WebRTC and looking up names are only partly held back.

use crate::state_reply::{Refusal, respond};
use crate::{CachedAsset, Shared, api_authenticated, asset_cached, host_matches, status_response};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use recode_ext::corrections::{Correction, Corrections};
use recode_ext::state_file::{StateFile, Store};
use recode_press::panel::{Declared, READS};
use recode_press::read::ListFilter;
use recode_press::{Press, PressError, PressingId, csp, files, serve};
use recode_store::{
    ModelSpendSnapshot, StoreMonitorSnapshot, first_messages, model_spend, monitor_snapshot,
};
use recode_tape::redact::redact_string;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FILE: &str = "panels.json";
const FORMAT: &str = "recode-panel@v1";
const AUTHOR: &str = "you (Home)";
const MAX_BODY_BYTES: usize = 4 * 1024;
const MAX_PINNED: usize = 12;
const MAX_HIDDEN: usize = 200;
/// How many of the newest pages are searched for ones that ask to be a panel.
const MAX_SEARCHED: usize = 40;
const MAX_OFFERS: usize = 3;
const MAX_AGENTS: usize = 50;
const MAX_REMEMBERED: usize = 512;
const MAX_FIRST_WORDS: usize = 80;
/// Reading the runs is quick below this.
const SLOW: Duration = Duration::from_millis(50);
const REST: u32 = 20;
const LONGEST_REST: Duration = Duration::from_secs(60);

/// What the person chose.
#[derive(Debug, Default, Deserialize, Serialize)]
struct Kept {
    #[serde(default)]
    pinned: Vec<Pinned>,
    /// Pages that are not offered any more.
    #[serde(default)]
    hidden: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Pinned {
    id: String,
    /// Names from [`READS`].
    #[serde(default)]
    allowed: Vec<String>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/panels", get(list))
        .route("/api/panels/pin", post(pin))
        .route("/api/panels/unpin", post(unpin))
        .route("/api/panels/hide", post(hide))
        .route("/api/panels/undo", post(undo))
        .route("/api/panels/data", get(data))
        .route("/panels.js", get(panels_js))
        .route("/panels.css", get(panels_css))
        .route("/panel-frame/{id}/{version}/", get(frame))
        .route("/panel/{id}/{version}/", get(index))
        .route("/panel/{id}/{version}/{*path}", get(file))
}

fn kept_file(state: &Shared) -> Result<StateFile, Refusal> {
    let dirs = state.resolve_dirs().ok_or(Refusal::NoFolder)?;
    Ok(StateFile::private(dirs.data.join(FILE)))
}

/// For the list of damaged files.
pub(crate) fn store(state: &Shared) -> Option<Store> {
    let file = kept_file(state).ok()?;
    Some(Store::of::<Kept>("the panels on Home", file))
}

/// The pages of this computer, or `None` when none was ever published and in the demo. Never makes the
/// folder.
fn open_press(state: &Shared) -> Result<Option<Press>, Refusal> {
    let dirs = state.resolve_dirs().ok_or(Refusal::NoFolder)?;
    let folder = recode_press::instance::paths(&dirs.data).dir;
    if state.config.intro.mode == "demo" || !folder.join("pressings.db").is_file() {
        return Ok(None);
    }
    Press::open(&dirs.data).map(Some).map_err(refused)
}

fn refused(error: PressError) -> Refusal {
    match error {
        PressError::NotFound => Refusal::Other(
            StatusCode::NOT_FOUND,
            json!({ "error": "no_such_page", "message": "That page is not there any more." }),
        ),
        error => {
            tracing::warn!(%error, "the pages could not be read");
            let message = "The pages on this computer could not be read.";
            let body = json!({ "error": "pressings_failed", "message": message });
            Refusal::Other(StatusCode::INTERNAL_SERVER_ERROR, body)
        }
    }
}

/// What a version declares. A version never changes, so its page is read once.
fn declared(press: &Press, id: &PressingId, version: u32) -> Result<Option<Declared>, PressError> {
    type Known = Mutex<HashMap<(PathBuf, String, u32), Option<Declared>>>;
    static KNOWN: OnceLock<Known> = OnceLock::new();
    let known = KNOWN.get_or_init(Known::default);
    let key = (press.dir().to_owned(), id.to_string(), version);
    let held = known.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = held.get(&key) {
        return Ok(found.clone());
    }
    drop(held);
    let found = press.panel(id, version)?;
    let mut held = known.lock().unwrap_or_else(PoisonError::into_inner);
    if held.len() >= MAX_REMEMBERED {
        held.clear();
    }
    held.insert(key, found.clone());
    Ok(found)
}

/// Names with what the person is told they are.
fn told<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<Value> {
    let names: Vec<&String> = names.into_iter().collect();
    let told = READS
        .iter()
        .filter(|(name, _)| names.iter().any(|n| n == name));
    told.map(|(name, what)| json!({ "name": name, "what": what }))
        .collect()
}

fn panels_view(state: &Shared) -> Result<Value, Refusal> {
    let kept: Kept = kept_file(state)?.read()?;
    let Some(press) = open_press(state)? else {
        return Ok(json!({ "panels": [], "offers": [] }));
    };
    let mut panels = Vec::new();
    for pinned in &kept.pinned {
        let Ok(id) = PressingId::parse(&pinned.id) else {
            continue;
        };
        // One that was deleted comes back with the page.
        let page = match press.get(&id) {
            Err(PressError::NotFound) => continue,
            page => page.map_err(refused)?.summary,
        };
        let asks = declared(&press, &id, page.version)
            .map_err(refused)?
            .unwrap_or_default();
        let waiting = asks
            .reads
            .iter()
            .filter(|name| !pinned.allowed.contains(name));
        panels.push(json!({
            "id": pinned.id,
            "title": page.title,
            "version": page.version,
            "url": format!("/panel-frame/{id}/{}/", page.version),
            "waiting": told(waiting),
            "unknown": asks.unknown,
            "can_undo": page.version > 1,
        }));
    }
    let filter = ListFilter {
        query: None,
        kind: None,
        deleted: false,
        limit: MAX_SEARCHED,
    };
    let mut offers = Vec::new();
    for page in press.list(&filter).map_err(refused)? {
        let id = page.id.to_string();
        let is_known = kept.hidden.contains(&id) || kept.pinned.iter().any(|pin| pin.id == id);
        if is_known || offers.len() == MAX_OFFERS {
            continue;
        }
        if let Some(asks) = declared(&press, &page.id, page.version).map_err(refused)? {
            offers.push(json!({
                "id": id,
                "title": page.title,
                "reads": told(&asks.reads),
                "unknown": asks.unknown,
            }));
        }
    }
    Ok(json!({ "panels": panels, "offers": offers }))
}

/// Runs `work` where it may wait for the disk.
async fn blocking(
    state: &Arc<Shared>,
    work: impl FnOnce(&Shared) -> Result<Value, Refusal> + Send + 'static,
) -> Response {
    let shared = state.clone();
    let done = tokio::task::spawn_blocking(move || work(&shared)).await;
    let failed = || Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "panels_failed");
    respond(state, done.unwrap_or_else(|_| Err(failed())))
}

async fn list(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    blocking(&state, panels_view).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chosen {
    id: String,
    /// What the person was shown that the page asks to read.
    #[serde(default)]
    allow: Vec<String>,
    /// The version the person was looking at.
    #[serde(default)]
    version: Option<u32>,
}

/// One change the person asks for, and the list as it is then.
async fn change(
    state: Arc<Shared>,
    headers: HeaderMap,
    body: Bytes,
    work: fn(&Shared, &PressingId, Chosen) -> Result<(), Refusal>,
) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    if body.len() > MAX_BODY_BYTES {
        return status_response(&state, StatusCode::PAYLOAD_TOO_LARGE);
    }
    let chosen = serde_json::from_slice::<Chosen>(&body).ok();
    let chosen = chosen.and_then(|chosen| Some((PressingId::parse(&chosen.id).ok()?, chosen)));
    let Some((id, chosen)) = chosen else {
        return status_response(&state, StatusCode::BAD_REQUEST);
    };
    blocking(&state, move |state| {
        work(state, &id, chosen)?;
        panels_view(state)
    })
    .await
}

async fn pin(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    change(state, headers, body, |state, id, chosen| {
        let press = open_press(state)?.ok_or_else(|| refused(PressError::NotFound))?;
        let page = press.get(id).map_err(refused)?.summary;
        let asks = declared(&press, id, page.version)
            .map_err(refused)?
            .ok_or_else(|| {
                let message = "That page does not say that it is a panel.";
                let body = json!({ "error": "not_a_panel", "message": message });
                Refusal::Other(StatusCode::CONFLICT, body)
            })?;
        // Only what the live version asks for and the person was shown.
        let allowed: Vec<String> = asks
            .reads
            .into_iter()
            .filter(|name| chosen.allow.contains(name))
            .collect();
        kept_file(state)?.update(|kept: &mut Kept| {
            kept.hidden.retain(|hidden| *hidden != chosen.id);
            if let Some(known) = kept.pinned.iter_mut().find(|pin| pin.id == chosen.id) {
                for name in allowed {
                    if !known.allowed.contains(&name) {
                        known.allowed.push(name);
                    }
                }
                return Ok(());
            }
            if kept.pinned.len() >= MAX_PINNED {
                let message = format!("Home holds {MAX_PINNED} panels. Remove one first.");
                let body = json!({ "error": "too_many_panels", "message": message });
                return Err(Refusal::Other(StatusCode::CONFLICT, body));
            }
            kept.pinned.push(Pinned {
                id: chosen.id,
                allowed,
            });
            Ok(())
        })
    })
    .await
}

fn keep_hidden(kept: &mut Kept, id: String) {
    kept.pinned.retain(|pin| pin.id != id);
    if !kept.hidden.contains(&id) {
        kept.hidden.insert(0, id);
        kept.hidden.truncate(MAX_HIDDEN);
    }
}

/// It is offered again, so that taking one off by mistake is no loss.
async fn unpin(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    change(state, headers, body, |state, _, chosen| {
        kept_file(state)?.update(|kept: &mut Kept| {
            kept.pinned.retain(|pin| pin.id != chosen.id);
            Ok::<_, Refusal>(())
        })
    })
    .await
}

async fn hide(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    change(state, headers, body, |state, _, chosen| {
        kept_file(state)?.update(|kept: &mut Kept| {
            keep_hidden(kept, chosen.id);
            Ok::<_, Refusal>(())
        })
    })
    .await
}

async fn undo(State(state): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    change(state, headers, body, |state, id, chosen| {
        let press = open_press(state)?.ok_or_else(|| refused(PressError::NotFound))?;
        let live = press.get(id).map_err(refused)?.summary.version;
        if chosen.version != Some(live) || live < 2 {
            let message = "This panel changed since you looked. Nothing was undone.";
            let body = json!({ "error": "panel_changed", "message": message });
            return Err(Refusal::Other(StatusCode::CONFLICT, body));
        }
        press.restore(id, live - 1, AUTHOR).map_err(refused)?;
        Ok(())
    })
    .await
}

/// What the saved runs say, and when that was read.
struct Runs {
    snapshot: Option<StoreMonitorSnapshot>,
    models: Vec<ModelSpendSnapshot>,
    read_at: SystemTime,
}

impl Runs {
    fn read(database: &Path) -> Result<Self, recode_store::StoreError> {
        let read_at = SystemTime::now();
        let mut snapshot = monitor_snapshot(database, MAX_AGENTS)?;
        if let Some(all) = &mut snapshot {
            name_the_untitled(database, all)?;
        }
        Ok(Self {
            snapshot,
            models: model_spend(database)?,
            read_at,
        })
    }

    /// As [`read`](Self::read), or what was read last when that took long. Home asks every few seconds, and
    /// with the work of 100,000 agents each answer goes through all of it. So a slow one is used again for
    /// [`REST`] times as long as it took, and the panels never take more than a small share of a processor.
    fn recent(database: &Path) -> Result<Arc<Self>, recode_store::StoreError> {
        type Last = Mutex<Option<(PathBuf, Instant, Arc<Runs>)>>;
        static LAST: OnceLock<Last> = OnceLock::new();
        // Held while reading, so that two pages do not both go through everything.
        let mut last = LAST
            .get_or_init(Last::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((of, until, runs)) = last.as_ref()
            && of == database
            && Instant::now() < *until
        {
            return Ok(runs.clone());
        }
        let began = Instant::now();
        let runs = Arc::new(Self::read(database)?);
        let rest = rest_after(began.elapsed());
        *last = Some((database.to_owned(), Instant::now() + rest, runs.clone()));
        Ok(runs)
    }
}

/// How long what took `took` to read is used again.
fn rest_after(took: Duration) -> Duration {
    if took < SLOW {
        return Duration::ZERO;
    }
    (took * REST).min(LONGEST_REST)
}

/// Everything a panel could be given, read once for all of them.
struct Sources {
    runs: Arc<Runs>,
    corrections: Vec<Correction>,
    project: Option<String>,
}

fn folder_name(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_string_lossy().into_owned())
}

impl Sources {
    fn read(state: &Shared) -> Result<Self, Refusal> {
        let dirs = state.resolve_dirs().ok_or(Refusal::NoFolder)?;
        let database = state.config.db_path.clone().unwrap_or(dirs.db_file());
        let unreadable = |error: recode_store::StoreError| {
            tracing::warn!(%error, "the saved runs could not be read for a panel");
            let message = "The saved runs could not be read.";
            let body = json!({ "error": "runs_unreadable", "message": message });
            Refusal::Other(StatusCode::INTERNAL_SERVER_ERROR, body)
        };
        let project = state.current_project();
        Ok(Self {
            runs: Runs::recent(&database).map_err(unreadable)?,
            corrections: Corrections::of_project(&dirs.data, &project).read()?,
            project: folder_name(&project),
        })
    }

    /// The part called `name`. A `null` in it is something nobody knows, and never a zero.
    fn part(&self, name: &str) -> Value {
        let snapshot = self.runs.snapshot.as_ref();
        match name {
            "agents" => snapshot.map_or(json!([]), agents),
            "costs" => json!({
                "total_micro_usd": snapshot.and_then(|all| all.cost.total_cost_micro_usd),
                "last_hour_micro_usd": snapshot.and_then(|all| all.cost.recent_1h_cost_micro_usd),
                "by_model": self.runs.models,
                "by_channel": snapshot.map(|all| &all.cost.by_channel).into_iter().flatten()
                    .collect::<Vec<_>>(),
            }),
            "tools" => snapshot.map_or(json!({ "recent": [], "failing": [] }), tools),
            "corrections" => {
                let titles = snapshot
                    .map(|all| all.agents.as_slice())
                    .unwrap_or_default();
                let agent = |take: Option<&str>| {
                    titles
                        .iter()
                        .find(|agent| Some(agent.take_id.as_str()) == take)
                };
                self.corrections
                    .iter()
                    .map(|one| {
                        let about = agent(one.take_id.as_deref());
                        json!({
                            "id": one.id,
                            "note": one.note,
                            "title": about.map(|agent| &agent.title),
                            "model": about.map(|agent| &agent.model),
                            "created_ms": one.created_ms,
                        })
                    })
                    .collect()
            }
            _ => Value::Null,
        }
    }
}

/// A conversation without a title goes by its first words, as in the lists of the dashboard.
fn name_the_untitled(
    database: &Path,
    all: &mut StoreMonitorSnapshot,
) -> Result<(), recode_store::StoreError> {
    let untitled = |agent: &&mut recode_store::AgentSnapshot| {
        agent
            .title
            .as_deref()
            .is_none_or(|title| title.trim().is_empty())
    };
    let ids: Vec<String> = all
        .agents
        .iter_mut()
        .filter(untitled)
        .map(|agent| agent.take_id.clone())
        .collect();
    let mut began = first_messages(database, ids.iter().map(String::as_str))?;
    for agent in all.agents.iter_mut().filter(untitled) {
        agent.title = began
            .remove(&agent.take_id)
            .as_deref()
            .and_then(first_words);
    }
    Ok(())
}

fn first_words(text: &str) -> Option<String> {
    let text = redact_string(text).0;
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut words: String = line.chars().take(MAX_FIRST_WORDS).collect();
    if line.chars().count() > MAX_FIRST_WORDS {
        words.push('…');
    }
    Some(words)
}

fn agents(all: &StoreMonitorSnapshot) -> Value {
    let agent = |one: &recode_store::AgentSnapshot| {
        let last = all
            .recent_tools
            .iter()
            .find(|call| call.take_id == one.take_id);
        json!({
            "id": one.take_id,
            "title": one.title,
            "project": folder_name(Path::new(&one.project_root)),
            "model": one.model,
            "state": one.state,
            "is_running": one.active_run_state.is_some(),
            "updated_ms": one.updated_ms,
            "input_tokens": one.input_tokens,
            "output_tokens": one.output_tokens,
            "cache_read_tokens": one.cache_read_tokens,
            "cache_write_tokens": one.cache_write_tokens,
            "cost_micro_usd": one.known_cost_micro_usd,
            "last_tool": last.map(|call| &call.tool),
            "last_tool_ms": last.map(|call| call.intent_ms),
        })
    };
    all.agents.iter().map(agent).collect()
}

fn tools(all: &StoreMonitorSnapshot) -> Value {
    let recent = all.recent_tools.iter().map(|call| {
        json!({
            "tool": call.tool,
            "outcome": call.outcome,
            "started_ms": call.intent_ms,
            "duration_ms": call.duration_ms,
        })
    });
    json!({ "recent": recent.collect::<Vec<_>>(), "failing": all.failure_hotspots })
}

fn data_view(state: &Shared) -> Result<Value, Refusal> {
    let kept: Kept = kept_file(state)?.read()?;
    let Some(press) = open_press(state)?.filter(|_| !kept.pinned.is_empty()) else {
        return Ok(json!({ "panels": {} }));
    };
    let sources = Sources::read(state)?;
    let read_at = sources.runs.read_at.duration_since(UNIX_EPOCH);
    let read_at = read_at.unwrap_or_default();
    let mut panels = Map::new();
    for pinned in kept.pinned {
        let Ok(id) = PressingId::parse(&pinned.id) else {
            continue;
        };
        let version = match press.get(&id) {
            Err(PressError::NotFound) => continue,
            page => page.map_err(refused)?.summary.version,
        };
        // What it asks for now, of what was allowed: a panel that stopped asking is not sent it.
        let asks = declared(&press, &id, version)
            .map_err(refused)?
            .unwrap_or_default();
        let (given, not_allowed): (Vec<_>, Vec<_>) = asks
            .reads
            .into_iter()
            .partition(|name| pinned.allowed.contains(name));
        let mut message = json!({
            "format": FORMAT,
            "generated_ms": u64::try_from(read_at.as_millis()).unwrap_or(u64::MAX),
            "project": sources.project,
            "not_allowed": not_allowed,
        });
        for name in given {
            message[&name] = sources.part(&name);
        }
        panels.insert(pinned.id, message);
    }
    Ok(json!({ "panels": panels }))
}

async fn data(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    blocking(&state, data_view).await
}

/// The page around a panel. It has no script, and the frame in it can only show the panel's own files.
async fn frame(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, version)): AxumPath<(String, u32)>,
    RawQuery(query): RawQuery,
) -> Response {
    if !host_matches(&headers, &state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(id) = PressingId::parse(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // A frame is only see-through when its page has the same colour scheme as the frame itself. A page that
    // says nothing about it is `light`, whatever it looks like.
    let theme = serve::theme_of(query.as_deref()).unwrap_or("dark");
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Panel</title><style>\
         html,body{{margin:0;height:100%;overflow:hidden;background:transparent;color-scheme:{theme}}}\
         iframe{{display:block;width:100%;height:100%;border:0;color-scheme:light}}</style></head><body>\
         <iframe title=\"Panel\" sandbox=\"allow-scripts\" src=\"/panel/{id}/{version}/?theme={theme}\">\
         </iframe></body></html>"
    );
    let policy = format!(
        "default-src 'none'; style-src 'unsafe-inline'; frame-src {0}/panel/{id}/; base-uri 'none'; \
         form-action 'none'; frame-ancestors {0}",
        state.origin
    );
    let Ok(policy) = HeaderValue::from_str(&policy) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let html = HeaderValue::from_static("text/html; charset=utf-8");
    panel_response(page.into_bytes(), html, policy)
}

async fn index(
    state: State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, version)): AxumPath<(String, u32)>,
    query: RawQuery,
) -> Response {
    let path = AxumPath((id, version, files::INDEX.to_owned()));
    file(state, headers, path, query).await
}

/// One file of a page that is on Home. Every other page is answered as if it was not there.
async fn file(
    State(state): State<Arc<Shared>>,
    headers: HeaderMap,
    AxumPath((id, version, path)): AxumPath<(String, u32, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    if !host_matches(&headers, &state) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let own_files = format!("{}/panel/{id}/", state.origin);
    let policy = csp::panel_policy(&own_files, &state.origin);
    let read = move || -> Option<(String, Vec<u8>)> {
        let id = PressingId::parse(&id).ok()?;
        files::validate_path(&path).ok()?;
        let kept: Kept = kept_file(&state).ok()?.read().ok()?;
        kept.pinned.iter().find(|pin| pin.id == id.as_str())?;
        let file = open_press(&state)
            .ok()??
            .open_file(&id, version, &path)
            .ok()?;
        Some((file.media_type, std::fs::read(&file.blob).ok()?))
    };
    let found = tokio::task::spawn_blocking(read).await.ok().flatten();
    let (Some((media_type, bytes)), Ok(policy)) = (found, HeaderValue::from_str(&policy)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = match serve::theme_of(query.as_deref()) {
        Some(theme) if media_type.starts_with("text/html") => serve::with_theme(bytes, theme),
        _ => bytes,
    };
    let media_type = HeaderValue::from_str(&media_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let mut response = panel_response(body, media_type, policy);
    // The page has an origin of its own, and may fetch its own files.
    let anyone = HeaderValue::from_static("*");
    response
        .headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, anyone);
    response
}

fn panel_response(body: Vec<u8>, media_type: HeaderValue, policy: HeaderValue) -> Response {
    let mut response = body.into_response();
    let out = response.headers_mut();
    out.insert(header::CONTENT_TYPE, media_type);
    out.insert(header::CONTENT_SECURITY_POLICY, policy);
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        // Looking up a name could tell another host something, and no policy forbids it.
        (header::X_DNS_PREFETCH_CONTROL, "off"),
    ] {
        out.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn panels_js(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset = CachedAsset::new("panels.js", include_bytes!("../ui/panels.js"));
    asset_cached(&headers, &state, "text/javascript; charset=utf-8", &ASSET)
}

async fn panels_css(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    static ASSET: CachedAsset = CachedAsset::new("panels.css", include_bytes!("../ui/panels.css"));
    asset_cached(&headers, &state, "text/css; charset=utf-8", &ASSET)
}

#[cfg(test)]
#[path = "panels_api_tests.rs"]
mod tests;
