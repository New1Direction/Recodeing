//! Branches of a chat. The agent is a shell script: no test starts a real one or asks a model. Other programs say whether
//! it worked: `cp`, `diff`, `git` and `ps`.

mod again;
mod begin;
mod bring;
mod check;
mod closed;
mod compare;
mod limit;
mod odd;
mod queue;
mod routes;
mod shapes;
mod spelling;
mod strays;
mod tidy;

use super::moment::assert_same;
use super::stream::Page;
use super::*;
use recode_store::SpendClaim;
use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(60);

/// What every script can use. `$n` is the number of the branch, `$said` its instruction, and `$marks` a folder of the test.
const AGENT: &str = r#"#!/bin/sh
marks='MARKS'
for word in "$@"; do case "$word" in --prompt=*) said=${word#--prompt=} ;; esac; done
n=${PWD%/*}; n=${n##*/}
printf '%s\n' "$@" > "$marks/arguments of $n"
pwd >> "$marks/started"
# Its last words, and what it cost in micro-dollars.
says() {
  printf '{"type":"result","subtype":"success","is_error":false,"duration_ms":1,"num_turns":1,"result":"%s","stop_reason":null,"usage":null,"total_cost_usd":null,"total_cost_micro_usd":%s,"permission_denials":[],"session_id":null}\n' "$1" "$2"
}
fails() {
  printf '{"type":"result","subtype":"error_during_execution","is_error":true,"error":"%s","duration_ms":1,"num_turns":1,"result":null,"stop_reason":null,"usage":null,"total_cost_usd":null,"total_cost_micro_usd":%s,"permission_denials":[],"session_id":null}\n' "$1" "$2"
  exit 1
}
# The most that its first request can cost is more than what it may spend, so it sent none.
is_held_back() {
  printf '{"type":"result","subtype":"error_during_execution","is_error":true,"error":"the next request could cost more","error_code":"spend_limit","duration_ms":1,"num_turns":0,"result":null,"stop_reason":null,"usage":null,"total_cost_usd":null,"total_cost_micro_usd":null,"permission_denials":[],"session_id":null}\n'
  exit 1
}
# Waits until the test says so.
waits_for() { while ! [ -e "$marks/$1" ]; do sleep 0.02; done; }
# Has a child in a session of its own, as a command of an agent is. `$!` is its number.
starts_child() {
  perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh "$marks/child.sh" "of $n" &
  waits_for "child of $n"
}
"#;

/// The child says that it is there, and does not listen when it is asked to end.
const CHILD: &str = r#"trap '' TERM; : > "${0%/*}/child $1"; while :; do sleep 0.1; done
"#;

impl Recorded {
    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    /// What `script` does is what the agent of every branch does.
    fn agent(&self, script: &str) {
        let marks = self.at("marks");
        fs::create_dir_all(&marks).unwrap();
        let text = AGENT.replace("MARKS", marks.to_str().unwrap()) + script;
        // Not written by the agents: one of them would empty it while the shell of another one reads it.
        self.program("marks/child.sh", CHILD);
        self.program("agent", &text);
    }

    /// Writes a script under a name that nothing runs yet, because it is read while it runs.
    fn program(&self, name: &str, text: &str) {
        let next = self.at("program.next");
        fs::write(&next, text).unwrap();
        fs::set_permissions(&next, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(next, self.at(name)).unwrap();
    }

    fn mark(&self, name: &str) {
        fs::write(self.at("marks").join(name), "").unwrap();
    }

    fn marked(&self, name: &str) -> String {
        fs::read_to_string(self.at("marks").join(name)).unwrap_or_default()
    }

    /// Asks for a group of branches at `event`. What `more` has takes the place of what is usual.
    async fn branches(&self, event: i64, more: Value) -> (StatusCode, Value) {
        let mut body = json!({
            "event": event,
            "files": "then",
            "branches": [{ "name": "one", "instruction": "try it" }],
            "ceiling_micro_usd": 1_000_000,
            "is_agreed": true,
        });
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        let address = format!("/api/debugger/threads/{}/branches", self.take);
        self.posts(&address, &body).await
    }

    /// The id of a group that was made.
    async fn begins(&self, event: i64, more: Value) -> String {
        let (status, group) = self.branches(event, more).await;
        assert_eq!(status, StatusCode::CREATED, "{group}");
        assert_eq!(group["state"], "preparing");
        group["id"].as_str().unwrap().to_owned()
    }

    async fn groups(&self) -> Vec<Value> {
        let (status, said) = self
            .asked(Some("secret"), self.take.as_str(), "/branches")
            .await;
        assert_eq!(status, StatusCode::OK, "{said}");
        said["groups"].as_array().unwrap().clone()
    }

    async fn group(&self, id: &str) -> Value {
        let groups = self.groups().await;
        let found = groups.into_iter().find(|group| group["id"] == id);
        found.expect("the group is there")
    }

    /// The group once it is as `is_it` says.
    async fn until(&self, id: &str, what: &str, is_it: impl Fn(&Value) -> bool) -> Value {
        let begun = tokio::time::Instant::now();
        loop {
            let group = self.group(id).await;
            if is_it(&group) {
                return group;
            }
            assert!(begun.elapsed() < PATIENCE, "{what}: {group}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The group once nothing of it waits or works any more.
    async fn ended(&self, id: &str) -> Value {
        let is_over =
            |group: &Value| !matches!(group["state"].as_str(), Some("preparing" | "working"));
        self.until(id, "it ends", is_over).await
    }

    async fn asks_of(&self, id: &str, what: &str, body: Value) -> (StatusCode, Value) {
        self.posts(&format!("/api/debugger/branches/{id}/{what}"), &body)
            .await
    }

    fn data(&self) -> PathBuf {
        self.at("data")
    }

    fn folder_of(&self, id: &str) -> PathBuf {
        self.data().join("branches").join(id)
    }

    /// The processes of this test that `ps` knows, each with its command. A shell that is about to start a program is there
    /// twice for a moment, and counts once.
    fn processes(&self) -> Vec<String> {
        let list = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,stat=,command="])
            .output()
            .unwrap();
        let here = self.dir.path().file_name().unwrap().to_str().unwrap();
        let list = String::from_utf8_lossy(&list.stdout).into_owned();
        let own = list.lines().filter(|line| line.contains(here));
        let live = own.filter_map(|line| {
            let mut words = line.split_whitespace();
            let (pid, parent, state) = (words.next()?, words.next()?, words.next()?);
            let command = words.collect::<Vec<_>>().join(" ");
            (!state.starts_with('Z')).then_some((pid, parent, command))
        });
        let live: Vec<(&str, &str, String)> = live.collect();
        let is_double = |parent: &str, command: &String| {
            let mut all = live.iter();
            all.any(|(pid, _, other)| *pid == parent && other == command)
        };
        let each = live.iter();
        let each = each.filter(|(_, parent, command)| !is_double(parent, command));
        each.map(|(pid, _, command)| format!("{pid} {command}"))
            .collect()
    }

    /// How many agents `ps` knows.
    fn agents(&self) -> usize {
        let processes = self.processes();
        processes
            .iter()
            .filter(|line| line.contains("/agent --resume"))
            .count()
    }
}

/// A turn in which a command changes files, all of which there is a copy of, and another one fails.
async fn went() -> Recorded {
    goes(Recorded::new().await)
}

fn goes(mut chat: Recorded) -> Recorded {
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
        fs::remove_file(chat.project.join("b.txt")).unwrap();
    };
    chat.runs("c2", work, "done", End::Done);
    let command = json!({"command": "npm test"});
    chat.asks(vec![call("c3", "execute_command", command)]);
    chat.runs("c3", |_| {}, "1 test failed", End::Failed);
    chat.asks(vec![Block::text("One test fails.")]);
    chat.end();
    chat
}

impl Recorded {
    /// Writes a request into the chat of `branch`, as its agent does. Without a cost it was cut off.
    fn spends(&self, branch: &Value, cost: Option<u64>) {
        let take = TakeId::parse(branch["take"].as_str().unwrap()).unwrap();
        let run = RunId::new();
        self.store.start_run(&take, &run).unwrap();
        // The most that it can cost, held back until the answer is there.
        let claim = SpendClaim {
            take,
            ceiling_micro_usd: 1_000_000,
            worst_case_micro_usd: 5,
            journaled: true,
        };
        let claim = self.store.claim_spend(&claim).unwrap().unwrap();
        let start = ModelCallStart {
            channel: Channel::Main,
            model: ModelRef::new("mock", "one"),
            request_hash: "h".into(),
        };
        let sent = self.store.model_call_sent(&run, &start).unwrap();
        if cost.is_some() {
            let done = ModelCallDone {
                usage: usage(100, 20),
                stop: StopReason::ToolUse,
                cost_micro_usd: cost,
                served_by: None,
            };
            self.store.model_call_completed(sent, &done, None).unwrap();
            self.store.release_claim(claim).unwrap();
        }
    }
}

/// The chat of `branch`, and the folder it works in.
fn chat_of(branch: &Value) -> (TakeId, PathBuf) {
    let take = TakeId::parse(branch["take"].as_str().unwrap()).unwrap();
    (take, PathBuf::from(branch["folder"].as_str().unwrap()))
}

/// The branch does everything that a number is known of.
async fn is_busy(chat: &mut Recorded, branch: &Value) {
    let (take, folder) = chat_of(branch);
    chat.within(take, &folder, works_hard);
}

fn works_hard(chat: &mut Recorded) {
    chat.usage = Usage {
        cache_read: Some(5),
        cache_write: Some(4),
        reasoning: Some(1),
        ..usage(10, 2)
    };
    chat.begin("go on");
    chat.asks(vec![call(
        "d1",
        "execute_command",
        json!({ "command": "npm test" }),
    )]);
    let since = chat.trace.now();
    chat.starts("d1");
    chat.trace.note(What::Command {
        id: format!("{}/d1", chat.turn.as_ref().unwrap().run).into(),
        place: "sandbox".into(),
        about: "".into(),
        since,
        at: None,
        exit: Some(1),
        cpu_us: Some(5_000),
        peak: Some(6),
    });
    chat.ends("d1", "failed", End::Failed);
}

fn states(group: &Value) -> Vec<&str> {
    let branches = group["branches"].as_array().unwrap().iter();
    branches.map(|it| it["state"].as_str().unwrap()).collect()
}

/// So many branches that are all told the same.
fn many(count: usize) -> Value {
    let one = |n| json!({ "name": format!("branch {n}"), "instruction": format!("try {n}") });
    (1..=count).map(one).collect()
}
