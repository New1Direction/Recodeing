//! A stand-in for the `codex` program. It prints what `codex app-server` 0.180.0 printed on 2027-01-01, in the same order,
//! and writes down how it was started and what it was told. It reaches no network and reads nothing of the person's.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The thread that the stand-in opens.
const THREAD: &str = "thread-1";

/// What the stand-in says about itself.
#[derive(Clone, Debug)]
pub struct FakeCodex {
    /// Its answer to `account/read`: the result, or what stands under `error`.
    pub account: Result<Value, Value>,
    /// The efforts that it names for GPT-6.3 Astra.
    pub efforts: Vec<&'static str>,
    /// It answers nothing at all.
    pub is_silent: bool,
    /// What its answer to `thread/start` says differently.
    pub thread: Value,
    /// What happens in each turn, for each time that the program is started. The last one is used again.
    pub runs: Vec<Vec<Turn>>,
}

impl Default for FakeCodex {
    fn default() -> Self {
        Self {
            account: Ok(json!({
                "account": {"type": "chatgpt", "email": "person@example.com", "planType": "pro"},
                "requiresOpenaiAuth": true
            })),
            efforts: vec!["low", "medium", "high", "xhigh", "max", "persistent"],
            is_silent: false,
            thread: json!({}),
            runs: Vec::new(),
        }
    }
}

/// What the program prints in one turn.
#[derive(Clone, Debug, Default)]
pub struct Turn {
    steps: Vec<Value>,
    /// Calls that the program has not asked for yet.
    asked: Vec<Value>,
    count: u32,
}

/// The words that OpenAI puts in to tell the time.
pub const TIME: &str =
    "<current_time_reminder>It is 2027-01-01 22:50:43 UTC.</current_time_reminder>";

/// What Codex says when a line breaks off in the middle of a reply.
pub const CUT: &str = "stream disconnected before completion: Transport error: network error: error decoding response body";

impl Turn {
    pub fn new() -> Self {
        Self::default()
    }

    fn id(&mut self, kind: &str) -> String {
        self.count += 1;
        format!("{kind}_{}", self.count)
    }

    /// Prints `params` as a notification of this turn.
    pub fn prints(mut self, method: &str, params: Value) -> Self {
        self.steps.push(json!({"method": method, "params": params}));
        self
    }

    /// Prints an item as OpenAI sent it.
    pub fn raw(self, mut item: Value) -> Self {
        item["internal_chat_message_metadata_passthrough"] = json!({"turn_id": "x"});
        self.prints("rawResponseItem/completed", json!({"item": item}))
    }

    /// Codex tells the model what time it is.
    pub fn tells_the_time(mut self) -> Self {
        let id = self.id("time");
        self.raw(json!({"type": "message", "id": id, "role": "developer",
            "content": [{"type": "input_text", "text": TIME}]}))
    }

    pub fn thinks(mut self, text: &str) -> Self {
        let id = self.id("rs");
        let item = |summary: Value| json!({"item": {"type": "reasoning", "id": id, "summary": summary, "content": []}});
        self.prints("item/started", item(json!([])))
            .prints("item/reasoning/summaryPartAdded", json!({"itemId": id, "summaryIndex": 0}))
            .prints(
                "item/reasoning/summaryTextDelta",
                json!({"itemId": id, "delta": text, "summaryIndex": 0}),
            )
            .prints("item/completed", item(json!([text])))
            .raw(json!({"type": "reasoning", "id": id, "content": null, "encrypted_content": format!("sealed {id}"),
                "summary": [{"type": "summary_text", "text": text}]}))
    }

    /// The beginning of a text, in pieces. Returns with its id.
    pub fn begins_to_say(mut self, pieces: &[&str]) -> (Self, String) {
        let id = self.id("msg");
        let item = json!({"item": {"type": "agentMessage", "id": id, "text": "", "phase": null}});
        let mut turn = self.prints("item/started", item);
        for piece in pieces {
            let delta = json!({"itemId": id, "delta": piece});
            turn = turn.prints("item/agentMessage/delta", delta);
        }
        (turn, id)
    }

    /// A whole text, in pieces.
    pub fn says(self, pieces: &[&str]) -> Self {
        let text = pieces.concat();
        let (turn, id) = self.begins_to_say(pieces);
        let item = json!({"type": "agentMessage", "id": id, "text": text, "phase": "final_answer"});
        turn.prints("item/completed", json!({"item": item})).raw(
            json!({"type": "message", "id": id, "role": "assistant", "status": "completed", "phase": "final_answer",
                "content": [{"type": "output_text", "text": text, "annotations": []}]}),
        )
    }

