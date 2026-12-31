//! What a model was given with a request, what led to a failure, where the time and the money went, and what went wrong.
//!
//! # Limits
//!
//! - What a model thought is not shown, only that it did.
//! - A search for what went wrong goes on for a moment with each question. It says when it is not at the end.

use super::look::slim;
use super::viewed::{self, Looking, now};
use super::{Answer, Refusal, answer, answer_with, clean};
use crate::Shared;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use recode_debugger::event::Event;
use recode_debugger::index::{
    Carried, Difference, Disk, Finding, Given, Group, Index, Item, Numbers, Profile, Sent, Trail,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

/// How much of each text of a message comes at first, and when the whole text is wanted, in bytes.
const FIRST_TEXT: usize = 2 * 1024;
const WHOLE_TEXT: usize = 4 * 1024 * 1024;
/// How many messages of each of two chats are read to find those that say the same.
const MOST_READ: usize = 2_000;

#[derive(Deserialize)]
pub(super) struct WhichRequest {
    /// The request to compare it with. Without one, the one that the same agent sent before it.
    #[serde(default)]
    against: Option<i64>,
    /// The chat that one belongs to, when it is another chat. Two branches are compared like that.
    #[serde(default)]
    of: Option<String>,
}

/// What a request carried, but for the messages.
#[derive(Serialize)]
struct Asked {
    event: Event,
    numbers: Option<Numbers>,
    /// Whether it was taken down as it was sent. Otherwise it is put together from the conversation.
    is_recorded: bool,
    messages: u64,
    bytes: u64,
    groups: Vec<Group>,
    #[serde(flatten)]
    given: Given,
    against: Option<Event>,
    difference: Option<Difference>,
}

pub(super) async fn request(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    Query(which): Query<WhichRequest>,
    headers: HeaderMap,
) -> Response {
    if let Some(of) = which.of.filter(|of| *of != take) {
        let said = between(&state, (&of, which.against), (&take, id));
        return answer_with(&state, &headers, said).await;
    }
    let ask = move |it: &mut Looking<'_>| {
        let now = Request::of(it, id)?.ok_or_else(Refusal::no_event)?;
        let against = match which.against {
            Some(against) => Some(against),
            None => it.index.request_before(&now.event)?,
        };
        let before = against.map_or(Ok(None), |against| Request::of(it, against))?;
        let difference = before.as_ref().map(|before| {
            let (before, now) = ((&before.carried, &before.given), (&now.carried, &now.given));
            it.index.difference(before, now)
        });
        clean(&now.told(before, difference.transpose()?))
    };
    answer(&state, &headers, &take, ask).await
}

/// The request `id` of the chat `take` against one of another chat.
async fn between(
    state: &Arc<Shared>,
    (other, against): (&str, Option<i64>),
    (take, id): (&str, i64),
) -> Answer<String> {
    let against = against.ok_or_else(|| {
        Refusal::bad("Say with `against` which request of the other chat is meant.")
    })?;
    let (other, this) = (
        viewed::open(state, other).await?,
        viewed::open(state, take).await?,
    );
    // Never both at once: two who hold one each would wait for each other.
    let find = move |it: &mut Looking<'_>| {
        let before = Request::of(it, against)?.ok_or_else(Refusal::no_event)?;
        let messages = it.index.messages(&before.carried, 0, u64::MAX)?;
        Ok((before, messages))
    };
    let (before, old) = Arc::clone(&other).ask(find).await?;
    let compare = move |it: &mut Looking<'_>| {
        let now = Request::of(it, id)?.ok_or_else(Refusal::no_event)?;
        let new = it.index.messages(&now.carried, 0, u64::MAX)?;
        let difference = Difference::between(0, (&old, &before.given), (&new, &now.given));
        let has = says(it, &new, &difference.added);
        Ok((before, old, now, difference, has))
    };
    let (before, old, now, mut difference, has) = this.ask(compare).await?;
    let read = move |it: &mut Looking<'_>| {
        let had = says(it, &old, &difference.gone);
        difference.pair(&had, &has);
        let told = clean(&now.told(Some(before), Some(difference)))?;
        Ok(serde_json::to_string(&told)?)
    };
    other.ask(read).await
}

/// What the messages at these places say, of the first [`MOST_READ`] of them.
fn says(it: &Looking<'_>, all: &[Sent], places: &[u64]) -> Vec<Option<String>> {
    let message = |place: &u64| all.get(usize::try_from(*place).ok()?);
    let those = places.iter().take(MOST_READ).map(message);
    those.map(|sent| it.index.says(it.store, sent?)).collect()
}

/// A request to a model with what it carried.
struct Request {
    event: Event,
    numbers: Option<Numbers>,
    carried: Carried,
    given: Given,
}

