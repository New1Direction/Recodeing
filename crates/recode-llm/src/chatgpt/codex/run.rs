//! A conversation that a running Codex holds.

use super::process::{FOLDER, Process};
use super::{CodexError, items};
use crate::sent_history::SentHistory;
use recode_core::{LlmError, Message, ModelRequest, Role};
use serde_json::{Value, json};
use std::path::Path;
use std::time::SystemTime;

/// What an isolated thread does not say about the mode, in our words.
const ABOUT_THE_MODE: &str = "The person gave you this task in persistent mode and has probably left. You decide yourself how long you work on it, up to the time that the conversation names. That time is a limit and no goal: end when the task is done.

- Work until the goal is reached and you have checked that it is. A first version that works is only the beginning: look for its weak points, try them, and repair what you find.
- When something fails, find out why and try another way. Do not stop to report on a part of the work or to ask whether you should go on.
- Before you end, ask yourself what you would do if the person wrote \"go on\". If that belongs to the task, do it now.
- More time does not make the task larger. Leave out what was not asked for. Do nothing outside the project that cannot be undone, unless the person asked for it.
- A refusal, an approval that was not given and a limit are answers. Do not look for a way around them.
- When only the person can decide something, do everything else first, and say at the end what you need from them.
- You are told the time as you go. Leave the work in a good state before it is over.";

/// What a thread was opened with. It stays so.
#[derive(Debug, PartialEq)]
struct Opened {
    model: String,
    instructions: String,
    tools: Vec<Value>,
}

impl Opened {
    fn by(request: &ModelRequest) -> Self {
        let parts = request.system.iter().map(|part| part.text.as_str());
        Self {
            model: request.model.clone(),
            instructions: parts.collect::<Vec<_>>().join("\n\n"),
            tools: items::tools(&request.tools),
        }
    }
}

#[derive(Debug)]
pub(super) struct Run {
    pub(super) process: Process,
    thread: String,
    opened: Opened,
    /// The turn that is under way. Without one, Codex waits for a message.
    pub(super) turn: Option<String>,
    /// What it has of the conversation: what it was sent, and its reply to that.
    has: Option<(usize, SentHistory, SentHistory)>,
    /// The calls that wait for a result, each with the number of Codex's question.
    pub(super) waiting: Vec<(Value, String)>,
    /// The calls of this turn whose result the conversation has. Codex tells of each of them once more.
    pub(super) answered: Vec<String>,
    /// Those of them that Codex has not written down yet.
    pub(super) unwritten: Vec<String>,
    /// The last reply ended before its count came.
    pub(super) owes_a_count: bool,
    /// What the person was told about it, when it broke off.
    pub(super) told: Option<String>,
    /// When the turn has to be over.
    pub(super) until: SystemTime,
    /// What the model was told about that, for the reply that comes next.
    pub(super) deadline: Option<Value>,
}

impl Run {
    /// Opens a thread in a new program, gives it the whole conversation and lets the model answer. Nothing is told before
    /// the program has shown that it is the right one.
    pub(super) async fn begin(
        program: &Path,
        request: &ModelRequest,
        account: Option<&str>,
    ) -> Result<Self, LlmError> {
        let history = items::of(request)?;
        let opened = Opened::by(request);
        let unsent = CodexError::into_unsent;
        let mut process = Process::start(program).map_err(unsent)?;
        let thread = open(&mut process, &opened, account).await.map_err(unsent)?;
        let mut run = Self {
            process,
            thread,
            opened,
            turn: None,
            has: None,
            waiting: Vec::new(),
            answered: Vec::new(),
            unwritten: Vec::new(),
            owes_a_count: false,
            told: None,
            until: items::until(request).unwrap_or_else(items::in_a_day),
            deadline: None,
        };
        run.give(history).await.map_err(unsent)?;
        run.start_turn(request).await?;
        Ok(run)
    }

    /// Goes on with `request`. `None` when it does more than add to what Codex has: then the conversation has to begin
    /// anew, and nothing of this one was sent.
    pub(super) async fn go_on(mut self, request: &ModelRequest) -> Result<Option<Self>, LlmError> {
        let Some(new) = self.added_by(request) else {
            return Ok(None);
        };
        let Some(answers) = items::answers(new, &self.waiting) else {
            return Ok(None);
        };
        let mut given = items::of_messages(new)?;
        given.retain(|item| item["type"] != "function_call_output");
        let is_idle = self.turn.is_none();
        // What the person writes after a turn that was stopped, or whose day was over, is another task.
        if let Some(until) = items::until(request).filter(|until| !is_idle && *until != self.until)
        {
            self.until = until;
            self.deadline = items::new_deadline(until, &request.messages);
            given.extend(self.deadline.clone());
        }
        // What is added while the model goes on by itself could come after its last word. Recodeing's agent adds nothing then.
        let is_late = !is_idle && self.waiting.is_empty() && !given.is_empty();
        if self.process.is_over() || is_late || (is_idle && given.is_empty()) {
            return Ok(None);
        }
        // Codex puts this after the results, and before the model answers them.
        if self.give(given).await.is_err() {
            return Ok(None);
        }
        if is_idle {
            self.until = items::until(request).unwrap_or_else(items::in_a_day);
            self.start_turn(request).await?;
            return Ok(Some(self));
        }
        for ((number, call), answer) in std::mem::take(&mut self.waiting).into_iter().zip(answers) {
            self.process.tell(&json!({"id": number, "result": answer}));
            self.unwritten.push(call.clone());
            self.answered.push(call);
        }
        Ok(Some(self))
    }

