//! One reply of the model, as Codex tells it.
//!
//! Codex works through a whole turn by itself: it asks OpenAI, asks Recodeing for the tools, and asks OpenAI again. Here
//! each answer of OpenAI is a reply of its own. It ends when the answer was counted and every call in it was asked for,
//! and Codex waits until the next request brings the results.
//!
//! What was seen with 0.180.0 and is built on here:
//!
//! - A whole item comes twice: for show, and as OpenAI sent it (`rawResponseItem/completed`). The second one is saved.
//! - A tool is asked for as soon as its call is written. The count (`rawResponse/completed`) may come before or after, and
//!   in the second case after the result too. What a tool returned is written down after the count.
//! - A call of a tool that does not exist, or one that cannot be read, is answered by Codex, which then asks OpenAI again.
//! - When the line breaks off, whole items stay, the rest is lost, and no count comes. Codex asks OpenAI again by itself.
//!   It says so, but not for the first time in a request, and after a call only when it has the result. Its log does at
//!   once.

use super::process::BROKE_OFF;
use super::run::Run;
use super::{CodexError, Place, failure, items, keep};
use crate::openai_responses_impl::{FAMILY, response};
use futures_util::stream;
use recode_core::{
    Block, CancellationToken, Completion, EventStream, LlmError, ModelRequest, StopReason,
    StreamEvent, Usage,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::{Duration, SystemTime};

/// How long until the clock is looked at again. A timer stands still while the computer sleeps.
const LOOK_AT_CLOCK: Duration = Duration::from_secs(60);

/// What an isolated thread can have. Anything else is a tool of Codex's own, or came from the person's settings.
const EXPECTED: [&str; 6] = [
    "userMessage",
    "agentMessage",
    "reasoning",
    "dynamicToolCall",
    "functionCallOutput",
    "contextCompaction",
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Thinking,
    Call,
}

/// A part of the reply that was shown.
struct Part {
    kind: Kind,
    /// The number of its item, or of the call.
    item: String,
    /// What it says, or the input of the call.
    text: String,
    /// The tool that is called.
    name: String,
    is_whole: bool,
}

struct Reply {
    /// `None` once the reply is over.
    run: Option<Run>,
    /// Where it waits for the next request.
    place: Option<Place>,
    request: ModelRequest,
    cancel: CancellationToken,
    silence: Duration,
    events: VecDeque<StreamEvent>,
    model: String,
    has_begun: bool,
    /// The items that the model began and has not ended.
    begun: Vec<String>,
    parts: Vec<Part>,
    /// Everything that is saved of it, in order.
    wire: Vec<Value>,
    /// The calls that are Recodeing's to run.
    calls: Vec<String>,
    /// The calls that Codex answers itself, each with what it says to them.
    refused: Vec<(String, String)>,
    usage: Option<Usage>,
    /// A part of it was lost that may have cost something.
    lost_some: bool,
    /// What the person was told about a wait that still lasts.
    told: Option<String>,
    failure: Option<Value>,
}

pub(super) fn stream(
    mut run: Run,
    request: ModelRequest,
    cancel: CancellationToken,
    silence: Duration,
    place: Option<Place>,
) -> EventStream {
    let reply = Reply {
        wire: run.deadline.take().into_iter().collect(),
        run: Some(run),
        place,
        cancel,
        silence,
        events: VecDeque::new(),
        model: request.model.clone(),
        request,
        has_begun: false,
        begun: Vec::new(),
        parts: Vec::new(),
        calls: Vec::new(),
        refused: Vec::new(),
        usage: None,
        lost_some: false,
        told: None,
        failure: None,
    };
    Box::pin(stream::unfold(reply, |mut reply| async move {
        let event = reply.next().await?;
        Some((event, reply))
    }))
}

impl Reply {
    async fn next(&mut self) -> Option<Result<StreamEvent, LlmError>> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Some(Ok(event));
            }
            // Without it the program is gone, and the stream is over.
            let run = self.run.take()?;
            if let Err(error) = self.read(run).await {
                return Some(Err(error));
            }
        }
    }

    /// Reads one line of `run` and puts it back into its place, unless the reply is over.
    async fn read(&mut self, mut run: Run) -> Result<(), LlmError> {
        let left = run.until.duration_since(SystemTime::now());
        let left = left.unwrap_or_default();
        if left.is_zero() {
            return self.runs_out_of_time(run);
        }
        let waits_for_count = self.usage.is_none() && self.is_asked_for_all(&run);
        let pause = if waits_for_count {
            self.silence
        } else {
            LOOK_AT_CLOCK
        };
        let line = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(LlmError::Cancelled),
            line = run.process.next() => Some(line.map_err(CodexError::into_llm_error)?),
            () = tokio::time::sleep(pause.min(left)) => None,
        };
        match line {
            Some(line) => self.take(run, line),
            None if waits_for_count && self.silence <= left => {
                self.lost_some = true;
                self.finish(run, StopReason::ToolUse)
            }
            None => {
                self.run = Some(run);
                Ok(())
            }
        }
    }

    /// Whether there are calls, and Codex asked for every one of them.
    fn is_asked_for_all(&self, run: &Run) -> bool {
        let is_asked = |call: &String| run.waiting.iter().any(|(_, asked)| asked == call);
        !self.calls.is_empty() && self.calls.iter().all(is_asked)
    }

    fn take(&mut self, mut run: Run, line: Value) -> Result<(), LlmError> {
        let Some(method) = line["method"].as_str() else {
            // An answer that nobody waits for any more.
            self.run = Some(run);
            return Ok(());
        };
        let params = &line["params"];
        let of = params["turnId"].as_str().or(params["turn"]["id"].as_str());
        // What the thread was given before the turn is told as well, under another number.
        let is_of_another = of.is_some_and(|of| Some(of) != run.turn.as_deref());
        let is_question = line.get("id").is_some();
        if is_question && (is_of_another || method != "item/tool/call") {
            let error = json!({"code": -32601, "message": "Recodeing does not do this"});
            run.process.tell(&json!({"id": line["id"], "error": error}));
        } else if !is_of_another {
            if self.usage.is_some() && self.calls.is_empty() && self.is_next_reply(&line) {
                // Codex goes on by itself. The reply that was counted is whole.
                run.process.put_back(line);
                return self.finish(run, StopReason::PauseTurn);
            }
            match method {
                "turn/completed" => return self.ends(run, &params["turn"]),
                "item/tool/call" => self.is_asked(&mut run, &line)?,
                "rawResponse/completed" => self.is_counted(&mut run, &params["usage"])?,
                "error" => self.is_told_of_error(&mut run, params),
                BROKE_OFF => self.breaks_off(&run, params["message"].as_str().unwrap_or_default()),
                _ => self.goes_on(&mut run, method, params)?,
            }
        }
        // Nobody knows what a reply cost of which a part was lost, so its count is not waited for.
        if (self.usage.is_some() || self.lost_some) && self.is_asked_for_all(&run) {
            return self.finish(run, StopReason::ToolUse);
        }
        self.run = Some(run);
        Ok(())
    }

    /// Whether `line` comes after a reply that was counted and has nothing for Recodeing to do.
    fn is_next_reply(&self, line: &Value) -> bool {
        let item = &line["params"]["item"];
        match line["method"].as_str().unwrap_or_default() {
            "rawResponseItem/completed" => {
                let call = item["call_id"].as_str();
                let is_answer = item["type"] == "function_call_output";
                !(is_answer && self.refused.iter().any(|(of, _)| Some(of.as_str()) == call))
            }
            "item/started"
            | "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "rawResponse/completed"
            | "error"
            | BROKE_OFF => true,
            _ => false,
        }
    }

    fn goes_on(&mut self, run: &mut Run, method: &str, params: &Value) -> Result<(), LlmError> {
        let text = |name: &str| params[name].as_str().unwrap_or_default();
        match method {
            "item/started" => {
                let kind = params["item"]["type"].as_str().unwrap_or_default();
                if !EXPECTED.contains(&kind) {
                    let what = kind.to_owned();
                    return Err(CodexError::NotAlone { what }.into_llm_error());
                }
                // Codex shortened the conversation, which is a request that is not counted.
                self.lost_some |= kind == "contextCompaction";
                if matches!(kind, "agentMessage" | "reasoning") {
                    let item = params["item"]["id"].as_str().unwrap_or_default();
                    self.begun.push(item.to_owned());
                }
            }
            "item/agentMessage/delta" => self.says(Kind::Text, text("itemId"), text("delta")),
            "item/reasoning/summaryTextDelta" => {
                self.says(Kind::Thinking, text("itemId"), text("delta"));
            }
            "rawResponseItem/completed" => self.is_written(run, &params["item"]),
            "model/rerouted" => text("toModel").clone_into(&mut self.model),
            _ => {}
        }
        Ok(())
    }

    fn begins(&mut self) {
        self.told = None;
        if !self.has_begun {
            self.has_begun = true;
            let model = self.model.clone();
            self.events.push_back(StreamEvent::Start { model });
        }
    }

    /// More of the part that belongs to `item`.
    fn says(&mut self, kind: Kind, item: &str, more: &str) {
        if more.is_empty() {
            return;
        }
        self.begins();
        let known = self.parts.iter().position(|part| part.item == item);
        let at = known.unwrap_or(self.parts.len());
        if known.is_none() {
            self.parts.push(Part {
                kind,
                item: item.to_owned(),
                text: String::new(),
                name: String::new(),
                is_whole: false,
            });
        }
        self.parts[at].text.push_str(more);
        self.events.push_back(delta(kind, at, more.to_owned()));
    }

    /// The part that belongs to `item` is whole, and says `text`.
    fn is_whole(&mut self, kind: Kind, item: &str, text: &str) {
        self.begun.retain(|begun| begun != item);
        let known = self.parts.iter().position(|part| part.item == item);
        let shown = known.map_or("", |at| self.parts[at].text.as_str());
        let Some(rest) = text.strip_prefix(shown).map(str::to_owned) else {
            // Its beginning was taken back, as word of a break came late.
            self.parts.retain(|part| part.item != item);
            self.starts_over();
            return self.is_whole(kind, item, text);
        };
        self.says(kind, item, &rest);
        if let Some(at) = self.parts.iter().position(|part| part.item == item) {
            self.parts[at].is_whole = true;
            let index = index(at);
            self.events.push_back(StreamEvent::BlockEnd { index });
        }
    }

    /// An item as OpenAI sent it, or one that it was sent.
    fn is_written(&mut self, run: &mut Run, item: &Value) {
        let text = |name: &str| item[name].as_str().unwrap_or_default();
        let of_parts = |parts: &Value| -> String {
            let parts = parts.as_array().into_iter().flatten();
            parts.filter_map(|part| part["text"].as_str()).collect()
        };
        match (text("type"), text("role")) {
            ("message", "assistant") => {
                self.begins();
                self.is_whole(Kind::Text, text("id"), &of_parts(&item["content"]));
            }
            ("reasoning", _) => {
                self.begins();
                self.is_whole(Kind::Thinking, text("id"), &of_parts(&item["summary"]));
            }
            ("function_call", _) => self.calls(text("call_id"), text("name"), text("arguments")),
            ("function_call_output", _) => {
                let call = text("call_id");
                run.unwritten.retain(|unwritten| unwritten != call);
                // The results from here are in the conversation already.
                if run.answered.iter().any(|answered| answered == call) {
                    return;
                }
                self.is_refused(call);
            }
            // Of what Codex puts in, only this is new: the instructions and what the thread was given are ours.
            ("message", "developer")
                if of_parts(&item["content"]).starts_with("<current_time_reminder>") => {}
            _ => return,
        }
        self.wire
            .push(items::saved(item.clone(), &self.request.tools));
    }

    fn calls(&mut self, call: &str, name: &str, arguments: &str) {
        self.begins();
        let ours = items::our_name(name, &self.request.tools);
        let unread = serde_json::from_str::<Value>(arguments).err();
        let (Some(ours), None) = (ours, &unread) else {
            // In the words of Codex, which come too late to be saved here when other calls are still to be run.
            let words = match unread {
                Some(error) if ours.is_some() => {
                    format!("failed to parse function arguments: {error}")
                }
                _ => format!("unsupported call: {name}"),
            };
            self.refused.push((call.to_owned(), words));
            return;
        };
        self.calls.push(call.to_owned());
        self.parts.push(Part {
            kind: Kind::Call,
            item: call.to_owned(),
            text: arguments.to_owned(),
            name: ours.to_owned(),
            is_whole: true,
        });
        self.shows(self.parts.len() - 1);
    }

    /// Codex has answered `call` itself.
    fn is_refused(&mut self, call: &str) {
        let others = self.calls.len();
        self.calls.retain(|ours| ours != call);
        if self.calls.len() < others {
            self.parts.retain(|part| part.item != call);
            self.starts_over();
            self.refused.push((call.to_owned(), String::new()));
        }
    }

    /// Codex wants a call to be run. It has told what OpenAI sent of it before, or this version tells no such things.
    fn is_asked(&self, run: &mut Run, line: &Value) -> Result<(), LlmError> {
        let call = line["params"]["callId"].as_str().unwrap_or_default();
        if !self.calls.iter().any(|ours| ours == call) {
            return Err(CodexError::NoItems.into_llm_error());
        }
        run.waiting.push((line["id"].clone(), call.to_owned()));
        Ok(())
    }

    fn is_counted(&mut self, run: &mut Run, usage: &Value) -> Result<(), LlmError> {
        run.owes_a_count = false;
        // The one before ended without its count, as its calls were run first.
        if !run.unwritten.is_empty() {
            return Ok(());
        }
        self.begins();
        // What began and never ended was lost with a line that broke off.
        let lost = std::mem::take(&mut self.begun);
        self.lost_some |= !lost.is_empty();
        self.withdraws(|part| lost.contains(&part.item));
        let usage = json!({"usage": {
            "input_tokens": usage["inputTokens"],
            "input_tokens_details": {
                "cached_tokens": usage["cachedInputTokens"],
                "cache_write_tokens": usage["cacheWriteInputTokens"],
            },
            "output_tokens": usage["outputTokens"],
            "output_tokens_details": {"reasoning_tokens": usage["reasoningOutputTokens"]},
        }});
        self.usage = Some(Usage {
            web_searches: Some(0),
            ..crate::counts::responses("the Codex program", &usage)?
        });
        Ok(())
    }

    /// Whether OpenAI has begun with the reply.
    fn is_at_work(&self) -> bool {
        self.has_begun || !self.begun.is_empty()
    }

    fn is_told_of_error(&mut self, run: &mut Run, params: &Value) {
        let error = &params["error"];
        if params["willRetry"] != true {
            self.failure = Some(error.clone());
            return;
        }
        let words = match error["additionalDetails"].as_str() {
            None | Some("") => error["message"].as_str().unwrap_or("no reason"),
            Some(details) => details,
        };
        let (_, status) = failure::kind_of(error);
        let is_of_last = std::mem::take(&mut run.owes_a_count);
        if is_of_last {
            self.told = run.told.take();
        }
        self.lost_some |= self.is_at_work() || !(is_of_last || failure::is_refused(words, status));
        self.waits(words);
    }

    /// The log says with `words` that an answer of OpenAI ended without a count.
    fn breaks_off(&mut self, run: &Run, words: &str) {
        // Until what the tools returned is written down, it was the answer that called them.
        if !run.unwritten.is_empty() {
            return;
        }
        let is_break = failure::is_break(words);
        let is_at_work = self.is_at_work();
        self.lost_some |= is_break || is_at_work;
        // For another reason Codex gives up, and says so itself.
        if is_break || (is_at_work && failure::is_refused(words, None)) {
            self.waits(words);
        }
    }

    /// Codex asks OpenAI again by itself, for the reason that its `words` name. The app knows from "The agent waits" that it
    /// has to say so for as long as it lasts.
    fn waits(&mut self, words: &str) {
        // Codex adds the address, and a number for OpenAI.
        let words = words.split(", url: ").next().unwrap_or(words);
        let message = if words.starts_with("Connection failed") {
            "No connection to OpenAI. The agent waits and goes on by itself when it is back."
                .to_owned()
        } else if words.starts_with("stream disconnected") {
            "The connection to OpenAI broke off. The agent waits while Codex asks again.".to_owned()
        } else {
            format!("OpenAI did not answer ({words}). The agent waits while Codex asks again.")
        };
        // First, so that what is shown once more is not taken for the answer after the wait.
        self.withdraws(|part| !part.is_whole);
        if self.told.as_ref() != Some(&message) {
            self.told = Some(message.clone());
            self.events.push_back(StreamEvent::Waiting { message });
        }
    }

    /// Takes back the parts that are lost.
    fn withdraws(&mut self, is_lost: impl Fn(&Part) -> bool) {
        if self.parts.iter().any(&is_lost) {
            self.parts.retain(|part| !is_lost(part));
            self.starts_over();
        }
    }

    /// What was shown is no longer the reply. Shows what is.
    fn starts_over(&mut self) {
        let model = self.model.clone();
        self.events.push_back(StreamEvent::Start { model });
        for at in 0..self.parts.len() {
            self.shows(at);
        }
    }

    /// Shows a whole part.
    fn shows(&mut self, at: usize) {
        let part = &self.parts[at];
        let index = index(at);
        if part.kind == Kind::Call {
            let (id, name) = (part.item.clone(), part.name.clone());
            let start = StreamEvent::ToolCallStart { index, id, name };
            self.events.push_back(start);
        }
        let shown = delta(part.kind, at, part.text.clone());
        self.events.push_back(shown);
        self.events.push_back(StreamEvent::BlockEnd { index });
    }

    /// The turn is over.
    fn ends(&mut self, mut run: Run, turn: &Value) -> Result<(), LlmError> {
        run.turn = None;
        match turn["status"].as_str() {
            Some("completed") => {}
            Some("failed") => {
                let told = Some(&turn["error"]).filter(|error| !error.is_null());
                let error = told.or(self.failure.as_ref()).unwrap_or(&Value::Null);
                let is_at_work = self.is_at_work() || self.lost_some;
                return Err(failure::of(error, is_at_work, &self.request.model));
            }
            _ => {
                return Err(LlmError::Stream {
                    message: "the Codex program stopped the turn".into(),
                });
            }
        }
        if self.parts.iter().any(|part| !part.is_whole) {
            return Err(CodexError::NoItems.into_llm_error());
        }
        let is_empty = !self.wire.iter().any(is_of_model);
        let stop = if is_empty {
            StopReason::Refusal {
                category: None,
                explanation: Some(
                    "the answer has no words. Codex passes none on when the model declines".into(),
                ),
            }
        } else {
            StopReason::EndTurn
        };
        self.finish(run, stop)
    }

    /// The day is over while the model answers. The program is stopped, as it would go on.
    fn runs_out_of_time(&mut self, run: Run) -> Result<(), LlmError> {
        self.lost_some |= self.usage.is_none();
        self.withdraws(|part| !part.is_whole);
        self.place = None;
        let name = StopReason::OUT_OF_TIME.into();
        self.finish(run, StopReason::Other { name })
    }

    fn finish(&mut self, mut run: Run, stop: StopReason) -> Result<(), LlmError> {
        // OpenAI takes no conversation that has a call without an answer.
        for (call, words) in std::mem::take(&mut self.refused) {
            let is_answer = |item: &Value| {
                item["type"] == "function_call_output" && item["call_id"] == call.as_str()
            };
            if !self.wire.iter().any(is_answer) {
                let answer =
                    json!({"type": "function_call_output", "call_id": call, "output": words});
                self.wire.push(answer);
            }
            run.answered.push(call);
        }
        run.owes_a_count = self.usage.is_none();
        run.told = self.told.take();
        let usage = self.usage.filter(|_| !self.lost_some).unwrap_or_default();
        let completion = self.completion(stop, usage)?;
        if let Some(place) = &self.place {
            run.note(&self.request.messages, &completion.message);
            keep(place, self.request.take.clone(), run);
        }
        self.events.push_back(StreamEvent::Usage { usage });
        let completion = Box::new(completion);
        self.events.push_back(StreamEvent::Done { completion });
        Ok(())
    }

    fn completion(&mut self, stop: StopReason, usage: Usage) -> Result<Completion, LlmError> {
        let wire = std::mem::take(&mut self.wire);
        let is_ours = |item: &Value| {
            let call = item["call_id"].as_str();
            self.calls.iter().any(|ours| Some(ours.as_str()) == call)
        };
        let (shown, others): (Vec<&Value>, Vec<&Value>) = wire
            .iter()
            .filter(|item| is_of_model(item))
            .partition(|item| item["type"] != "function_call" || is_ours(item));
        let value = json!({"status": "completed", "model": self.model, "output": shown});
        let mut completion = response(value, &self.request.model)?;
        // A call that nobody runs is no call for the agent, and stays a part of the conversation.
        let others = others.into_iter().map(|item| Block::Opaque {
            family: FAMILY.into(),
            raw: item.clone(),
        });
        completion.message.blocks.extend(others);
        if let Some(origin) = &mut completion.message.origin {
            origin.wire = Value::Array(wire);
        }
        completion.message.meta.usage = Some(usage);
        completion.message.meta.stop = Some(stop.clone());
        completion.stop = stop;
        completion.usage = usage;
        Ok(completion)
    }
}

/// Whether the model wrote `item`. The others were told to it.
fn is_of_model(item: &Value) -> bool {
    item["role"] != "developer" && item["type"] != "function_call_output"
}

fn index(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX)
}

fn delta(kind: Kind, at: usize, delta: String) -> StreamEvent {
    let index = index(at);
    match kind {
        Kind::Text => StreamEvent::Text { index, delta },
        Kind::Thinking => StreamEvent::Thinking { index, delta },
        Kind::Call => StreamEvent::ToolCallInput { index, delta },
    }
}
