//! What an agent leaves in the recording of its conversation, which the debugger shows.
//!
//! The journal has what was asked and done. The recording (`recode_debugger::trace`) has when: when a reply began to
//! arrive, how long a call waited for a yes, what a helper did step by step, and which messages each request carried.
//! Everything here is told about what has happened already. It changes nothing about it and never fails it, so a turn is
//! the same whether it is recorded or not.
//!
//! # Limits
//!
//! - Only a saved conversation is recorded, beside the database that has it, and not when the settings say no
//!   (`debugger.record`).
//! - While another process records the conversation this one does not. The debugger then has what the journal has.
//! - What a helper was told and found is kept, as nobody else saves it, but not what the model thought.

use crate::checked_history::{CheckedHistory, Digest, Seen};
use crate::turn_undo::TurnUndoGuard;
use crate::*;
use recode_debugger::sort::Sort;
use recode_debugger::trace::{Added, Cause, End, Kept, Rest, Trace, What};
use recode_debugger::workspace::Workspace;
use recode_debugger::{bodies, label, room};
use recode_llm::worst_case::{frame_token_bound, message_token_bound};
use std::sync::atomic::AtomicBool;

/// Records what one agent does: the main one, or a helper.
pub(crate) struct Recorder {
    trace: Trace,
    /// The files of the project. What a helper changes belongs to the call that started it.
    workspace: Option<Arc<Workspace>>,
    take: TakeId,
    run: String,
    /// Whether the message that began the turn is written down.
    has_begun: AtomicBool,
    /// How many requests the agent has made in the run.
    requests: u32,
    /// The id of the last one, whose calls come now.
    request: String,
    /// What the last one carried.
    rest: Option<Digest>,
    sent: Vec<Carried>,
    /// How many tokens it could count as at most without its messages.
    frame: u64,
    /// For a helper: how its last turn ended. A helper whose turn did not end was stopped.
    helper: Option<(End, Option<String>)>,
}

/// A message of the last request.
struct Carried {
    digest: Digest,
    /// How many tokens it and all before it can count as at most.
    tokens: u64,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some((state, code)) = &self.helper {
            self.trace.note(What::HelperEnd {
                state: *state,
                code: code.as_deref().map(Into::into),
            });
        }
    }
}

/// Lets another process record as soon as the turn is over, however it ends.
pub(crate) struct Held(Trace);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.let_go();
    }
}

/// A call that starts helpers, which record what they do as its own.
#[derive(Clone)]
pub(crate) struct Caller {
    trace: Trace,
    take: TakeId,
    run: String,
    call: String,
}

impl Caller {
    /// The recording of a helper that begins now. It ends when this is dropped.
    pub(crate) fn helper(&self, kind: &str, model: &str, task: &str) -> Recorder {
        let trace = self
            .trace
            .helper(&self.call, kind, model, &label::of_text(task));
        let mut recorder = Recorder::new(trace, None, self.take.clone());
        recorder.run.clone_from(&self.run);
        recorder.helper = Some((End::Stopped, None));
        recorder
    }
}

/// How a call ended, taken down before anything else runs that belongs to it, such as hooks.
pub(crate) struct Ended {
    state: End,
    code: Option<String>,
    /// Whether the tool gave only a part of what it had.
    is_cut: bool,
    /// When it began to run, for one that waited for others.
    since: Option<u64>,
    at: u64,
}

impl Recorder {
    fn new(trace: Trace, workspace: Option<Arc<Workspace>>, take: TakeId) -> Self {
        Self {
            trace,
            workspace,
            take,
            run: String::new(),
            has_begun: AtomicBool::new(false),
            requests: 0,
            request: String::new(),
            rest: None,
            sent: Vec::new(),
            frame: 0,
            helper: None,
        }
    }

    /// The recording of the run that begins now. `before` goes on when it is of the same conversation and nobody else
    /// has recorded since. `None` when there cannot be one.
    pub(crate) fn begin(
        before: Option<Self>,
        db: &Store,
        take: &TakeId,
        root: &Path,
        run: &RunId,
    ) -> Option<Self> {
        let going_on = before.filter(|before| before.take == *take && before.trace.take_back());
        let mut recorder = match going_on {
            Some(recorder) => recorder,
            None => {
                let folder = recode_debugger::folder(db, take)?;
                let trace = Trace::open(&folder, take, root).ok()?;
                Self::new(trace, Some(Workspace::of(&folder)), take.clone())
            }
        };
        recorder.run = run.to_string();
        recorder.has_begun = AtomicBool::new(false);
        recorder.requests = 0;
        Some(recorder)
    }