    /// The model calls `tool`. Codex asks for it when the reply is whole.
    pub fn calls(mut self, call: &str, tool: &str, arguments: Value) -> Self {
        let written = arguments.to_string();
        let asked =
            json!({"callId": call, "namespace": null, "tool": tool, "arguments": arguments});
        self.asked.push(asked);
        self.writes_a_call(call, tool, &written)
    }

    /// The model writes a call that Codex does not ask for, as one of a tool that it was not offered.
    pub fn writes_a_call(mut self, call: &str, tool: &str, arguments: &str) -> Self {
        let id = self.id("fc");
        self.raw(json!({"type": "function_call", "id": id, "status": "completed", "call_id": call, "name": tool,
            "namespace": "functions", "arguments": arguments}))
    }

    /// The reply is whole, and Codex goes on with what was called. See [`Self::is_counted`].
    pub fn counts(self, input: u64, output: u64) -> Self {
        self.is_counted(input, output).asks()
    }

    /// The reply read `input` tokens, 100 of them from the cache and 50 into it, and wrote `output`.
    pub fn is_counted(mut self, input: u64, output: u64) -> Self {
        let usage = json!({"totalTokens": input + output, "inputTokens": input, "cachedInputTokens": 100,
            "cacheWriteInputTokens": 50, "outputTokens": output, "reasoningOutputTokens": 1});
        let params = json!({"responseId": self.id("resp"), "usage": usage});
        self.prints("rawResponse/completed", params)
    }

    /// Codex asks for what was called, waits for the answers, and writes them down.
    pub fn asks(self) -> Self {
        self.asks_early().writes_down()
    }

    /// Codex asks for what was called and has the answers, while the reply is not over yet.
    pub fn asks_early(mut self) -> Self {
        for params in std::mem::take(&mut self.asked) {
            let item = json!({"type": "dynamicToolCall", "id": params["callId"], "tool": params["tool"],
                "arguments": params["arguments"], "status": "inProgress"});
            self = self.prints("item/started", json!({"item": item}));
            self.steps
                .push(json!({"method": "item/tool/call", "asks": true, "params": params}));
        }
        self.steps.push(json!({"wait": "answers"}));
        self
    }

    /// Codex asks for what was called, and ends while the tools run.
    pub fn asks_and_ends(self) -> Self {
        let mut turn = self.asks_early();
        turn.steps.pop();
        turn.stops_working("")
    }

    /// The results become a part of the conversation, and what was said in the meantime comes after them.
    pub fn writes_down(mut self) -> Self {
        self.steps.push(json!({"write": "answers"}));
        self
    }

    /// Codex asks for something that is no tool of Recodeing's.
    pub fn asks_for(mut self, method: &str, params: Value) -> Self {
        self.steps
            .push(json!({"method": method, "asks": true, "params": params}));
        self.steps.push(json!({"wait": "answers"}));
        self
    }

    /// All that the turn prints from here on comes before the answer to the request that began it.
    pub fn is_early(mut self) -> Self {
        self.steps.insert(0, json!({"early": true}));
        self
    }

    pub fn rests(mut self, seconds: f64) -> Self {
        self.steps.push(json!({"wait": seconds}));
        self
    }

    /// The line broke off, and Codex asks OpenAI again by itself. `info` and `details` are Codex's own words.
    pub fn asks_again(self, message: &str, info: Value, details: &str) -> Self {
        let error =
            json!({"message": message, "codexErrorInfo": info, "additionalDetails": details});
        self.prints("error", json!({"error": error, "willRetry": true}))
    }

    /// The same for a line that broke off in the middle of a reply.
    pub fn is_cut(self) -> Self {
        let info = json!({"responseStreamDisconnected": {"httpStatusCode": null}});
        self.asks_again("Reconnecting... 1/5", info, CUT)
    }

    /// Its log says why a reply ended without a count. It then takes a moment until it asks again.
    pub fn logs(self, message: &str) -> Self {
        self.logs_of("response.completed", message)
    }

    /// Its log says what went wrong with one event of a reply.
    pub fn logs_of(mut self, event: &str, message: &str) -> Self {
        let fields = json!({"event.name": "codex.sse_event", "event.kind": event,
            "error.message": message, "model": "gpt-6.3-astra"});
        self.steps.push(
            json!({"logs": {"timestamp": "2027-01-02T01:31:55.165000Z", "level": "INFO",
            "fields": fields, "target": "codex_otel.trace_safe"}}),
        );
        self
    }

    /// Codex asks for what was called, and its log says `message` while the tools run.
    pub fn asks_and_logs(self, message: &str) -> Self {
        let mut turn = self.asks_early();
        let wait = turn.steps.pop();
        turn = turn.logs(message);
        turn.steps.extend(wait);
        turn.writes_down()
    }

