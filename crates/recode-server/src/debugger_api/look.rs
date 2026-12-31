//! The timeline, lists of events, one event with everything about it, and what a call changed in a file.
//!
//! # Limits
//!
//! - A text is cut off after [`FIRST_TEXT`], or after [`WHOLE_TEXT`] when all of it is asked for.
//! - What Git has of a file is shown as Git keeps it. Where it converts line ends or uses a filter, the file on the disk
//!   can look different.

use super::viewed::{self, Looking, now};
use super::{Answer, Refusal, answer, clean};
use crate::changes_api::between;
use crate::changes_api::moment::NoCopy;
use crate::{Shared, api_authenticated, json_response, project_git, status_response};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_core::TakeId;
use recode_debugger::event::{Crowd, Event, Kind};
use recode_debugger::index::{
    Call, Command, Disk, Filter, Numbers, Part, Piece, Size, Summary, Touched,
};
use recode_debugger::sort::Sort;
use recode_debugger::trace::{Held, Why};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::Path as FilePath;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// How much of a text comes with an event, and how much when the whole text is wanted, in bytes.
const FIRST_TEXT: usize = 64 * 1024;
const WHOLE_TEXT: usize = 4 * 1024 * 1024;
/// How much of a label a bar in the timeline can need, in characters.
const SHORT_LABEL: usize = 72;
/// The largest file of which a change is shown, in bytes.
const LARGEST_FILE: u64 = 8 * 1024 * 1024;
const GIT_TIME: Duration = Duration::from_secs(10);
const MOST_PARTS: u32 = 200;
const MOST_FILES: u32 = 200;

/// An event for the timeline in as few bytes as possible: `[id, kind, lane, row, by, state, start, end, mid, name, label,
/// parent, turn, of]`. Kind, lane and state are the numbers they have in [`recode_debugger::event`], and `of` is the id of
/// the call or message in the chat.
pub(super) struct Slim<'a>(pub &'a Event);

impl Serialize for Slim<'_> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let it = self.0;
        let end = it.label.char_indices().nth(SHORT_LABEL);
        let label = end.map_or(Cow::from(&*it.label), |(end, _)| {
            format!("{}…", &it.label[..end]).into()
        });
        let numbers = (it.kind as u8, it.lane as u8, it.state as u8);
        let (kind, lane, state) = numbers;
        let (start, end, mid) = (it.start, it.end, it.mid);
        let (name, parent, turn, of) = (&it.name, it.parent, it.turn, &it.of);
        let all = (
            it.id, kind, lane, it.row, it.by, state, start, end, mid, name, label, parent, turn, of,
        );
        all.serialize(to)
    }
}

pub(super) fn slim<S: Serializer>(events: &[Event], to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(events.iter().map(Slim))
}

/// Each as `[lane, row, start, until, count, failed, busy]`.
fn slim_crowds<S: Serializer>(crowds: &[Crowd], to: S) -> Result<S::Ok, S::Error> {
    let slim = |it: &Crowd| {
        let lane = it.lane as u8;
        (
            lane, it.row, it.start, it.until, it.count, it.failed, it.busy,
        )
    };
    to.collect_seq(crowds.iter().map(slim))
}

#[derive(Serialize)]
struct Thread {
    take: TakeId,
    title: Option<String>,
    root: String,
    /// The clock of this computer, in microseconds since the Unix epoch.
    now: u64,
    is_behind: bool,
    /// Nothing goes on from a branch: that is for the chat that it comes from.
    is_branch: bool,
    /// How many bytes of the recording have been read.
    has_read: u64,
    summary: Summary,
    disk: Disk,
}

/// What there is of a conversation.
pub(super) async fn thread(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    headers: HeaderMap,
) -> Response {
    let ask = |it: &mut Looking<'_>| {
        Ok(Thread {
            take: it.take.id.clone(),
            title: it.take.title.clone(),
            root: it.take.project_root.clone(),
            now: now(),
            is_behind: it.is_behind,
            is_branch: it.is_branch,
            has_read: it.index.has_read(),
            summary: it.index.summary()?,
            disk: it.index.disk(),
        })
    };
    answer(&state, &headers, &take, ask).await
}

#[derive(Deserialize)]
pub(super) struct WhichWindow {
    /// Without these it is all of the conversation.
    #[serde(default)]
    from: u64,
    #[serde(default)]
    until: Option<u64>,
    /// How many events a row can have before it is summed up.
    #[serde(default)]
    most: Option<u32>,
}

#[derive(Serialize)]
struct Window {
    now: u64,
    is_behind: bool,
    #[serde(flatten)]
    size: Size,
    #[serde(serialize_with = "slim")]
    shown: Vec<Event>,
    #[serde(serialize_with = "slim_crowds")]
    crowds: Vec<Crowd>,
}