    /// Tells the recording what the looks of `guard` find in the project.
    pub(crate) fn watch(&self, guard: TurnUndoGuard) -> TurnUndoGuard {
        match &self.workspace {
            Some(workspace) => guard.watched_by(workspace.turn(&self.trace, &self.run)),
            None => guard,
        }
    }

    /// Until this is dropped nobody else records the conversation.
    pub(crate) fn held(&self) -> Held {
        Held(self.trace.clone())
    }

    fn id(&self, id: &str) -> String {
        if self.helper.is_some() {
            format!("{id}@{}", self.trace.by())
        } else {
            id.to_owned()
        }
    }

    fn call_id(&self, call: &str) -> String {
        self.id(&format!("{}/{call}", self.run))
    }

    pub(crate) fn caller(&self, call: &str) -> Caller {
        Caller {
            trace: self.trace.clone(),
            take: self.take.clone(),
            run: self.run.clone(),
            call: self.call_id(call),
        }
    }

    /// A message was saved. The first one of a turn is what the person wrote.
    pub(crate) fn saved(&self, message: &Message) {
        let label = || label::of_text(&message.text());
        if !self.has_begun.swap(true, Ordering::Relaxed) {
            self.trace.note(What::Turn {
                run: (&self.run).into(),
                message: Some(message.id.as_str().into()),
                label: label().into(),
            });
            return;
        }
        let kind = serde_json::to_value(message.meta.kind).unwrap_or_default();
        let kind = kind.as_str().unwrap_or("normal");
        // The answers of calls are told by the calls.
        if kind != "tool_results" {
            self.trace.note(What::Message {
                id: message.id.as_str().into(),
                kind: kind.into(),
                label: label().into(),
            });
        }
    }

    /// Another program that worked as a helper ended.
    pub(crate) fn program_ended(helper: Option<Self>, error: Option<&AgentError>) {
        let Some(mut helper) = helper else {
            return;
        };
        helper.helper = Some(match error {
            None => (End::Done, None),
            Some(AgentError::Stop(_)) => (End::Stopped, None),
            Some(error) => (End::Failed, Some(error.code().to_owned())),
        });
    }

    /// The turn ended like this.
    pub(crate) fn turn_ended(&mut self, outcome: &RunOutcome) {
        let (state, code) = match outcome {
            RunOutcome::Finished {
                stop: StopReason::Cancelled,
            } => (End::Stopped, None),
            RunOutcome::Finished { .. } => (End::Done, None),
            RunOutcome::Failed { code, .. } => (End::Failed, Some(code)),
        };
        if let Some(ended) = &mut self.helper {
            *ended = (state, code.cloned());
            return;
        }
        if !*self.has_begun.get_mut() {
            self.trace.note(What::Turn {
                run: (&self.run).into(),
                message: None,
                label: "".into(),
            });
        }
        self.trace.note(What::TurnEnd {
            run: (&self.run).into(),
            state,
            code: code.map(Into::into),
        });
    }

    /// A request leaves, which `checked` has looked at.
    fn request(
        &mut self,
        request: &ModelRequest,
        hash: &str,
        checked: &CheckedHistory,
        (model, window): (&str, Option<u64>),
    ) {
        self.requests += 1;
        self.request = self.id(&format!("{}.{}", self.run, self.requests));
        let now = checked.messages();
        let both = self.sent.iter().zip(now);
        let same = both.take_while(|(before, (_, now))| before.digest == now.digest);
        let same = same.count();
        let new = now.iter().skip(same);
        let added = new.map(|(message, seen)| self.added(message, seen));
        let added = added.collect();
        let rest = self.rest(request, checked.rest());
        // Only what is new is counted, however long the conversation is.
        if rest.settings.is_some() {
            self.frame = frame_token_bound(request);
        }
        self.sent.truncate(same);
        let mut tokens = self.sent.last().map_or(0, |carried| carried.tokens);
        for (message, seen) in now.iter().skip(same) {
            tokens = tokens.saturating_add(message_token_bound(message));
            self.sent.push(Carried {
                digest: seen.digest,
                tokens,
            });
        }
        self.trace.note(What::Request {
            id: (&self.request).into(),
            run: (&self.run).into(),
            step: self.requests,
            model: model.into(),
            hash: hash.into(),
            rest,
            same: u32::try_from(same).unwrap_or(u32::MAX),
            added,
            window,
            most: Some(self.frame.saturating_add(tokens)),
        });
        self.rest = checked.rest().copied();
    }

