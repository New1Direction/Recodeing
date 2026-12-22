//! Jam: several agents and several people on one live canvas.
//!
//! Each swarm can have one canvas. Its members draw on it and look at it through the `swarm` tool
//! (`canvas`, `draw`, `look`), the person at the dashboard draws on it by hand, and guests join by
//! a link. Everyone sees each change as it lands. The server puts all changes in one order, so
//! there is nothing to merge, and a mark belongs to whoever drew it: no agent can erase another's.
//!
//! | Part | Where |
//! | --- | --- |
//! | Who drew what, and the log | [`canvas`] |
//! | What one mark may be | [`mark`] |
//! | Path data | [`path`] |
//! | The picture `look` returns | [`raster`] |
//! | Routes and the event stream | [`http`] |
//! | Links for guests, and the door they come in by | [`invites`] |
//!
//! Limits: marks only, so no text, images or gradients. A canvas is not part of the project's
//! files. The canvases live in this process; two dashboards on one data folder do not share one.

mod canvas;
mod http;
mod invites;
mod mark;
mod path;
mod raster;

pub(crate) use http::routes;

use crate::Shared;
use canvas::{Canvas, Change, HOST, Op, Say};
use mark::MARK_FORMAT;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tokio::sync::broadcast;

/// The longer side of the picture `look` returns.
const LOOK_SIDE: usize = 640;
/// The longer side of the picture a person saves.
const SAVED_SIDE: usize = 2048;
const MAX_WAITING_SAYS: usize = 20;
const MAX_SAY_CHARS: usize = 600;

/// Something that happened on a canvas, as the page will receive it.
#[derive(Clone, Debug)]
struct Event {
    swarm_id: String,
    /// The change's number. `None` for what is not kept: cursors, who is here, waiting messages.
    seq: Option<u64>,
    /// Only for the person at the dashboard.
    host_only: bool,
    json: Arc<str>,
}

struct Jams {
    canvases: Mutex<HashMap<String, Canvas>>,
    /// Who has each canvas open in a browser, and in how many windows.
    people: Mutex<HashMap<String, HashMap<String, usize>>>,
    /// Everyone who has been on each canvas, in the order they came. The page gives colours by it,
    /// so that a painter has one colour in every window.
    names: Mutex<HashMap<String, Vec<String>>>,
    events: broadcast::Sender<Event>,
}

static JAMS: OnceLock<Jams> = OnceLock::new();

fn jams() -> &'static Jams {
    JAMS.get_or_init(|| Jams {
        canvases: Mutex::new(HashMap::new()),
        people: Mutex::new(HashMap::new()),
        names: Mutex::new(HashMap::new()),
        events: broadcast::channel(1024).0,
    })
}

/// The data under a lock is whole between statements here, so a panic elsewhere does not spoil it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn send(swarm_id: &str, seq: Option<u64>, host_only: bool, json: &Value) {
    // No receiver means nobody is watching.
    let _ = jams().events.send(Event {
        swarm_id: swarm_id.to_string(),
        seq,
        host_only,
        json: json.to_string().into(),
    });
}

fn remember_name(swarm_id: &str, name: &str) {
    let mut names = locked(&jams().names);
    let names = names.entry(swarm_id.to_string()).or_default();
    if !names.iter().any(|known| known == name) {
        names.push(name.to_string());
    }
}

fn send_ops(swarm_id: &str, ops: &[Op]) {
    for op in ops {
        if matches!(op.change, Change::Put(_)) {
            remember_name(swarm_id, &op.by);
        }
        send(
            swarm_id,
            Some(op.seq),
            false,
            &json!({ "type": "op", "op": op }),
        );
    }
}

fn data_dir(state: &Shared) -> Result<PathBuf, String> {
    state
        .resolve_dirs()
        .map(|dirs| dirs.data)
        .ok_or_else(|| "there is no data folder to keep a canvas in".to_string())
}

/// Runs `work` on the swarm's canvas, reading it from its log first if this is its first use.
fn with_canvas<T>(
    state: &Shared,
    swarm_id: &str,
    work: impl FnOnce(&mut Canvas) -> T,
) -> Result<Option<T>, String> {
    let mut canvases = locked(&jams().canvases);
    if !canvases.contains_key(swarm_id)
        && let Some(canvas) = Canvas::load(&data_dir(state)?, swarm_id)?
    {
        for painter in canvas.painters() {
            remember_name(swarm_id, &painter);
        }
        canvases.insert(swarm_id.to_string(), canvas);
    }
    Ok(canvases.get_mut(swarm_id).map(work))
}