/// A part of the timeline.
pub(super) async fn window(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    Query(which): Query<WhichWindow>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| {
        let most = which.most.unwrap_or(300).clamp(1, 2_000);
        let until = which.until.unwrap_or(u64::MAX);
        let window = it.index.window(which.from, until, most)?;
        Ok(Window {
            now: now(),
            is_behind: it.is_behind,
            size: it.index.size()?,
            shown: window.events,
            crowds: window.crowds,
        })
    };
    answer(&state, &headers, &take, ask).await
}

/// A [`Filter`] as JSON. Without one, every event is wanted.
fn filter_in(text: Option<&str>) -> Answer<Filter> {
    let Some(text) = text else {
        return Ok(Filter::default());
    };
    serde_json::from_str(text).map_err(|_| Refusal::bad("This is no filter for events."))
}

#[derive(Deserialize)]
pub(super) struct WhichEvents {
    #[serde(default)]
    filter: Option<String>,
    /// The id of the last event of the page before.
    #[serde(default)]
    after: i64,
    /// The last events before the one with this id, instead of those after one.
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Serialize)]
struct Events {
    events: Vec<Event>,
    /// Where to go on, also when nothing was found up to there. `None` at the end.
    next: Option<i64>,
}

/// The events that a filter lets through, page by page.
pub(super) async fn events(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    Query(which): Query<WhichEvents>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| {
        let filter = filter_in(which.filter.as_deref())?;
        let limit = which.limit.unwrap_or(100).clamp(1, 500);
        let list = match which.before {
            Some(before) => it.index.list_before(&filter, before, limit)?,
            None => it.index.list(&filter, which.after, limit)?,
        };
        Ok(Events {
            events: list.events,
            next: list.next,
        })
    };
    answer(&state, &headers, &take, ask).await
}

#[derive(Deserialize)]
pub(super) struct WhichNext {
    /// The id to begin at, which there need not be. Without one it is the last event at `time`, and without that the end
    /// that `to` leads away from.
    #[serde(default)]
    from: Option<i64>,
    /// In microseconds.
    #[serde(default)]
    time: Option<u64>,
    /// `next`, `previous`, or `here` for the event at `from` or `time` itself, or else the last one. `next_failure` and
    /// `previous_failure` lead to what went wrong on its own, whatever the filter says.
    to: String,
    #[serde(default)]
    filter: Option<String>,
}

/// The nearest event in one direction that a filter lets through, or `null`.
pub(super) async fn jump(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    Query(which): Query<WhichNext>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| {
        let filter = filter_in(which.filter.as_deref())?;
        let from = match (which.from, which.time) {
            (Some(from), _) => Some(from),
            (None, Some(time)) => Some(it.index.at(time)?.map_or(0, |event| event.id)),
            (None, None) => None,
        };
        Ok(match which.to.as_str() {
            "next" => it.index.next(from.unwrap_or(0), &filter)?,
            "previous" => it.index.previous(from.unwrap_or(i64::MAX), &filter)?,
            "next_failure" => it.index.next_failure(from.unwrap_or(0))?,
            "previous_failure" => it.index.previous_failure(from.unwrap_or(i64::MAX))?,
            "here" => match from {
                Some(from) => it.index.event(from)?,
                None => it.index.at(u64::MAX)?,
            },
            _ => return Err(Refusal::bad("`to` has to be a direction or `here`.")),
        })
    };
    answer(&state, &headers, &take, ask).await
}

#[derive(Deserialize)]
pub(super) struct WhichId {
    /// The id of a call or a message, as the chat has it.
    of: String,
}

/// The event that a row of the chat is about, or `null`.
pub(super) async fn find(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    Query(which): Query<WhichId>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| Ok(it.index.find(&which.of)?);
    answer(&state, &headers, &take, ask).await
}

/// Everything about one event.
#[derive(Serialize)]
struct About {
    event: Event,
    /// What it is a part of, the nearest first, up to the words of the person.
    led: Vec<Event>,
    /// What is a part of it. The page has more of them when there are more.
    parts: Vec<Event>,
    has_more_parts: bool,
    /// Why it ended as it did, for a turn or a helper.
    reason: Option<String>,
    request: Option<Numbers>,
    call: Option<Call>,
    command: Option<Command>,
    input: Option<Input>,
    output: Option<Output>,
    /// The message that it is, the reply to a request, or what a helper was told.
    message: Option<Vec<Piece>>,
    files: Vec<FileChange>,
    files_count: u64,
}

/// What a call was asked to do.
#[derive(Serialize)]
struct Input {
    /// `None` when it is too long to come with the event.
    value: Option<Value>,
    /// The beginning of its JSON then.
    text: Option<String>,
    bytes: usize,
}

/// What a call gave back.
#[derive(Serialize)]
struct Output {
    text: String,
    bytes: usize,
    is_error: bool,
    pictures: u64,
}