    /// The turn is over, with an answer.
    pub fn ends(self) -> Self {
        self.prints("thread/tokenUsage/updated", json!({"tokenUsage": {}}))
            .prints(
                "turn/completed",
                json!({"turn": {"status": "completed", "error": null}}),
            )
    }

    /// The turn is over, and failed.
    pub fn fails(self, message: &str, info: Value) -> Self {
        let error = json!({"message": message, "codexErrorInfo": info, "additionalDetails": null});
        self.prints("error", json!({"error": error, "willRetry": false}))
            .prints(
                "turn/completed",
                json!({"turn": {"status": "failed", "error": error}}),
            )
    }

    /// The program ends, after it said `words` on its error output.
    pub fn stops_working(mut self, words: &str) -> Self {
        self.steps.push(json!({"exit": 3, "says": words}));
        self
    }
}

/// One start of the program.
#[derive(Clone, Debug)]
pub struct Started {
    /// Held by the program for as long as it runs.
    lock: PathBuf,
    pub args: Vec<String>,
    /// The names of the variables that it was given.
    pub variables: Vec<String>,
    pub folder: PathBuf,
    /// Every line that it was told.
    pub told: Vec<Value>,
}

impl Started {
    /// Whether the program still runs. One that was killed needs a moment to go.
    pub fn is_running(&self) -> bool {
        let is_held = || {
            let lock = fs::File::open(&self.lock).expect("the lock of the stand-in");
            lock.try_lock().is_err()
        };
        (0..100).all(|_| {
            std::thread::sleep(Duration::from_millis(5));
            is_held()
        })
    }

    /// The `params` of each request or notification called `method`.
    pub fn asked(&self, method: &str) -> Vec<&Value> {
        let named = self.told.iter().filter(|line| line["method"] == method);
        named.map(|line| &line["params"]).collect()
    }

    /// Every item that the thread was given, in order.
    pub fn given(&self) -> Vec<&Value> {
        let lists = self.asked("thread/inject_items").into_iter();
        lists
            .flat_map(|params| params["items"].as_array().into_iter().flatten())
            .collect()
    }

    /// Its answers to what the program asked for, in order.
    pub fn answers(&self) -> Vec<&Value> {
        let answers = self.told.iter().filter(|line| line.get("method").is_none());
        answers.collect()
    }
}

/// The stand-in on disk. It goes with this.
pub struct CodexProgram {
    folder: tempfile::TempDir,
}

impl CodexProgram {
    pub fn new(codex: &FakeCodex) -> Self {
        let folder = tempfile::Builder::new()
            .prefix("recode-fake-codex-")
            .tempdir()
            .expect("a folder for the stand-in");
        let runs: Vec<Vec<&Vec<Value>>> = codex
            .runs
            .iter()
            .map(|turns| turns.iter().map(|turn| &turn.steps).collect())
            .collect();
        let (account, no_account) = match &codex.account {
            Ok(account) => (account.clone(), Value::Null),
            Err(error) => (Value::Null, error.clone()),
        };
        let plan = json!({"account": account, "no_account": no_account, "efforts": codex.efforts,
            "is_silent": codex.is_silent, "thread": codex.thread, "thread_id": THREAD, "runs": runs});
        fs::write(folder.path().join("plan.json"), plan.to_string()).expect("the plan");
        fs::create_dir(folder.path().join("started")).expect("a folder for what it was told");
        let program = folder.path().join("codex");
        fs::write(&program, SCRIPT).expect("the stand-in");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("its rights");
        }
        Self { folder }
    }

    pub fn path(&self) -> PathBuf {
        self.folder.path().join("codex")
    }

    /// Every start so far, the first one first.
    pub fn started(&self) -> Vec<Started> {
        let records = self.folder.path().join("started");
        (1..)
            .map(|number| records.join(format!("{number}.json")))
            .take_while(|file| file.exists())
            .map(|file| read(&file))
            .collect()
    }
}

fn read(file: &Path) -> Started {
    let text = fs::read_to_string(file).expect("what the stand-in wrote down");
    let record: Value = serde_json::from_str(&text).expect("JSON");
    let words = |name: &str| {
        let list = record[name].as_array().into_iter().flatten();
        list.filter_map(Value::as_str).map(str::to_owned).collect()
    };
    Started {
        lock: file.with_extension("lock"),
        args: words("args"),
        variables: words("variables"),
        folder: PathBuf::from(record["folder"].as_str().unwrap_or_default()),
        told: record["told"].as_array().cloned().unwrap_or_default(),
    }
}

