//! What a fork at a step of a chat would be: the decision that the branches begin before, what they would know of the
//! chat, and what their folders would have.
//!
//! # Limits
//!
//! - What a branch gets to know is what the chat has. When the recording says that a request carried something that was
//!   never saved with the chat, a branch does not have it.
//! - Whether a model has a price is known from what its requests in this chat cost, or from Recodeing's list. A
//!   connection that is paid by a plan can turn out to have none only when a branch starts.

use super::super::viewed::Looking;
use super::super::{Answer, Refusal};
use super::group::Kind;
use axum::http::StatusCode;
use recode_core::{Block, MessageId, ModelRef};
use recode_debugger::event::{Event, Kind as Is, State};
use recode_debugger::index::Filter;
use recode_llm::caps::caps;
use recode_llm::connect::Choice;
use std::collections::HashSet;

/// How many messages are looked through at a time.
const PAGE: u32 = 1_000;
/// What the messages of the person are called. Others are Recodeing's, or reports of helpers.
const OF_THE_PERSON: [&str; 3] = ["normal", "line_up", "punch_in"];

/// The point at which the branches leave the chat.
#[derive(Clone, Debug)]
pub(super) struct Decision {
    /// The step that they begin before.
    pub event: i64,
    pub turn: i64,
    pub kind: Kind,
    /// The last message that they have.
    pub upto: Option<String>,
    /// How many messages they have.
    pub messages: u64,
    /// The person's message there.
    pub instruction: String,
    /// How the chat went on there: its connection and model, as `connection/model`, how hard it thought, and its tools.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tools: Vec<String>,
    /// Whether the cost of the model can be known. `None` until a branch starts.
    pub has_price: Option<bool>,
}

/// The decision that the step `id` belongs to.
pub(super) fn decide(it: &mut Looking<'_>, id: i64) -> Answer<Decision> {
    let step = it.index.event(id)?.ok_or_else(Refusal::no_event)?;
    if let Some(message) = message_of(it, &step)?
        && let Some(decision) = before_message(it, &message)?
    {
        return Ok(decision);
    }
    let request = match request_behind(it, step)? {
        Some(request) => request,
        None => {
            let message = "Nothing was asked of a model at this step or before it, so there is nothing to go on from.";
            let status = StatusCode::CONFLICT;
            return Err(Refusal::new(status, "no_request", message));
        }
    };
    before_answer(it, &request)
}

/// The message of the person that `step` is, or that its turn began with.
fn message_of(it: &Looking<'_>, step: &Event) -> Answer<Option<Event>> {
    let message = match (step.kind, step.parent) {
        (Is::Message, _) => Some(step.clone()),
        (Is::Turn, Some(message)) => it.index.event(message)?,
        _ => None,
    };
    let is_own = |event: &Event| OF_THE_PERSON.contains(&event.name.as_str());
    Ok(message.filter(|event| event.kind == Is::Message && is_own(event)))
}

/// Of the main agent only: what a helper was asked is not in the chat.
fn requests() -> Filter {
    Filter {
        kinds: vec![Is::Request],
        by: vec![0],
        ..Filter::default()
    }
}

/// The request of the main agent that led to `step`. What nobody asked for, such as a break, belongs to the one before.
fn request_behind(it: &Looking<'_>, step: Event) -> Answer<Option<Event>> {
    let id = step.id;
    let is_turn = step.kind == Is::Turn;
    let mut at = Some(step);
    let mut seen = HashSet::new();
    while let Some(event) = at.take_if(|event| seen.insert(event.id)) {
        if event.kind == Is::Request && event.by == 0 {
            return Ok(Some(event));
        }
        at = event.parent.map_or(Ok(None), |up| it.index.event(up))?;
    }
    if is_turn && let Some(first) = it.index.next(id, &requests())? {
        return Ok(Some(first));
    }
    Ok(it.index.previous(id, &requests())?)
}