    /// A message that this request has and the last one had not.
    fn added(&self, message: &Message, seen: &Seen) -> Added<'static> {
        let id = message.id.to_string().into();
        let sort = Sort::of(message);
        // The conversation has those of the main agent.
        if self.helper.is_some()
            && let Ok(text) = serde_json::to_vec(&without_thoughts(message))
        {
            let digest = bodies::digest(&text);
            let at = self.trace.keep(&digest, &text);
            return Added(digest.into(), id, text.len() as u64, sort, at);
        }
        let digest = hex::encode(seen.digest).into();
        Added(digest, id, seen.bytes, sort, None)
    }

    /// What a request carries beside its messages, in full when it is not what the last one carried.
    fn rest(&self, request: &ModelRequest, digest: Option<&Digest>) -> Rest<'static> {
        let mut rest = Rest {
            digest: digest.map(hex::encode).unwrap_or_default().into(),
            system: None,
            parts: Vec::new(),
            tools: None,
            settings: None,
        };
        if self.rest.as_ref() != digest {
            let kept = |text: serde_json::Result<Vec<u8>>| {
                let text = text.ok()?;
                let digest = bodies::digest(&text);
                let at = self.trace.keep(&digest, &text);
                Some(Kept(digest.into(), text.len() as u64, at))
            };
            rest.system = kept(serde_json::to_vec(&request.system));
            rest.parts = crate::agent::parts_of(request);
            rest.tools = kept(serde_json::to_vec(&request.tools));
            rest.settings = Some(settings(request));
        }
        rest
    }

    /// The reply to the last request begins to arrive.
    pub(crate) fn first_word(&self) {
        self.trace.note(What::FirstToken {
            id: (&self.request).into(),
        });
    }

    pub(crate) fn request_failed(&self, code: &str, cost: Option<u64>) {
        self.trace.note(What::RequestFailed {
            id: (&self.request).into(),
            code: code.into(),
            cost,
        });
    }

    /// The reply to the last request is whole. `is_kept` says whether the conversation has it, and `is_clean` that
    /// nothing in it looks like a credential.
    pub(crate) fn replied(
        &self,
        completion: &recode_core::Completion,
        cost: Option<u64>,
        is_clean: bool,
        is_kept: bool,
    ) {
        let stop = if completion.served_by.is_some() {
            crate::agent::DIFFERENT_MODEL.to_owned()
        } else if is_clean {
            name_of(&completion.stop)
        } else {
            "details_withheld".to_owned()
        };
        let says = completion.message.blocks.iter();
        let says = says.filter(|_| is_clean).find_map(|block| match block {
            Block::Text { text } => Some(label::of_text(text)).filter(|text| !text.is_empty()),
            _ => None,
        });
        let label = says.unwrap_or_default();
        self.trace.note(What::Reply {
            id: (&self.request).into(),
            usage: completion.usage,
            cost,
            stop: stop.into(),
            message: is_kept.then(|| completion.message.id.as_str().into()),
            label: label.into(),
        });
    }

    /// The model asked for this call, whose input has the digest `input`.
    pub(crate) fn tool(&self, call: &ToolCall, effect: Effect, input: &str) {
        let effect = match effect {
            Effect::ReadOnly => "read_only",
            Effect::IdempotentEffect => "idempotent_effect",
            Effect::NonIdempotentEffect => "non_idempotent_effect",
        };
        self.trace.note(What::Tool {
            id: self.call_id(&call.id).into(),
            request: (&self.request).into(),
            name: (&call.name).into(),
            label: label::of_call(&call.input).into(),
            effect: effect.into(),
            input: input.into(),
        });
    }

    /// Somebody has to answer `about` before the call goes on.
    pub(crate) fn asked(&self, call: &str, about: &str) {
        let about = clean_text(about).unwrap_or_default();
        self.trace.note(What::Asked {
            id: self.call_id(call).into(),
            about: label::of_text(&about).into(),
        });
    }

    /// Whether the call may go on, and what the person said. `None` when they could not be asked.
    pub(crate) fn answered(&self, call: &str, yes: bool, answer: Option<&Answer>) {
        let by = match answer {
            Some(Answer::Chose { .. }) => Cause::Person,
            _ => Cause::NoAnswer,
        };
        self.trace.note(What::Answered {
            id: self.call_id(call).into(),
            yes,
            by,
        });
    }

    /// Times inside another thread, for calls that run together.
    pub(crate) fn clock(&self) -> Trace {
        self.trace.clone()
    }

    /// The process that a call started, if it did, as its answer tells.
    fn command(&self, call: &str, output: &ToolOutput) {
        let process = &output.data["process"];
        let (Some(since), at) = (process["started_us"].as_u64(), process["ended_us"].as_u64())
        else {
            return;
        };
        let place = match (output.data["booth"].as_str(), process["network"].as_str()) {
            (Some("requested"), Some("allow")) => "online",
            (Some("requested"), _) => "sandbox",
            _ => "outside",
        };
        let exit = output.data["exit_code"].as_i64();
        self.trace.note(What::Command {
            id: self.call_id(call).into(),
            place: place.into(),
            about: "".into(),
            since,
            at,
            exit: exit.and_then(|exit| i32::try_from(exit).ok()),
            cpu_us: process["cpu_us"].as_u64(),
            peak: process["peak_bytes"].as_u64(),
        });
    }

    /// The time now, as the recording has it.
    pub(crate) fn now(&self) -> u64 {
        self.trace.now()
    }

    /// The person's own check ended: whether it ran in the sandbox, since when, and its exit code.
    pub(crate) fn checked(
        &self,
        command: &str,
        (in_sandbox, since, exit): (bool, u64, Option<i32>),
    ) {
        let command = clean_text(command).unwrap_or_default();
        self.trace.note(What::Command {
            id: "".into(),
            place: if in_sandbox { "sandbox" } else { "outside" }.into(),
            about: label::of_text(&command).into(),
            since,
            at: None,
            exit,
            cpu_us: None,
            peak: None,
        });
    }

    /// The `call` ended with `output`: now, or as `times` says from when to when it ran.
    pub(crate) fn ended(
        &self,
        call: &str,
        output: &ToolOutput,
        times: Option<(u64, u64)>,
    ) -> Ended {
        self.command(call, output);
        let (state, code) = end_of(output);
        Ended {
            state,
            code,
            is_cut: is_cut(output),
            since: times.map(|times| times.0),
            at: times.map_or_else(|| self.trace.now(), |times| times.1),
        }
    }

    /// The conversation has the `answer` of the call. `None` when it could not be given.
    pub(crate) fn tool_ended(&self, call: &str, ended: Ended, answer: Option<&Block>) {
        let bytes = answer.map(|answer| match answer {
            Block::ToolResult { parts, .. } => parts.iter().map(length).sum(),
            _ => 0,
        });
        let is_late = self.trace.now().saturating_sub(ended.at) > 500;
        self.trace.note(What::ToolEnd {
            id: self.call_id(call).into(),
            state: ended.state,
            code: ended.code.map(Into::into),
            bytes,
            cut: ended.is_cut,
            since: ended.since,
            at: is_late.then_some(ended.at),
        });
    }

    /// The call ended with an error that ends the turn, too.
    pub(crate) fn broke_off(&self, call: &str, error: &AgentError) {
        let state = match error {
            AgentError::Stop(_) => End::Stopped,
            _ if error.code() == "outcome_unknown" => End::Unknown,
            _ => End::Failed,
        };
        let ended = Ended {
            state,
            code: Some(error.code().to_owned()),
            is_cut: false,
            since: None,
            at: self.trace.now(),
        };
        self.tool_ended(call, ended, None);
    }

    /// Older parts of the conversation were left out or made shorter.
    pub(crate) fn cut(&self, how: &str, before: Option<u64>, after: Option<u64>) {
        self.trace.note(What::Cut {
            how: how.into(),
            before,
            after,
        });
    }

    pub(crate) fn paused(&self, is_paused: bool) {
        let what = if is_paused {
            What::Paused
        } else {
            What::Resumed
        };
        self.trace.note(what);
    }
}

