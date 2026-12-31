//! What a model was given with a request, what led to a failure, where the time and the money went, and what went wrong.
//!
//! # Limits
//!
//! - What a model thought is not shown, only that it did.
//! - A search for what went wrong goes on for a moment with each question. It says when it is not at the end.

use super::look::slim;
use super::viewed::{Looking, now};
use super::{Answer, Refusal, answer, clean};
use crate::Shared;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use recode_debugger::event::Event;
use recode_debugger::index::{
    Carried, Difference, Disk, Finding, Given, Group, Item, Numbers, Profile, Trail,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

/// How much of each text of a message comes at first, and when the whole text is wanted, in bytes.
const FIRST_TEXT: usize = 2 * 1024;
const WHOLE_TEXT: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct WhichRequest {
    /// The request to compare it with. Without one, the one that the same agent sent before it.
    #[serde(default)]
    against: Option<i64>,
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
    let ask = move |it: &mut Looking<'_>| {
        let event = it.index.event(id)?.ok_or_else(Refusal::no_event)?;
        let (carried, given) = given_of(it, id)?.ok_or_else(Refusal::no_event)?;
        let against = match which.against {
            Some(against) => Some(against),
            None => it.index.request_before(&event)?,
        };
        let before = against.map_or(Ok(None), |against| given_of(it, against))?;
        let difference = before
            .as_ref()
            .map(|(before, had)| Difference::between((before, had), (&carried, &given)));
        clean(&Asked {
            numbers: it.index.request(id)?,
            is_recorded: carried.is_recorded,
            messages: carried.messages.len() as u64,
            bytes: carried.messages.iter().map(|sent| sent.body.bytes).sum(),
            groups: carried.groups(),
            against: match before {
                Some((before, _)) => it.index.event(before.event)?,
                None => None,
            },
            given,
            event,
            difference,
        })
    };
    answer(&state, &headers, &take, ask).await
}

/// The messages of the request `id` and what came with them. `None` when that is no request.
fn given_of(it: &Looking<'_>, id: i64) -> Answer<Option<(Carried, Given)>> {
    let carried = it.index.carried(it.store, id)?;
    Ok(carried.map(|carried| {
        let given = carried.rest.as_ref().map(|rest| it.index.given(rest));
        (carried, given.unwrap_or_default())
    }))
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
            count: carried.messages.len() as u64,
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
    let ask = move |it: &mut Looking<'_>| {
        let now = now();
        let until = which.until.unwrap_or(now);
        let profile = it.index.profile(which.from, until, now)?;
        let steps = profile.path.iter().flat_map(|path| &path.steps);
        let steps: BTreeSet<i64> = steps.map(|step| step.event).collect();
        let steps: Vec<i64> = steps.into_iter().collect();
        Ok(Told {
            now,
            is_behind: it.is_behind,
            disk: it.index.disk(),
            steps: it.index.those(&steps)?,
            profile,
        })
    };
    answer(&state, &headers, &take, ask).await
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