/// The history without `message` and what came after it. `None` when it ends in the middle of the agent's work: the
/// person wrote while a call was running.
fn before_message(it: &Looking<'_>, message: &Event) -> Answer<Option<Decision>> {
    let Some(of) = message.of.as_deref() else {
        return Ok(None);
    };
    let (mut upto, mut messages, mut is_there) = (None, 0, false);
    for_each_mark(it, |mark| {
        is_there = mark.id.as_str() == of;
        if !is_there {
            (upto, messages) = (Some(mark.id.clone()), messages + 1);
        }
        !is_there
    })?;
    if !is_there {
        return Ok(None);
    }
    if let Some(upto) = &upto
        && !it.store.is_answered(&it.take.id, upto)?
    {
        return Ok(None);
    }
    let own = MessageId::parse(of).map_err(|_| Refusal::no_event())?;
    let own = it.store.message(&it.take.id, &own)?.message;
    let texts = own.blocks.iter().filter_map(|block| match block {
        Block::Text { text } => Some(text.as_str()),
        _ => None,
    });
    let instruction = texts.collect::<Vec<_>>().join("\n");
    let answer = it.index.next(message.id, &requests())?;
    let answer = match answer {
        Some(answer) => Some(answer),
        None => it.index.previous(message.id, &requests())?,
    };
    let decision = Decision {
        event: message.id,
        turn: message.turn.unwrap_or(message.id),
        kind: Kind::Message,
        upto: upto.map(|id| id.to_string()),
        messages,
        instruction,
        model: Some(it.take.model.to_string()),
        effort: None,
        tools: Vec::new(),
        has_price: None,
    };
    with_answer(it, decision, answer.as_ref()).map(Some)
}

/// The history that the request `answer` carried.
fn before_answer(it: &Looking<'_>, answer: &Event) -> Answer<Decision> {
    let carried = it.index.carried(it.store, answer.id)?;
    let carried = carried.ok_or_else(Refusal::no_event)?;
    let sent: HashSet<&str> = carried.messages.iter().map(|sent| &*sent.message).collect();
    let mut left = sent.len();
    let (mut upto, mut messages, mut count) = (None, 0, 0);
    // The last in the chat, which need not be the last in the request: a summary stands before what it does not cover.
    for_each_mark(it, |mark| {
        count += 1;
        if sent.contains(mark.id.as_str()) {
            (upto, messages) = (Some(mark.id.to_string()), count);
            left -= 1;
        }
        left > 0
    })?;
    let decision = Decision {
        event: answer.id,
        turn: answer.turn.unwrap_or(answer.id),
        kind: Kind::Request,
        upto,
        messages,
        instruction: String::new(),
        model: None,
        effort: None,
        tools: Vec::new(),
        has_price: None,
    };
    with_answer(it, decision, Some(answer))
}

/// Goes through the messages of the chat until `look` says that it has seen enough.
fn for_each_mark(
    it: &Looking<'_>,
    mut look: impl FnMut(&recode_store::MessageMark) -> bool,
) -> Answer<()> {
    let mut after = 0;
    loop {
        let marks = it.store.marks_after(&it.take.id, after, PAGE)?;
        for mark in &marks {
            after = mark.seq;
            if !look(mark) {
                return Ok(());
            }
        }
        if marks.len() < PAGE as usize {
            return Ok(());
        }
    }
}

/// `decision` with how the request `answer` was sent.
fn with_answer(
    it: &Looking<'_>,
    mut decision: Decision,
    answer: Option<&Event>,
) -> Answer<Decision> {
    let Some(answer) = answer else {
        return Ok(decision);
    };
    if ModelRef::parse(&answer.name).is_ok() {
        decision.model = Some(answer.name.clone());
    }
    if let Some(rest) = it.index.rest(answer.id)? {
        let given = it.index.given(&rest);
        let effort = given
            .settings
            .as_ref()
            .and_then(|all| all["effort"].as_str());
        decision.effort = effort.map(str::to_owned);
        let tools = given.tools.unwrap_or_default().into_iter();
        decision.tools = tools.map(|tool| tool.name).collect();
    }
    let numbers = it.index.request(answer.id)?;
    let is_done = answer.state == State::Done;
    decision.has_price = match numbers {
        Some(numbers) if numbers.cost.is_some() => Some(true),
        Some(numbers) if is_done && numbers.usage.input.is_some() => Some(false),
        _ => decision.model.as_deref().and_then(is_listed),
    };
    Ok(decision)
}

/// Whether Recodeing's list has a price for `model`. `None` when a plan pays for it, or when it is not on the list.
fn is_listed(model: &str) -> Option<bool> {
    let model = ModelRef::parse(model).ok()?;
    let is_keyed = matches!(
        Choice::parse(&model.connection)?,
        Choice::Anthropic | Choice::Openai | Choice::Gemini | Choice::Deepseek | Choice::Openrouter
    );
    (is_keyed && caps(&model.model).price.is_some()).then_some(true)
}