/// The model, the limits and the settings of a request. Its other parts stand by themselves.
fn settings(request: &ModelRequest) -> Value {
    // Each field is named, so that a new one has to be thought about here.
    let ModelRequest {
        model,
        system: _,
        messages: _,
        tools: _,
        server_tools,
        effort,
        max_output_tokens,
        tempo,
        show_thinking,
        channel: _,
        take: _,
        system_is_whole,
        // Another one in each turn. It follows from when that began.
        until_ms: _,
    } = request;
    serde_json::json!({
        "model": model,
        "server_tools": server_tools,
        "effort": effort,
        "max_output_tokens": max_output_tokens,
        "tempo": tempo,
        "show_thinking": show_thinking,
        "system_is_whole": system_is_whole,
    })
}

/// The message without what the model thought. That can also be in the provider's own record of it, and in blocks that
/// this build does not know.
fn without_thoughts(message: &Message) -> Message {
    let mut message = Message {
        origin: None,
        ..message.clone()
    };
    for block in &mut message.blocks {
        match block {
            Block::Thinking { text } => text.clear(),
            Block::Opaque { raw, .. } => *raw = Value::Null,
            _ => {}
        }
    }
    message
}

fn name_of(stop: &StopReason) -> String {
    let stop = serde_json::to_value(stop).unwrap_or_default();
    let name = stop["reason"].as_str().unwrap_or_default();
    name.to_owned()
}