/// Forgets the canvas of a deleted swarm, its log and its guests' links.
pub(crate) fn forget(data_dir: &Path, swarm_id: &str) {
    locked(&jams().canvases).remove(swarm_id);
    locked(&jams().names).remove(swarm_id);
    canvas::delete_log(data_dir, swarm_id);
    invites::close(swarm_id);
}

/// The lines a worker's brief gets when its swarm has a canvas. Empty when it has none.
pub(crate) fn worker_note(state: &Shared, swarm_id: &str) -> String {
    match with_canvas(state, swarm_id, |canvas| canvas.summary()) {
        Ok(Some(summary)) => format!(
            "- Everyone in this swarm shares one live canvas. {summary} Add to it with the `swarm` \
             tool: `action: \"draw\"` with `marks`, `erase` for ids of your own. `action: \"look\"` \
             shows you the picture (`region: [x,y,w,h]` for a close-up); look after each few calls \
             and fix what is off. Others are drawing at the same time: stay in your part and on \
             your layers, and `post` to a member about theirs. {MARK_FORMAT}\n"
        ),
        Ok(None) => String::new(),
        Err(error) => format!("- This swarm's canvas cannot be used: {error}\n"),
    }
}

fn whole_number(payload: &Value, key: &str) -> Result<Option<u64>, String> {
    match payload.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a whole number")),
    }
}

/// Answers the canvas actions of the `swarm` tool. `None` for every other action.
pub(crate) async fn action(
    state: &Arc<Shared>,
    swarm_id: &str,
    payload: &Value,
) -> Option<Result<Value, String>> {
    let name = payload.get("action").and_then(Value::as_str)?.trim();
    if !matches!(name, "canvas" | "draw" | "look") {
        return None;
    }
    let by = match painter(state, swarm_id, payload) {
        Ok(by) => by,
        Err(error) => return Some(Err(error)),
    };
    Some(match name {
        "canvas" => open(state, swarm_id, &by, payload),
        "draw" => draw(state, swarm_id, &by, payload),
        _ => look(state, swarm_id, &by, payload).await,
    })
}

/// Who is asking. The tool names the member it runs as; the dashboard names nobody.
fn painter(state: &Shared, swarm_id: &str, payload: &Value) -> Result<String, String> {
    let Some(author) = payload.get("author").and_then(Value::as_str) else {
        return Ok(HOST.to_string());
    };
    let known = state
        .swarm_manager
        .get_swarm(state, swarm_id)
        .is_some_and(|swarm| swarm.members.iter().any(|member| member.name == author));
    if known {
        Ok(author.to_string())
    } else {
        Err("that member is not in this swarm".to_string())
    }
}

fn open(state: &Shared, swarm_id: &str, by: &str, payload: &Value) -> Result<Value, String> {
    if let Some(summary) = with_canvas(state, swarm_id, |canvas| canvas.summary())? {
        return Ok(
            json!({ "ok": true, "already_open": true, "canvas": summary, "marks": MARK_FORMAT }),
        );
    }
    let size = (
        whole_number(payload, "width")?,
        whole_number(payload, "height")?,
    );
    let background = payload.get("background").and_then(Value::as_str);
    let folder = data_dir(state)?;
    let summary = {
        let mut canvases = locked(&jams().canvases);
        // Two members can open it at once. The second finds the first one's.
        if !canvases.contains_key(swarm_id) {
            let now = crate::swarm_runtime::now_ms();
            let (canvas, op) = Canvas::open(&folder, swarm_id, by, size, background, now)?;
            canvases.insert(swarm_id.to_string(), canvas);
            send_ops(swarm_id, &[op]);
        }
        canvases.get(swarm_id).map(Canvas::summary)
    };
    Ok(json!({ "ok": true, "canvas": summary, "marks": MARK_FORMAT }))
}