/// A file that a call, or a turn, changed.
#[derive(Serialize)]
struct FileChange {
    path: String,
    /// The change of it, for asking what is different in the file.
    event: i64,
    /// `None` for a turn, which can have changed it more than once.
    what: Option<What>,
    times: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum What {
    Added,
    Deleted,
    Changed,
    /// Only who may read, write or run it.
    Permissions,
}

fn what_happened(before: &Part, now: &Part) -> What {
    match (&before.held, &now.held) {
        (Held::Gone, _) => What::Added,
        (_, Held::Gone) => What::Deleted,
        (before, now) if before == now => What::Permissions,
        _ => What::Changed,
    }
}

/// The first `most` bytes of `text`, or a little less.
fn cut(mut text: String, most: usize) -> String {
    let mut end = most.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

#[derive(Deserialize)]
pub(super) struct HowMuch {
    /// Whether the texts are wanted whole.
    #[serde(default)]
    whole: bool,
}

/// One event with everything that is known about it.
pub(super) async fn event(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    Query(how): Query<HowMuch>,
    headers: HeaderMap,
) -> Response {
    let most = if how.whole { WHOLE_TEXT } else { FIRST_TEXT };
    let ask = move |it: &mut Looking<'_>| {
        let event = it.index.event(id)?.ok_or_else(Refusal::no_event)?;
        clean(&about(it, event, most)?)
    };
    answer(&state, &headers, &take, ask).await
}

fn about(it: &Looking<'_>, event: Event, most: usize) -> Answer<About> {
    let mut parts = it.index.parts(event.id, MOST_PARTS + 1)?;
    let has_more_parts = parts.len() > MOST_PARTS as usize;
    parts.truncate(MOST_PARTS as usize);
    let said = it.index.said(it.store, &event)?;
    let input = said.input.map(|value| {
        let text = value.to_string();
        let bytes = text.len();
        let is_short = bytes <= most;
        Input {
            text: (!is_short).then(|| cut(text, most)),
            value: is_short.then_some(value),
            bytes,
        }
    });
    let output = said.output.map(|answer| Output {
        bytes: answer.text.len(),
        text: cut(answer.text, most),
        is_error: answer.is_error,
        pictures: answer.pictures,
    });
    let (files, files_count) = files_of(it, &event, &parts)?;
    let message = match event.kind {
        Kind::Helper => told(it, &event, most)?,
        _ => it.index.message(it.store, &event, most)?,
    };
    Ok(About {
        led: it.index.led(&event)?,
        parts,
        has_more_parts,
        reason: it.index.reason(event.id)?,
        request: it.index.request(event.id)?,
        call: it.index.call(event.id)?,
        command: it.index.command(event.id)?,
        input,
        output,
        message,
        files,
        files_count,
        event,
    })
}

/// What the helper `event` was told to do.
fn told(it: &Looking<'_>, event: &Event, most: usize) -> Answer<Option<Vec<Piece>>> {
    let Some(first) = it.index.request_after(event)? else {
        return Ok(None);
    };
    let Some(carried) = it.index.carried(it.store, first)? else {
        return Ok(None);
    };
    let messages = it.index.messages(&carried, 0, u64::MAX)?;
    let words = messages.iter().rposition(|sent| sent.sort == Sort::You);
    let Some(place) = words else {
        return Ok(None);
    };
    let items = it.index.items(it.store, &carried, place as u64, 1, most)?;
    Ok(items.into_iter().next().map(|item| item.pieces))
}

/// The files that a call, its change or a turn changed, and how many they are.
fn files_of(it: &Looking<'_>, event: &Event, parts: &[Event]) -> Answer<(Vec<FileChange>, u64)> {
    if event.kind == Kind::Turn {
        let (files, count) = it.index.changed_in(event.id, MOST_FILES)?;
        let file = |file: Touched| FileChange {
            path: file.path,
            event: file.event,
            what: None,
            times: file.times,
        };
        return Ok((files.into_iter().map(file).collect(), count));
    }
    let changes = std::iter::once(event).chain(parts);
    let mut files = Vec::new();
    for change in changes.filter(|event| event.kind == Kind::Files) {
        for (path, before, now) in it.index.changes_of(Some(change.id))? {
            files.push(FileChange {
                path,
                event: change.id,
                what: Some(what_happened(&before, &now)),
                times: 1,
            });
        }
    }
    let count = files.len() as u64;
    files.truncate(MOST_FILES as usize);
    Ok((files, count))
}

#[derive(Deserialize)]
pub(super) struct WhichFile {
    path: String,
}

/// What there is to read of one side of a change.
enum Side {
    Gone,
    /// Its content, or its text without the credentials in it.
    Text(Vec<u8>, bool),
    /// Git has it under this id.
    Git(String),
    Unknown(Why),
}

/// What the change `id` did to one file, in the form that the Changes panel has.
pub(super) async fn change(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    Query(which): Query<WhichFile>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    match difference(&state, &take, id, which.path).await {
        Ok(said) => json_response(&state, StatusCode::OK, said),
        Err(refusal) => refusal.respond(&state),
    }
}

async fn difference(state: &Arc<Shared>, take: &str, id: i64, path: String) -> Answer<Value> {
    let viewed = viewed::open(state, take).await?;
    let name = path.clone();
    let ask = move |it: &mut Looking<'_>| {
        let changes = it.index.changes_of(Some(id))?;
        let found = changes.into_iter().find(|(path, ..)| *path == name);
        let (_, before, now) = found.ok_or_else(Refusal::no_event)?;
        let side = |part: &Part| match &part.held {
            Held::Gone => Side::Gone,
            Held::Git(id) => Side::Git(id.to_string()),
            held => match (it.index.shown(held), held) {
                (Some((text, is_whole)), _) => Side::Text(text, is_whole),
                (None, Held::Without { why, .. }) => Side::Unknown(*why),
                (None, _) => Side::Unknown(Why::Unread),
            },
        };
        Ok(([side(&before), side(&now)], [before.mode, now.mode]))
    };
    let (mut sides, modes) = viewed.ask(ask).await?;
    from_git(&state.current_project(), &mut sides).await;
    let mut is_whole = true;
    let mut unknown = None;
    let mut texts: [Option<Vec<u8>>; 2] = [None, None];
    for (side, text) in sides.into_iter().zip(&mut texts) {
        match side {
            Side::Gone => {}
            Side::Text(content, whole) => {
                is_whole &= whole;
                *text = Some(content);
            }
            Side::Git(_) => unknown = unknown.or(Some(Why::Unread)),
            Side::Unknown(why) => unknown = unknown.or(Some(why)),
        }
    }
    let [before, now] = texts;
    let file = unknown
        .is_none()
        .then(|| between(&path, before.as_deref(), now.as_deref()));
    Ok(json!({
        "path": path,
        // Why the content of one side cannot be shown.
        "unknown": unknown,
        "why": unknown.map(|why| NoCopy::Recorded(why).said()),
        // Whether credentials were left out.
        "is_whole": is_whole,
        "modes": modes,
        "file": file,
    }))
}