/// Whether a tool says that it gave only a part of what it had: beside its answer, or in the last line of it.
fn is_cut(output: &ToolOutput) -> bool {
    let data = output.data.as_object();
    let is_said = data.into_iter().flatten().any(|(name, value)| {
        let is_about_it = name == "truncated" || name.ends_with("_truncated");
        is_about_it && value.as_bool() == Some(true)
    });
    let last = |text: &str| {
        let line = text.trim_end().rsplit('\n').next().unwrap_or_default();
        line.starts_with('[')
            && ["Continue with offset=", "truncated", "omitted"]
                .iter()
                .any(|mark| line.contains(mark))
    };
    is_said
        || output
            .parts
            .iter()
            .any(|part| matches!(part, Part::Text { text } if last(text)))
}

/// How a call ended, by what its answer says, and why when it did not end well.
fn end_of(output: &ToolOutput) -> (End, Option<String>) {
    let data = &output.data;
    let is = |name: &str| data.get(name).and_then(Value::as_bool) == Some(true);
    let refused = data["_recode_gate_denial_v1"]["code"].as_str();
    if let Some(code) = refused {
        return (End::Refused, Some(code.to_owned()));
    }
    let named = ["code", "error"]
        .iter()
        .find_map(|name| data[*name].as_str());
    let named = named.filter(|code| code.len() <= 64).map(str::to_owned);
    if output.text() == crate::agent::NOT_RUN {
        return (End::Stopped, Some("not_run".to_owned()));
    }
    if is("cancelled") {
        return (End::Stopped, named);
    }
    if is("outcome_unknown") {
        return (End::Unknown, named);
    }
    if !output.is_error {
        return (End::Done, None);
    }
    let ended = || {
        data["exit_code"]
            .as_i64()
            .map(|code| format!("exit_{code}"))
    };
    let code = if is("timed_out") {
        Some("timed_out".to_owned())
    } else {
        named.or_else(ended)
    };
    (End::Failed, code)
}

impl Agent {
    /// Record the turns of a saved conversation for the debugger, or not.
    pub fn set_recording(&mut self, on: bool) {
        self.is_recording = on;
        if !on {
            self.recorder = None;
        }
    }

    /// Once a day, have all recordings take no more room than they may. Nobody waits for it: what the end of this process
    /// cuts off is done after another turn.
    pub(crate) fn see_to_the_room(&self) {
        let (Some(most), Some(session)) = (self.room, &self.session) else {
            return;
        };
        let folder = recode_debugger::folder(&session.store, &session.take);
        let takes = folder.as_deref().and_then(Path::parent);
        if let Some(takes) = takes.filter(|takes| room::is_due(takes)) {
            let (takes, mine) = (takes.to_path_buf(), session.take.clone());
            let look = move || room::keep_within(&takes, most, &mine);
            let _ = std::thread::Builder::new().spawn(look);
        }
    }

    /// Tell the recording, when there is one.
    pub(crate) fn record(&self, tell: impl FnOnce(&Recorder)) {
        if let Some(recorder) = &self.recorder {
            tell(recorder);
        }
    }

    pub(crate) fn record_request(&mut self, request: &ModelRequest, hash: &str) {
        let Some(recorder) = &mut self.recorder else {
            return;
        };
        let model = ModelRef::new(self.provider.connection(), &request.model).to_string();
        let window = self.provider.caps(&request.model).context_window;
        recorder.request(request, hash, &self.checked, (&model, window));
    }

    /// For the helpers that this call starts.
    pub(crate) fn recorded_caller(&self, call: &str) -> Option<Caller> {
        Some(self.recorder.as_ref()?.caller(call))
    }

    /// Record what this agent does as a helper of `caller`, which does a `task` of this `kind`.
    pub(crate) fn record_as_helper(&mut self, caller: Option<&Caller>, kind: &str, task: &str) {
        let model = ModelRef::new(self.provider.connection(), &self.model).to_string();
        self.recorder = caller.map(|caller| caller.helper(kind, &model, task));
    }
}

fn length(part: &Part) -> u64 {
    match part {
        Part::Text { text } => text.len() as u64,
        Part::Image { source } => match source {
            recode_core::ImageSource::Base64 { data, .. } => data.len() as u64,
            recode_core::ImageSource::Url { url } => url.len() as u64,
        },
    }
}