fn draw(state: &Shared, swarm_id: &str, by: &str, payload: &Value) -> Result<Value, String> {
    let marks = match payload.get("marks") {
        None | Some(Value::Null) => &[][..],
        Some(value) => value.as_array().ok_or("`marks` must be a list")?,
    };
    let erase: Vec<String> = match payload.get("erase") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => value
            .as_array()
            .and_then(|ids| {
                ids.iter()
                    .map(|id| id.as_str().map(str::to_string))
                    .collect()
            })
            .ok_or("`erase` must be a list of ids")?,
    };
    if marks.is_empty() && erase.is_empty() {
        return Err(format!("`draw` needs `marks` or `erase`. {MARK_FORMAT}"));
    }
    let opened = with_canvas(state, swarm_id, |_| ())?.is_none();
    if opened {
        open(state, swarm_id, by, payload)?;
    }
    let trusted = by == HOST || by == "coordinator";
    let answer = with_canvas(state, swarm_id, |canvas| {
        let now = crate::swarm_runtime::now_ms();
        let drawn = canvas.draw(by, marks, &erase, trusted, now)?;
        // Sent while the canvas is still held, so the page gets changes in their order.
        send_ops(swarm_id, &drawn.ops);
        let mut answer = json!({ "ok": true, "seq": canvas.seq, "drawn": drawn.drawn });
        if drawn.erased > 0 {
            answer["erased"] = json!(drawn.erased);
        }
        if !drawn.refused.is_empty() {
            answer["refused"] = json!(drawn.refused);
            answer["marks"] = json!(MARK_FORMAT);
        }
        if let Some(news) = canvas.news_for(by) {
            answer["others_drew"] = json!(news);
        }
        if opened {
            answer["canvas"] = json!(canvas.summary());
        }
        Ok::<_, String>(answer)
    })?;
    answer.unwrap_or_else(|| Err("the canvas is gone".to_string()))
}

async fn look(state: &Shared, swarm_id: &str, by: &str, payload: &Value) -> Result<Value, String> {
    let region = match payload.get("region") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let numbers: Option<Vec<f64>> = value
                .as_array()
                .and_then(|list| list.iter().map(Value::as_f64).collect());
            match numbers.as_deref() {
                Some([x, y, w, h])
                    if *w >= 1.0 && *h >= 1.0 && [x, y, w, h].iter().all(|n| n.abs() <= 4096.0) =>
                {
                    Some([*x, *y, *w, *h])
                }
                _ => return Err("`region` must be [x, y, w, h] in canvas units".to_string()),
            }
        }
    };
    let (summary, news, seq) = with_canvas(state, swarm_id, |canvas| {
        (canvas.summary(), canvas.news_for(by), canvas.seq)
    })?
    .ok_or("this swarm has no canvas yet; open one with `action: \"canvas\"`")?;
    let file = picture(state, swarm_id, region, LOOK_SIDE).await?;
    let mut answer = json!({
        "ok": true,
        "seq": seq,
        "canvas": summary,
        "png_base64": base64(&file),
    });
    if let Some(news) = news {
        answer["others_drew"] = json!(news);
    }
    Ok(answer)
}