/// Read the sides that Git has. One that it does not have, or that is too large, stays as it is.
async fn from_git(project: &FilePath, sides: &mut [Side; 2]) {
    let of = |side: &Side| match side {
        Side::Git(id) => Some(id.clone()),
        _ => None,
    };
    let ids: Vec<String> = sides.iter().filter_map(of).collect();
    if ids.is_empty() {
        return;
    }
    let Some(mut found) = blobs(project, &ids).await else {
        return;
    };
    // Taken from the end, so that the last side comes first.
    for side in sides.iter_mut().rev() {
        if matches!(side, Side::Git(_))
            && let Some(Some(content)) = found.pop()
        {
            *side = Side::Text(content, true);
        }
    }
}

/// The contents of `ids` in the repository of `project`, each `None` when it cannot be read. `None` when Git does not run.
async fn blobs(project: &FilePath, ids: &[String]) -> Option<Vec<Option<Vec<u8>>>> {
    let mut git = project_git::look(project, &["cat-file", "--batch"]).await;
    git.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut git = git.spawn().ok()?;
    let mut asks = git.stdin.take()?;
    // Git reads all of it before it is stopped by an answer that nobody has read: two ids fit into the pipe.
    let ask = ids.iter().map(|id| format!("{id}\n")).collect::<String>();
    asks.write_all(ask.as_bytes()).await.ok()?;
    drop(asks);
    let most = (LARGEST_FILE + 1_024) * ids.len() as u64;
    let mut answer = git.stdout.take()?.take(most);
    let mut said = Vec::new();
    let read = answer.read_to_end(&mut said);
    tokio::time::timeout(GIT_TIME, read).await.ok()?.ok()?;
    let mut rest = &said[..];
    let mut found = Vec::new();
    for _ in ids {
        found.push(next_blob(&mut rest));
    }
    Some(found)
}

/// The next answer of `git cat-file --batch`: a line that ends with the size, the content, and the end of a line.
fn next_blob(rest: &mut &[u8]) -> Option<Vec<u8>> {
    let end = rest.iter().position(|byte| *byte == b'\n')?;
    let line = std::str::from_utf8(&rest[..end]).ok()?;
    *rest = &rest[end + 1..];
    let size = line
        .strip_suffix(" missing")
        .is_none()
        .then(|| line.rsplit(' ').next());
    let size: usize = size??.parse().ok()?;
    let content = rest.get(..size)?.to_vec();
    *rest = rest.get(size + 1..).unwrap_or_default();
    Some(content)
}