impl Request {
    /// `None` when `id` is no request.
    fn of(it: &Looking<'_>, id: i64) -> Answer<Option<Self>> {
        let (Some(event), Some(carried)) = (it.index.event(id)?, it.index.carried(it.store, id)?)
        else {
            return Ok(None);
        };
        let given = carried.rest.as_ref().map(|rest| it.index.given(rest));
        Ok(Some(Self {
            numbers: it.index.request(id)?,
            event,
            given: given.unwrap_or_default(),
            carried,
        }))
    }

    fn told(self, against: Option<Self>, difference: Option<Difference>) -> Asked {
        Asked {
            is_recorded: self.carried.is_recorded(),
            messages: self.carried.count(),
            bytes: self.carried.bytes(),
            groups: self.carried.groups,
            event: self.event,
            numbers: self.numbers,
            given: self.given,
            against: against.map(|before| before.event),
            difference,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct WhichMessages {
    /// The place of the first one in the request.
    #[serde(default)]
    from: u64,
    #[serde(default)]
    limit: Option<u32>,
    /// Whether the texts are wanted whole.
    #[serde(default)]
    whole: bool,
}

#[derive(Serialize)]
struct Messages {
    messages: Vec<Item>,
    /// How many the request had.
    count: u64,
}

/// The messages of a request, page by page.
pub(super) async fn messages(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    Query(which): Query<WhichMessages>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| {
        let carried = it.index.carried(it.store, id)?;
        let carried = carried.ok_or_else(Refusal::no_event)?;
        let (limit, most) = match which.whole {
            true => (which.limit.unwrap_or(1).clamp(1, 5), WHOLE_TEXT),
            false => (which.limit.unwrap_or(50).clamp(1, 200), FIRST_TEXT),
        };
        let messages = it
            .index
            .items(it.store, &carried, which.from, limit, most)?;
        clean(&Messages {
            messages,
            count: carried.count(),
        })
    };
    answer(&state, &headers, &take, ask).await
}

/// What led to an event, and what came of it.
pub(super) async fn trail(
    State(state): State<Arc<Shared>>,
    Path((take, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| -> Answer<Trail> {
        let trail = it.index.trail(it.store, id)?;
        trail.ok_or_else(Refusal::no_event)
    };
    answer(&state, &headers, &take, ask).await
}

#[derive(Deserialize)]
pub(super) struct WhichPart {
    #[serde(default)]
    from: u64,
    #[serde(default)]
    until: Option<u64>,
}

#[derive(Serialize)]
struct Told {
    now: u64,
    is_behind: bool,
    profile: Profile,
    disk: Disk,
    /// What the steps of the path are about.
    #[serde(serialize_with = "slim")]
    steps: Vec<Event>,
}

/// Where the time and the money went in a part of the timeline, or in all of it.
pub(super) async fn profile(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    Query(which): Query<WhichPart>,
    headers: HeaderMap,
) -> Response {
    let ask = move |index: &Index, is_behind| {
        let now = now();
        let until = which.until.unwrap_or(now);
        let profile = index.profile(which.from, until, now)?;
        let steps = profile.path.iter().flat_map(|path| &path.steps);
        let steps: BTreeSet<i64> = steps.map(|step| step.event).collect();
        let steps: Vec<i64> = steps.into_iter().collect();
        let told = Told {
            now,
            is_behind,
            disk: index.disk(),
            steps: index.those(&steps)?,
            profile,
        };
        Ok(serde_json::to_string(&told)?)
    };
    let said = async {
        let viewed = viewed::open(&state, &take).await?;
        viewed.ask_beside(ask).await
    };
    answer_with(&state, &headers, said).await
}

#[derive(Deserialize)]
pub(super) struct WhichFindings {
    /// The id of the last one of the page before.
    #[serde(default)]
    after: i64,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Serialize)]
struct Findings {
    findings: Vec<Finding>,
    /// The events that they are about.
    events: Vec<Event>,
    /// Whether not everything has been searched yet.
    is_behind: bool,
}

/// What went wrong in the conversation.
pub(super) async fn findings(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    Query(which): Query<WhichFindings>,
    headers: HeaderMap,
) -> Response {
    let ask = move |it: &mut Looking<'_>| {
        let is_behind = it.index.search(now())? || it.is_behind;
        let limit = which.limit.unwrap_or(200).clamp(1, 1_000);
        let findings = it.index.findings(which.after, limit, now())?;
        let about = findings.iter().flat_map(|it| [Some(it.event), it.settled]);
        let about: BTreeSet<i64> = about.flatten().collect();
        let about: Vec<i64> = about.into_iter().collect();
        Ok(Findings {
            events: it.index.those(&about)?,
            findings,
            is_behind,
        })
    };
    answer(&state, &headers, &take, ask).await
}