    /// What `request` adds to what Codex has.
    fn added_by<'a>(&self, request: &'a ModelRequest) -> Option<&'a [Message]> {
        let (length, sent, reply) = self.has.as_ref()?;
        if self.opened != Opened::by(request) || !sent.is_prefix_of(&request.messages) {
            return None;
        }
        let rest = &request.messages[*length..];
        let new = rest.get(1..).filter(|_| reply.is_prefix_of(rest))?;
        let is_answer = |message: &Message| message.role == Role::Assistant;
        (!new.iter().any(is_answer)).then_some(new)
    }

    /// Codex has `messages` now, and `reply` after them.
    pub(super) fn note(&mut self, messages: &[Message], reply: &Message) {
        let reply = SentHistory::of(std::slice::from_ref(reply));
        self.has = Some((messages.len(), SentHistory::of(messages), reply));
    }

    async fn give(&mut self, items: Vec<Value>) -> Result<(), CodexError> {
        if items.is_empty() {
            return Ok(());
        }
        let params = json!({"threadId": self.thread, "items": items});
        self.process.ask("thread/inject_items", params).await?;
        Ok(())
    }

    /// Lets the model answer what the thread has. From here on OpenAI may have work with it.
    async fn start_turn(&mut self, request: &ModelRequest) -> Result<(), LlmError> {
        self.deadline = items::new_deadline(self.until, &request.messages);
        let deadline = self.deadline.iter().cloned().collect();
        self.give(deadline).await.map_err(CodexError::into_unsent)?;
        self.answered.clear();
        self.unwritten.clear();
        self.owes_a_count = false;
        self.told = None;
        let summary = if request.show_thinking {
            "auto"
        } else {
            "none"
        };
        let params = json!({
            "threadId": self.thread, "effort": "persistent", "summary": summary, "input": []
        });
        let started = self.process.ask("turn/start", params).await;
        let started = started.map_err(CodexError::into_llm_error)?;
        let Some(turn) = started["turn"]["id"].as_str() else {
            return Err(CodexError::NoItems.into_llm_error());
        };
        self.turn = Some(turn.to_owned());
        Ok(())
    }
}

/// Opens a thread that has only what it is given, once the program is signed in to the right plan and has the mode.
async fn open(
    process: &mut Process,
    opened: &Opened,
    account: Option<&str>,
) -> Result<String, CodexError> {
    let hello = json!({
        "clientInfo": {"name": "recodeing", "title": "Recodeing", "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"experimentalApi": true}
    });
    process.ask("initialize", hello).await?;
    process.tell(&json!({"method": "initialized"}));
    check_account(process, account).await?;
    check_mode(process, &opened.model).await?;
    let params = json!({
        "model": opened.model,
        "cwd": FOLDER,
        "ephemeral": true,
        "approvalPolicy": "never",
        "environments": [],
        "isolatedDynamicTools": true,
        "experimentalRawEvents": true,
        "baseInstructions": opened.instructions,
        "developerInstructions": ABOUT_THE_MODE,
        "dynamicTools": opened.tools,
    });
    let thread = process.ask("thread/start", params).await?;
    let has_more = |what: &str| CodexError::NotAlone { what: what.into() };
    if thread["isolatedDynamicTools"] != true {
        return Err(has_more("its own tools"));
    }
    if let Some(source) = thread.pointer("/instructionSources/0") {
        return Err(has_more(source.as_str().unwrap_or("other instructions")));
    }
    for (name, wanted) in [
        ("model", opened.model.as_str()),
        ("modelProvider", "openai"),
    ] {
        if thread[name] != wanted {
            return Err(has_more(thread[name].as_str().unwrap_or("another model")));
        }
    }
    let id = thread["thread"]["id"].as_str();
    id.map(str::to_owned).ok_or_else(|| has_more("no number"))
}

/// Recodeing's sign-in and Codex's are two. What one person pays for must not come from the other's plan.
async fn check_account(process: &mut Process, ours: Option<&str>) -> Result<(), CodexError> {
    let asked = json!({"refreshToken": false});
    let told = process.ask("account/read", asked).await;
    let told = told.map_err(why_unread)?;
    let account = &told["account"];
    match account["type"].as_str() {
        Some("chatgpt") => {}
        Some(_) => return Err(CodexError::NoPlan),
        None => return Err(CodexError::NotSignedIn),
    }
    match (ours, account["email"].as_str()) {
        (Some(ours), Some(theirs)) if !ours.eq_ignore_ascii_case(theirs) => {
            Err(CodexError::OtherAccount)
        }
        _ => Ok(()),
    }
}

/// Codex asks OpenAI about the account, and says in words why that failed (0.180.0). Only a missing answer counts as a line
/// that is down, as a long task waits for that one to come back.
fn why_unread(error: CodexError) -> CodexError {
    let CodexError::Refused { method, message } = error else {
        return error;
    };
    let says = |words: &str| message.contains(words);
    if says("discovery failed") || says("timed out") {
        CodexError::NotConnected { message }
    } else if says("unauthorized") || says("could not be refreshed") {
        CodexError::SignInOver { message }
    } else {
        CodexError::Refused { method, message }
    }
}

async fn check_mode(process: &mut Process, model: &str) -> Result<(), CodexError> {
    let mut cursor = Value::Null;
    loop {
        let mut list = process.ask("model/list", json!({"cursor": cursor})).await?;
        let models = list["data"].as_array().into_iter().flatten();
        let mut named = models.filter(|about| about["model"] == model);
        if let Some(about) = named.next() {
            let efforts = about["supportedReasoningEfforts"].as_array();
            let mut efforts = efforts.into_iter().flatten();
            if efforts.any(|effort| effort["reasoningEffort"] == "persistent") {
                return Ok(());
            }
        }
        let next = list["nextCursor"].take();
        if next.is_null() || next == cursor {
            let model = model.to_owned();
            return Err(CodexError::NoMode { model });
        }
        cursor = next;
    }
}