const SCRIPT: &str = r#"#!/usr/bin/env python3
import fcntl, json, os, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
plan = json.load(open(os.path.join(HERE, "plan.json"), encoding="utf-8"))
number = 1
while True:
    try:
        fcntl.flock(os.open(os.path.join(HERE, "started", "%d.lock" % number), os.O_CREAT | os.O_EXCL), fcntl.LOCK_EX)
        break
    except FileExistsError:
        number += 1
record = {"args": sys.argv[1:], "variables": sorted(os.environ), "folder": os.getcwd(), "told": []}
runs = plan["runs"]
turns = list(runs[min(number, len(runs)) - 1]) if runs else []
thread, turn, asked, waiting, steps, outputs, held = plan["thread_id"], None, 0, {}, [], [], []


def save():
    name = os.path.join(HERE, "started", "%d.json" % number)
    with open(name + ".new", "w", encoding="utf-8") as file:
        json.dump(record, file)
    os.replace(name + ".new", name)


def put(line):
    sys.stdout.write(json.dumps(line) + "\n")
    sys.stdout.flush()


def hear():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    line = json.loads(line)
    record["told"].append(line)
    save()
    return line


def raw(item, of):
    put({"method": "rawResponseItem/completed", "params": {"threadId": thread, "turnId": of, "item": item}})


def play():
    global asked, turn
    while steps:
        step = steps[0]
        if step.get("wait") == "answers":
            if waiting:
                return
        elif "write" in step:
            while outputs:
                raw(outputs.pop(0), turn)
            while held:
                raw(held.pop(0), turn)
        elif "wait" in step:
            time.sleep(step["wait"])
        elif "logs" in step:
            if "codex_otel.trace_safe=info" in os.environ.get("RUST_LOG", "") and os.environ.get("LOG_FORMAT") == "json":
                sys.stderr.write(json.dumps(step["logs"]) + "\n")
                sys.stderr.flush()
            time.sleep(0.3)
        elif "exit" in step:
            sys.stderr.write(step["says"] + "\n")
            sys.stderr.flush()
            sys.exit(step["exit"])
        else:
            line = {"method": step["method"], "params": {"threadId": thread, "turnId": turn, **step["params"]}}
            if step.get("asks"):
                line["id"] = asked
                waiting[asked] = step["params"].get("callId", "")
                asked += 1
            if step["method"] == "turn/completed":
                line["params"] = {"threadId": thread, "turn": {"id": turn, **step["params"]["turn"]}}
                turn = None
            put(line)
        steps.pop(0)


save()
ended = 0
while True:
    line = hear()
    method, params = line.get("method"), line.get("params") or {}
    if plan["is_silent"]:
        continue
    answer = lambda result: put({"id": line["id"], "result": result})
    if method == "initialize":
        answer({"userAgent": "recodeing/0.180.0", "platformOs": "macos"})
    elif method == "initialized":
        pass
    elif method == "account/read":
        if plan["no_account"]:
            put({"id": line["id"], "error": plan["no_account"]})
        else:
            answer(plan["account"])
    elif method == "model/list":
        # Astra is on the second page.
        name, efforts, more = "gpt-6-sol", ["low"], "2"
        if params.get("cursor") == more:
            name, efforts, more = "gpt-6.3-astra", plan["efforts"], None
        efforts = [{"reasoningEffort": effort, "description": ""} for effort in efforts]
        answer({"data": [{"id": name, "model": name, "supportedReasoningEfforts": efforts}], "nextCursor": more})
    elif method == "thread/start":
        begun = {"thread": {"id": thread, "ephemeral": True}, "model": params.get("model"), "modelProvider": "openai", "cwd": params.get("cwd"), "instructionSources": [], "isolatedDynamicTools": True}
        begun.update(plan["thread"])
        answer(begun)
    elif method == "thread/inject_items":
        answer({})
        for item in params["items"]:
            if turn and waiting:
                held.append(item)
            else:
                raw(item, turn or "auto-compact-0")
    elif method == "turn/start":
        ended += 1
        turn = "turn-%d" % ended
        steps = list(turns.pop(0)) if turns else []
        begun = {"id": turn, "status": "inProgress"}
        is_early = bool(steps) and "early" in steps[0]
        if is_early:
            steps.pop(0)
            play()
        answer({"turn": {**begun, "items": []}})
        if not is_early:
            put({"method": "turn/started", "params": {"threadId": thread, "turn": begun}})
            play()
    elif method is None and line.get("id") in waiting:
        call = waiting.pop(line["id"])
        text = "".join(part.get("text", "") for part in line.get("result", {}).get("contentItems", []))
        if call:
            outputs.append({"type": "function_call_output", "id": "fco_" + call, "call_id": call, "output": text})
        play()
    elif method is not None and "id" in line:
        put({"id": line["id"], "error": {"code": -32601, "message": "unknown method " + method}})
"#;