/// The canvas as a PNG. The whole picture is kept until something changes, because every painter
/// tends to look at the same one.
async fn picture(
    state: &Shared,
    swarm_id: &str,
    region: Option<[f64; 4]>,
    side: usize,
) -> Result<Vec<u8>, String> {
    let kept = with_canvas(state, swarm_id, |canvas| {
        match region
            .is_none()
            .then(|| canvas.kept_picture(side))
            .flatten()
        {
            Some(file) => Ok(file),
            None => Err(canvas.sketch()),
        }
    })?
    .ok_or("this swarm has no canvas yet")?;
    let sketch = match kept {
        Ok(file) => return Ok(file),
        Err(sketch) => sketch,
    };
    let seq = sketch.seq;
    let file = tokio::task::spawn_blocking(move || sketch.png(region, side))
        .await
        .map_err(|_| "the picture could not be drawn".to_string())??;
    if region.is_none() {
        with_canvas(state, swarm_id, |canvas| {
            if canvas.seq == seq {
                canvas.keep_picture(seq, side, &file);
            }
        })?;
    }
    Ok(file)
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let word = group.iter().enumerate().fold(0_u32, |word, (index, byte)| {
            word | u32::from(*byte) << (16 - 8 * index)
        });
        for place in 0..4 {
            if place <= group.len() {
                out.push(char::from(
                    LETTERS[(word >> (18 - 6 * place) & 63) as usize],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Everything a page needs to start from, as one event.
fn snapshot(
    state: &Shared,
    swarm_id: &str,
    me: &str,
    may_draw: bool,
) -> Result<(u64, Value), String> {
    let is_host = me == HOST;
    let there = with_canvas(state, swarm_id, |canvas| {
        let says = if is_host {
            json!(canvas.says)
        } else {
            json!([])
        };
        (
            canvas.seq,
            canvas.size_json(),
            json!(canvas.in_order()),
            says,
        )
    })?;
    let (seq, size, marks, says) = there.unwrap_or_else(|| (0, Value::Null, json!([]), json!([])));
    let mut all = json!({
        "type": "all",
        "seq": seq,
        "me": me,
        "may_draw": may_draw,
        "canvas": size,
        "marks": marks,
        "people": people_here(swarm_id),
        "names": locked(&jams().names).get(swarm_id).cloned().unwrap_or_default(),
        "says": says,
    });
    if is_host {
        all["invites"] = invites::for_host(swarm_id);
    }
    Ok((seq, all))
}

fn people_here(swarm_id: &str) -> Vec<String> {
    let mut names: Vec<String> = locked(&jams().people)
        .get(swarm_id)
        .map(|people| people.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// Keeps a person listed as here for as long as their window's stream lives.
struct Here {
    swarm_id: String,
    name: String,
}

impl Here {
    fn new(swarm_id: &str, name: &str) -> Self {
        remember_name(swarm_id, name);
        *locked(&jams().people)
            .entry(swarm_id.to_string())
            .or_default()
            .entry(name.to_string())
            .or_default() += 1;
        send(
            swarm_id,
            None,
            false,
            &json!({ "type": "people", "people": people_here(swarm_id) }),
        );
        Self {
            swarm_id: swarm_id.to_string(),
            name: name.to_string(),
        }
    }
}

impl Drop for Here {
    fn drop(&mut self) {
        {
            let mut all = locked(&jams().people);
            if let Some(people) = all.get_mut(&self.swarm_id) {
                if let Some(windows) = people.get_mut(&self.name) {
                    *windows -= 1;
                    if *windows == 0 {
                        people.remove(&self.name);
                    }
                }
                if people.is_empty() {
                    all.remove(&self.swarm_id);
                }
            }
        }
        let people = people_here(&self.swarm_id);
        send(
            &self.swarm_id,
            None,
            false,
            &json!({ "type": "people", "people": people }),
        );
    }
}

/// Holds a guest's message for the host. A guest's words never reach an agent by themselves.
fn hold_say(state: &Shared, swarm_id: &str, by: &str, text: &str) -> Result<(), String> {
    let clean: String = recode_tape::redact::redact_string(text.trim())
        .0
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(MAX_SAY_CHARS)
        .collect();
    if clean.is_empty() {
        return Err("the message is empty".to_string());
    }
    let says = with_canvas(state, swarm_id, |canvas| {
        if canvas.says.len() >= MAX_WAITING_SAYS {
            return Err("the host has not read the messages before this one yet".to_string());
        }
        let id = canvas.says.last().map_or(1, |say| say.id + 1);
        canvas.says.push(Say {
            id,
            by: by.to_string(),
            text: clean,
        });
        Ok(json!(canvas.says))
    })?
    .ok_or("this swarm has no canvas yet")??;
    send(
        swarm_id,
        None,
        true,
        &json!({ "type": "says", "says": says }),
    );
    Ok(())
}

/// Takes a waiting message off the list, for the host to pass on or drop.
fn take_say(state: &Shared, swarm_id: &str, id: u64) -> Result<Say, String> {
    let (say, says) = with_canvas(state, swarm_id, |canvas| {
        let place = canvas.says.iter().position(|say| say.id == id)?;
        Some((canvas.says.remove(place), json!(canvas.says)))
    })?
    .flatten()
    .ok_or("that message is no longer waiting")?;
    send(
        swarm_id,
        None,
        true,
        &json!({ "type": "says", "says": says }),
    );
    Ok(say)
}

#[cfg(test)]
mod tests;
