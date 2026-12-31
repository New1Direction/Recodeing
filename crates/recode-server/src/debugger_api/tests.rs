//! A conversation in a real Git project is recorded as the agent records it, and a dashboard is asked about it.

mod back;
mod branches;
mod moment;
mod routes;
mod shapes;
mod stream;

use crate::Shared;
use crate::tests::{serve_test_state, temp_dirs, test_state};
use recode_core::{
    Block, Channel, Effect, Gain, Message, ModelRef, RunId, StopReason, TakeId, Usage,
};
use recode_debugger::bodies::digest;
use recode_debugger::sort::Sort;
use recode_debugger::trace::{Added, End, Rest, Trace, What};
use recode_debugger::workspace::Workspace;
use recode_ext::turn_undo::{Look, TurnUndoGuard};
use recode_store::{
    ModelCallDone, ModelCallStart, NewTake, RunOutcome, Store, ToolIntent, ToolResult,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

/// A conversation that goes on while a dashboard looks at it.
struct Recorded {
    dir: tempfile::TempDir,
    project: PathBuf,
    store: Store,
    take: TakeId,
    trace: Trace,
    workspace: Arc<Workspace>,
    turn: Option<Turn>,
    /// The name and the label of each call that was asked for.
    calls: HashMap<String, (String, String)>,
    /// The messages that the last request had.
    sent: usize,
    /// What each request uses, and what that costs when it is known.
    usage: Usage,
    cost: Option<u64>,
    /// Whom the chat asks, and how many tokens a request counts as at most.
    model: &'static str,
    most: Option<u64>,
    /// What each request has besides its messages.
    rest: Rest<'static>,
    state: Arc<Shared>,
    origin: String,
    server: tokio::task::JoinHandle<()>,
    client: reqwest::Client,
}

struct Turn {
    run: RunId,
    steps: u32,
    guard: TurnUndoGuard,
}

impl Drop for Recorded {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Runs `script` in `project` and gives back what it printed.
fn git(project: &Path, script: &str) -> String {
    let settings = "-c user.name=T -c user.email=t@t -c commit.gpgsign=false";
    let script = script.replace("git ", &format!("git {settings} "));
    let done = Command::new("sh")
        .current_dir(project)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-ec", &script])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&done.stderr);
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    assert!(done.status.success(), "{script}: {said}{error}");
    said
}

fn new_take(store: &Store, project: &Path) -> TakeId {
    let root = project.to_str().unwrap();
    let model = ModelRef::new("mock", "one");
    let take = store.create_take(&NewTake::new(root, root, Gain::Warm, model));
    take.unwrap().id
}

fn usage(input: u64, output: u64) -> Usage {
    Usage {
        input: Some(input),
        output: Some(output),
        ..Usage::default()
    }
}

/// A call that a reply asks for.
fn call(id: &str, name: &str, input: Value) -> Block {
    Block::ToolCall {
        id: id.into(),
        name: name.into(),
        input,
    }
}

/// A dashboard of the project with the data in `root`. The agents that it starts are the program `agent` there.
async fn dashboard(
    root: &Path,
    project: &Path,
) -> (Arc<Shared>, String, tokio::task::JoinHandle<()>) {
    let state = test_state("live", Some(root.join("data/recode.db")));
    let mut state = Arc::try_unwrap(state).ok().unwrap();
    state.project_dir = std::sync::RwLock::new(project.to_path_buf());
    state.config.project = project.to_path_buf();
    state.config.executable = root.join("agent");
    state.dirs_override = Some(temp_dirs(root));
    state.home_override = Some(root.join("home"));
    // Whatever this computer is short of.
    state.debugger.branches.is_short_of(None);
    serve_test_state(state).await
}

impl Recorded {
    async fn new() -> Self {
        let make = |project: &Path| {
            fs::create_dir_all(project.join("src")).unwrap();
            fs::write(project.join("a.txt"), "one\ntwo\nthree\n").unwrap();
            fs::write(project.join("b.txt"), "to be deleted\n").unwrap();
            fs::write(project.join("src/lib.rs"), "fn one() {}\n").unwrap();
            fs::write(project.join("run.sh"), "#!/bin/sh\n").unwrap();
            git(
                project,
                "chmod 644 run.sh; git init -q -b main; git add -A; git commit -qm one",
            );
        };
        Self::of("project", make).await
    }

    /// In the folder `name`, which `make` fills.
    async fn of(name: &str, make: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap().join(name);
        fs::create_dir_all(&project).unwrap();
        make(&project);
        // On a fast computer Git's list is as old as the files, and then it does not say whether they are as listed.
        // A program that the project has Git run is not started for this.
        git(
            &project,
            "if git config --get-regexp '^filter' > /dev/null 2>&1; then exit; fi
            find . -name '.gi[t]' -prune -o -exec touch -h -t 202601010000 {} + 2> /dev/null || true
            git update-index -q --refresh > /dev/null 2>&1 || true",
        );

        let database = dir.path().join("data/recode.db");
        let store = Store::open(&database).unwrap();
        let take = new_take(&store, &project);
        let folder = recode_debugger::folder(&store, &take).unwrap();

        let (state, origin, server) = dashboard(dir.path(), &project).await;
        Self {
            trace: Trace::open(&folder, &take, &project).unwrap(),
            workspace: Workspace::of(&folder),
            dir,
            project,
            store,
            take,
            turn: None,
            calls: HashMap::new(),
            sent: 0,
            usage: usage(100, 20),
            cost: Some(7),
            model: "mock/one",
            most: None,
            rest: Rest {
                digest: "rest".into(),
                system: None,
                parts: Vec::new(),
                tools: None,
                settings: None,
            },
            state,
            origin,
            server,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
        }
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.project.join(name), text).unwrap();
    }

    fn say(&self, message: &Message) -> String {
        let stored = self.store.append_message(&self.take, message).unwrap();
        stored.message.id.to_string()
    }

    /// Records in the chat `take`, which works in `folder`, what `work` does, as the process of its agent would.
    fn within(&mut self, take: TakeId, folder: &Path, work: impl FnOnce(&mut Self)) {
        let own = recode_debugger::folder(&self.store, &take).unwrap();
        let trace = Trace::open(&own, &take, folder).unwrap();
        let main = (
            std::mem::replace(&mut self.take, take),
            std::mem::replace(&mut self.trace, trace),
            std::mem::replace(&mut self.sent, 0),
        );
        work(self);
        (self.take, self.trace, self.sent) = main;
        self.turn = None;
    }

    /// The person says something, and a turn begins.
    fn begin(&mut self, words: &str) {
        let run = RunId::new();
        self.store.start_run(&self.take, &run).unwrap();
        let message = self.say(&Message::user(words));
        self.trace.note(What::Turn {
            run: run.as_str().into(),
            message: Some(message.into()),
            label: words.into(),
        });
        let undo = self.dir.path().join("data/undo");
        let guard = TurnUndoGuard::capture_by(&self.project, &undo, "", Look::Project);
        let guard = guard.watched_by(self.workspace.turn(&self.trace, run.as_str()));
        self.turn = Some(Turn {
            run,
            steps: 0,
            guard,
        });
    }

    /// Everything said so far goes to the model, which answers with `reply`.
    fn asks(&mut self, reply: Vec<Block>) {
        for block in &reply {
            if let Block::ToolCall { id, name, input } = block {
                let label = recode_debugger::label::of_call(input);
                self.calls.insert(id.clone(), (name.clone(), label));
            }
        }
        let turn = self.turn.as_mut().unwrap();
        turn.steps += 1;
        let id = format!("{}.{}", turn.run, turn.steps);
        let start = ModelCallStart {
            channel: Channel::Main,
            model: ModelRef::parse(self.model).unwrap(),
            request_hash: "h".into(),
        };
        let journaled = self.store.model_call_sent(&turn.run, &start).unwrap();
        let context = self.store.context(&self.take).unwrap();
        let added = context[self.sent..].iter().map(|stored| {
            let message = &stored.message;
            let json = serde_json::to_vec(&serde_json::to_value(message).unwrap()).unwrap();
            let sort = Sort::of(message);
            let id = message.id.to_string();
            Added(
                digest(&json).into(),
                id.into(),
                json.len() as u64,
                sort,
                None,
            )
        });
        self.trace.note(What::Request {
            id: id.clone().into(),
            run: turn.run.as_str().into(),
            step: turn.steps,
            model: self.model.into(),
            hash: "h".into(),
            rest: self.rest.clone(),
            same: self.sent as u32,
            added: added.collect(),
            window: Some(1_000),
            most: self.most,
        });
        self.sent = context.len();
        self.trace.note(What::FirstToken {
            id: id.clone().into(),
        });
        let done = ModelCallDone {
            usage: self.usage,
            stop: StopReason::ToolUse,
            cost_micro_usd: self.cost,
            served_by: None,
        };
        let reply = Message::assistant(reply);
        let stored = self
            .store
            .model_call_completed(journaled, &done, Some(&reply));
        let message = stored.unwrap().map(|stored| stored.message.id.to_string());
        self.trace.note(What::Reply {
            id: id.into(),
            usage: self.usage,
            cost: self.cost,
            stop: "tool_use".into(),
            message: message.map(Into::into),
            label: "".into(),
        });
    }

    /// The call `id` runs `work` and gives back `answer`.
    fn runs(&mut self, id: &str, work: impl FnOnce(&Self), answer: &str, end: End) {
        self.starts(id);
        work(self);
        self.ends(id, answer, end);
    }

    fn starts(&mut self, id: &str) {
        let (name, label) = &self.calls[id];
        let turn = self.turn.as_mut().unwrap();
        let effect = match name.as_str() {
            "read_file" => Effect::ReadOnly,
            _ => Effect::NonIdempotentEffect,
        };
        let intent = ToolIntent {
            call_id: id.into(),
            tool: name.clone(),
            input_hash: "i".into(),
            effect,
        };
        self.store.tool_intent(&turn.run, &intent).unwrap();
        self.trace.note(What::Tool {
            id: format!("{}/{id}", turn.run).into(),
            request: format!("{}.{}", turn.run, turn.steps).into(),
            name: name.into(),
            label: label.into(),
            effect: match effect {
                Effect::ReadOnly => "read_only".into(),
                _ => "non_idempotent_effect".into(),
            },
            input: digest(label.as_bytes()).into(),
        });
        turn.guard.call_begins(name);
    }

    fn ends(&mut self, id: &str, answer: &str, end: End) {
        let is_error = end != End::Done;
        let turn = self.turn.as_mut().unwrap();
        self.trace.note(What::ToolEnd {
            id: format!("{}/{id}", turn.run).into(),
            state: end,
            code: is_error.then(|| "exit_status".into()),
            bytes: Some(answer.len() as u64),
            cut: false,
            since: None,
            at: None,
        });
        let result = ToolResult {
            is_error,
            output_hash: Some(digest(answer.as_bytes())),
            ..ToolResult::default()
        };
        self.store.tool_result(&turn.run, id, &result).unwrap();
        turn.guard.look_after(Some(id));
        let answer = Block::tool_result_text(id, answer, is_error);
        self.say(&Message::tool_results(vec![answer]));
    }

    fn end(&mut self) {
        let turn = self.turn.take().unwrap();
        drop(turn.guard);
        let stop = StopReason::EndTurn;
        self.store
            .end_run(&turn.run, &RunOutcome::Finished { stop })
            .unwrap();
        self.trace.note(What::TurnEnd {
            run: turn.run.as_str().into(),
            state: End::Done,
            code: None,
        });
    }

    async fn asked(&self, token: Option<&str>, take: &str, rest: &str) -> (StatusCode, Value) {
        let address = format!("{}/api/debugger/threads/{take}{rest}", self.origin);
        let mut ask = self.client.get(address);
        if let Some(token) = token {
            ask = ask.bearer_auth(token);
        }
        let answer = ask.send().await.unwrap();
        let status = answer.status();
        (status, answer.json().await.unwrap_or_default())
    }

    /// What the owner gets for `rest` of this conversation, once all of it has been read.
    async fn get(&self, rest: &str) -> Value {
        self.get_of(self.take.as_str(), rest).await
    }

    /// The same of another chat.
    async fn get_of(&self, take: &str, rest: &str) -> Value {
        loop {
            let (_, thread) = self.asked(Some("secret"), take, "").await;
            if thread["is_behind"] == json!(false) {
                break;
            }
        }
        let (status, said) = self.asked(Some("secret"), take, rest).await;
        assert_eq!(status, StatusCode::OK, "{rest}: {said}");
        said
    }

    /// The id of the event of a call.
    async fn event_of(&self, call: &str) -> i64 {
        let found = self.get(&format!("/find?of={call}")).await;
        found["id"].as_i64().unwrap()
    }
}

/// A turn in which a command changes files and another one fails.
async fn worked() -> Recorded {
    let mut chat = Recorded::new().await;
    chat.begin("fix the total");
    chat.asks(vec![
        Block::text("I look first."),
        call("c1", "read_file", json!({"path": "a.txt"})),
    ]);
    chat.runs("c1", |_| {}, "one\ntwo\nthree\n", End::Done);
    let command = json!({"command": "sh change.sh"});
    chat.asks(vec![call("c2", "execute_command", command)]);
    let work = |chat: &Recorded| {
        chat.write("a.txt", "one\n2\nthree\n");
        chat.write("new.txt", "new\n");
        chat.write(".env", "TOKEN=not for the page\n");
        fs::remove_file(chat.project.join("b.txt")).unwrap();
        git(&chat.project, "chmod 755 run.sh");
    };
    chat.runs("c2", work, "done", End::Done);
    let command = json!({"command": "npm test"});
    chat.asks(vec![call("c3", "execute_command", command)]);
    chat.runs("c3", |_| {}, "1 test failed", End::Failed);
    chat.asks(vec![Block::text("One test fails.")]);
    chat.end();
    chat
}
