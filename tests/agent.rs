//! Spike 002 acceptance: autonomous coding agent on real orbs.
//!
//! The model is a *scripted* OpenRouter-compatible server (no API key here):
//! it returns a fixed sequence of tool calls, keyed by turn. Everything else is
//! real: the Rust gateway and journal, the Bun agent loop, the sandboxed orb,
//! the worker executing tools, Docker, git, the independent verifier.
mod common;
use common::{matrix, require_docker, serial};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Scripted model

#[derive(Clone, Default)]
struct Served {
    /// (turn, request body sha) for every request the "provider" answered.
    calls: Arc<Mutex<Vec<(usize, String, i64, i64, f64)>>>,
}

type Script = Arc<dyn Fn(usize, &Value) -> Value + Send + Sync>;

fn tool_call(turn: usize, i: usize, name: &str, args: Value) -> Value {
    json!({ "id": format!("call_{turn}_{i}"), "type": "function", "function": { "name": name, "arguments": args.to_string() } })
}

fn start_model(script: Script) -> (u16, Served) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let served = Served::default();
    let s2 = served.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let script = script.clone();
            let served = s2.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0u8; len];
                r.read_exact(&mut body).unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                let turn = req["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "assistant").count();
                let message = script(turn, &req);
                let pt = (body.len() / 4) as i64;
                let ct = 40 + turn as i64;
                let cost = pt as f64 * 1e-6 + ct as f64 * 4e-6;
                let sha = format!("{:x}", body.len());
                served.calls.lock().unwrap().push((turn, sha, pt, ct, cost));
                let resp = json!({
                    "id": format!("gen-{turn}"), "model": req["model"], "object": "chat.completion",
                    "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": pt, "completion_tokens": ct, "total_tokens": pt + ct, "cost": cost },
                });
                let b = resp.to_string();
                let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
            });
        }
    });
    (port, served)
}

fn last_tool_output(req: &Value) -> String {
    req["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "tool").and_then(|m| m["content"].as_str()).unwrap_or("").to_string()
}

// ---------------------------------------------------------------------------
// Harness

struct Env {
    dir: PathBuf,
    home: PathBuf,
    origin: PathBuf,
    orbs: Vec<String>,
    agentd: Option<Child>,
    model_port: u16,
    agentd_logs: usize,
}

fn rnd() -> String {
    let mut b = [0u8; 3];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

impl Env {
    /// A bare "origin" (stands in for GitHub) seeded with the mathlib fixture.
    fn new(model_port: u16) -> Env {
        require_docker();
        let dir = std::env::temp_dir().join(format!("orbd-agent-{}", rnd()));
        let work = dir.join("work");
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mathlib");
        assert!(Command::new("cp").arg("-a").arg(&fixture).arg(&work).status().unwrap().success());
        std::fs::write(work.join("nonce.txt"), rnd()).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["add", "-A"]);
        git(&work, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "mathlib"]);
        let origin = dir.join("origin.git");
        assert!(Command::new("git").args(["clone", "-q", "--bare"]).arg(&work).arg(&origin).status().unwrap().success());
        // Count every push the remote receives.
        let hook = origin.join("hooks/post-receive");
        std::fs::write(&hook, "#!/bin/sh\nwhile read old new ref; do echo \"$new $ref\" >> \"$GIT_DIR/push.log\"; done\n").unwrap();
        Command::new("chmod").arg("+x").arg(&hook).status().unwrap();
        Env { home: dir.join("home"), origin, dir, orbs: vec![], agentd: None, model_port, agentd_logs: 0 }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_orbd"));
        c.arg("host").args(args).env("ORBD_HOME", &self.home);
        if self.model_port != 0 {
            c.env("ORBD_MODEL_BASE_URL", format!("http://127.0.0.1:{}/v1", self.model_port)).env_remove("OPENROUTER_API_KEY");
        }
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(o.status.success(), "orbd host {args:?}:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn create_orb(&mut self, base: &str) -> String {
        let name = format!("{base}-{}", rnd());
        let url = format!("file://{}", self.origin.display());
        self.ok(&["create", &name, "--repo", &url]);
        self.orbs.push(name.clone());
        name
    }

    fn start_agentd(&mut self, extra: &[(&str, &str)]) {
        self.agentd_logs += 1;
        let log = std::fs::File::create(self.dir.join(format!("agentd-{}.log", self.agentd_logs))).unwrap();
        let mut c = self.cmd(&["agentd"]);
        for (k, v) in extra {
            c.env(k, v);
        }
        self.agentd = Some(c.stdout(Stdio::null()).stderr(log).spawn().unwrap());
        std::thread::sleep(Duration::from_millis(300));
    }

    fn kill_agentd(&mut self) {
        if let Some(mut a) = self.agentd.take() {
            let _ = a.kill();
            let _ = a.wait();
        }
    }

    fn agentd_log(&self, n: usize) -> String {
        std::fs::read_to_string(self.dir.join(format!("agentd-{n}.log"))).unwrap_or_default()
    }

    fn status(&self, run: &str) -> Value {
        serde_json::from_str(&self.ok(&["agent", "status", run])).unwrap()
    }

    fn events(&self, run: &str) -> Vec<Value> {
        self.ok(&["agent", "watch", run, "--json"]).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn wait_state(&self, run: &str, states: &[&str], secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let s = self.status(run);
            if states.contains(&s["state"].as_str().unwrap()) {
                return s;
            }
            assert!(Instant::now() < until, "run {run} stuck in {} (wanted {states:?})\n{}\n{}", s["state"], self.ok(&["agent", "watch", run]), self.diag(run));
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn wait_event(&self, run: &str, what: &str, secs: u64, pred: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(e) = self.events(run).into_iter().find(|e| pred(e)) {
                return e;
            }
            assert!(Instant::now() < until, "timed out waiting for {what}\n{}\n{}", self.ok(&["agent", "watch", run]), self.diag(run));
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn diag(&self, run: &str) -> String {
        let mut s = String::new();
        for i in 1..=self.agentd_logs {
            s += &format!("--- agentd-{i}.log\n{}", self.agentd_log(i));
        }
        s += &format!("--- loop.log\n{}", std::fs::read_to_string(self.home.join("agent").join(run).join("loop.log")).unwrap_or_default());
        s
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home.join("host.db")).unwrap()
    }

    fn orb_state_dir(&self, orb: &str) -> PathBuf {
        let s: Value = serde_json::from_str(&self.ok(&["status", orb])).unwrap();
        PathBuf::from(s["host"]["state_dir"].as_str().unwrap())
    }

    fn exec(&self, orb: &str, sh: &str) -> String {
        self.ok(&["exec", orb, "--", "bash", "-c", sh])
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.kill_agentd();
        kill_loops(self);
        for o in self.orbs.clone() {
            let _ = self.run(&["destroy", &o]);
        }
        let _ = self.run(&["snapshots", "delete", "sha256:"]);
        let _ = Command::new("pkill").args(["-f", &format!("ORBD_RUN=.*{}", self.dir.display())]).status();
        if std::env::var("ORBD_KEEP_E2E").is_err() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn kill_loops(env: &Env) {
    // Loop processes are sessions of their own; kill any for this home.
    let o = Command::new("pgrep").args(["-f", "agent-loop.ts"]).output().unwrap();
    for pid in String::from_utf8_lossy(&o.stdout).lines() {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        if String::from_utf8_lossy(&environ).contains(&env.home.to_string_lossy().to_string()) {
            let _ = Command::new("kill").args(["-9", pid]).status();
        }
    }
}

// ---------------------------------------------------------------------------

const GOAL: &str = "Add a `clamp(value, min, max)` function to src/math.ts that limits value to the inclusive range \
[min, max] and throws a RangeError when min > max. Write tests for it in test/clamp.test.ts. Make `bun test` pass.";

const CLAMP_BUGGY: &str = "\n\nexport function clamp(value: number, min: number, max: number): number {\n  if (min > max) throw new RangeError(\"min > max\");\n  return Math.max(max, Math.min(min, value));\n}\n";
const CLAMP_TESTS: &str = "import { expect, test } from \"bun:test\";\nimport { clamp } from \"../src/math.ts\";\n\ntest(\"clamp inside range\", () => {\n  expect(clamp(5, 0, 10)).toBe(5);\n});\n\ntest(\"clamp below and above\", () => {\n  expect(clamp(-3, 0, 10)).toBe(0);\n  expect(clamp(42, 0, 10)).toBe(10);\n});\n\ntest(\"clamp rejects inverted range\", () => {\n  expect(() => clamp(1, 5, 0)).toThrow(RangeError);\n});\n";

/// A plausible agent trajectory: explore, edit with a mistake (non-unique
/// match), retry, write tests, see them fail, fix the bug, re-run, finish.
fn acceptance_script() -> Script {
    Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        let out = last_tool_output(req);
        match turn {
            0 => call("list_files", json!({})),
            1 => call("read_file", json!({ "path": "src/math.ts" })),
            2 => call("read_file", json!({ "path": "test/math.test.ts" })),
            // Ambiguous anchor: "}\n" occurs twice; the tool must refuse.
            3 => call("edit_file", json!({ "path": "src/math.ts", "old_str": "}\n", "new_str": format!("}}\n{CLAMP_BUGGY}") })),
            4 => {
                assert!(out.contains("matches 2 times"), "expected non-unique match error, got {out}");
                call("edit_file", json!({ "path": "src/math.ts", "old_str": "  return a - b;\n}\n", "new_str": format!("  return a - b;\n}}{CLAMP_BUGGY}") }))
            }
            5 => call("edit_file", json!({ "path": "test/clamp.test.ts", "old_str": "", "new_str": CLAMP_TESTS })),
            6 => call("execute_command", json!({ "command": "bun test" })),
            7 => {
                assert!(out.contains("exit_code: 1"), "tests should fail on the buggy clamp: {out}");
                call("edit_file", json!({ "path": "src/math.ts", "old_str": "return Math.max(max, Math.min(min, value));", "new_str": "return Math.min(max, Math.max(min, value));" }))
            }
            // Long enough to kill the supervisors while it runs.
            8 => call("execute_command", json!({ "command": "sleep 6 && bun test" })),
            9 => {
                assert!(out.contains("exit_code: 0"), "tests should pass after the fix: {out}");
                json!({ "role": "assistant", "content": "Added clamp() with input validation and tests in test/clamp.test.ts; bun test passes." })
            }
            _ => json!({ "role": "assistant", "content": "Done." }),
        }
    })
}

#[test]
fn agent_acceptance_survives_supervisor_kill() {
    let _g = serial();
    let (port, served) = start_model(acceptance_script());
    let mut env = Env::new(port);
    let orb = env.create_orb("coder");
    let state_dir = env.orb_state_dir(&orb);
    let worker_before: String = rusqlite::Connection::open(state_dir.join("orb.db")).unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert!(env.exec(&orb, "git remote get-url origin").trim().starts_with("file://"), "orb origin is the source URL");

    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--goal", GOAL, "--model", "scripted/acceptance", "--verify", "bun test",
        "--protect", "test/math.test.ts", "--require", "src/,test/", "--max-turns", "20", "--max-usd", "1"]).trim().to_string();

    // Kill both supervisors while `sleep 6 && bun test` runs inside the orb.
    let running = env.wait_event(&run, "the long test command to be dispatched", 120, |e| {
        e["type"] == "tool_dispatched" && e["data"]["call_id"] == "call_8_0"
    });
    let orb_task = running["data"]["orb_task_id"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    env.kill_agentd();
    env.exec(&orb, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    let messages_at_kill: i64 = env.db().query_row("SELECT count(*) FROM agent_messages WHERE run_id = ?1", [&run], |r| r.get(0)).unwrap();
    std::thread::sleep(Duration::from_secs(2));

    // Restore supervision.
    env.start_agentd(&[]);
    let done = env.wait_state(&run, &["Completed", "Failed", "Paused"], 240);
    assert_eq!(done["state"], "Completed", "{done}\n{}", env.diag(&run));

    // --- no duplicate effects: every tool call ran exactly once in the sandbox
    let ledger = std::fs::read_to_string(state_dir.join("spool/ledger/executions.log")).unwrap();
    let execs = |tid: i64| ledger.lines().filter(|l| l.split_whitespace().next() == Some(&tid.to_string())).count();
    assert_eq!(execs(orb_task), 1, "the command running during the kill was executed {} times", execs(orb_task));
    let db = env.db();
    let mut st = db.prepare("SELECT call_id, orb_task_id, state, attempt FROM agent_tool_calls WHERE run_id = ?1 ORDER BY turn").unwrap();
    let calls: Vec<(String, Option<i64>, String, i64)> = st.query_map([&run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(|x| x.unwrap()).collect();
    assert_eq!(calls.len(), 9, "{calls:?}");
    for (call, tid, state, attempt) in &calls {
        assert_eq!(state, "Completed", "{call}");
        assert_eq!(*attempt, 1, "{call} was retried");
        if let Some(t) = tid {
            assert_eq!(execs(*t), 1, "{call} (orb task {t}) executed more than once");
        }
    }
    // --- the scripted provider answered each turn exactly once; accounting matches it
    let served_calls = served.calls.lock().unwrap().clone();
    let turns: Vec<usize> = served_calls.iter().map(|c| c.0).collect();
    assert_eq!(turns, (0..=9).collect::<Vec<_>>(), "model calls were duplicated or skipped");
    let (pt, ct, cost) = served_calls.iter().fold((0i64, 0i64, 0f64), |a, c| (a.0 + c.2, a.1 + c.3, a.2 + c.4));
    let usage = &done["usage"];
    assert_eq!(usage["turns"], 10);
    assert_eq!(usage["prompt_tokens"].as_i64().unwrap(), pt);
    assert_eq!(usage["completion_tokens"].as_i64().unwrap(), ct);
    assert!((usage["cost_usd"].as_f64().unwrap() - cost).abs() < 1e-9, "cost {} != provider {cost}", usage["cost_usd"]);
    assert_eq!(usage["lost_model_calls"], 0);
    // --- conversation survived: everything before the kill is still there, in order
    let msgs: i64 = db.query_row("SELECT count(*) FROM agent_messages WHERE run_id = ?1", [&run], |r| r.get(0)).unwrap();
    assert!(msgs > messages_at_kill && msgs == 1 + 10 + 9, "messages: {msgs} (at kill {messages_at_kill})");
    // --- the worker kept its identity and workspace
    let worker_after: String = rusqlite::Connection::open(state_dir.join("orb.db")).unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(worker_before, worker_after, "worker identity changed");
    assert!(env.exec(&orb, "cat src/math.ts").contains("Math.min(max, Math.max(min, value))"));
    // --- independent verification passed in a fresh sandbox, with evidence
    let v: (i64, i64, i64, String, String) = db.query_row(
        "SELECT passed, in_orb_exit, independent_exit, criteria, image FROM agent_verifications WHERE run_id = ?1 ORDER BY seq DESC", [&run],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap();
    assert_eq!((v.0, v.1, v.2), (1, 0, 0), "criteria: {}", v.3);
    assert!(v.4.starts_with("orbd-snapshot:"), "independent check should use the prepared snapshot, used {}", v.4);
    let receipt_path = env.ok(&["agent", "receipt", &run]).lines().next().unwrap().to_string();
    let receipt: Value = serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["state"], "Completed");
    assert_eq!(receipt["sandbox"]["worker_identity"].as_str().unwrap(), worker_before);
    assert_eq!(receipt["tool_calls"].as_array().unwrap().len(), 9);
    let diff = std::fs::read_to_string(receipt["diff"]["path"].as_str().unwrap()).unwrap();
    assert!(diff.contains("+export function clamp") && diff.contains("test/clamp.test.ts"), "{diff}");
    let files: Vec<String> = serde_json::from_str::<Vec<Value>>(&v.3).map(|_| vec![]).unwrap_or_default();
    let _ = files;
    // --- the event stream shows the whole story
    let ev = env.events(&run);
    let types: Vec<&str> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
    for t in ["run_started", "model_request", "model_response", "tool_call", "tool_dispatched", "tool_result", "diff", "test_result",
              "supervisor_attached", "final_message", "verification_started", "verification", "run_completed"] {
        assert!(types.contains(&t), "missing event {t}: {types:?}");
    }
    let tests: Vec<&Value> = ev.iter().filter(|e| e["type"] == "test_result").collect();
    assert_eq!(tests.first().unwrap()["data"]["exit_code"], 1, "first agent test run fails");
    assert!(tests.iter().any(|e| e["data"]["phase"] == "verification_independent" && e["data"]["exit_code"] == 0));
    assert!(ev.iter().any(|e| e["type"] == "tool_result" && e["data"]["is_error"] == true
        && e["data"]["output"].as_str().unwrap().contains("matches 2 times")), "non-unique edit should be rejected");
    // Persist the human-readable trace as evidence.
    let trace = env.ok(&["agent", "watch", &run]);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/agent-acceptance-trace.txt");
    std::fs::write(&out, format!("{trace}\n--- receipt {receipt_path}\n{}\n--- final diff\n{diff}", serde_json::to_string_pretty(&receipt).unwrap())).unwrap();

    matrix(&format!("agent acceptance: agentd SIGKILL + in-orb supervisor SIGKILL during `sleep 6 && bun test` | PASS | {} turns, {} tool calls each executed once, cost ${:.6} == provider, same worker {}, independent verification passed", usage["turns"], calls.len(), cost, worker_before));
    env.kill_agentd();
    kill_loops(&env);
}

// ---------------------------------------------------------------------------

fn wait_exit(child: &mut Option<Child>, secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if let Some(c) = child.as_mut() {
            if c.try_wait().unwrap().is_some() {
                child.take();
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn approval_for(env: &Env, run: &str, call: &str) -> String {
    let e = env.wait_event(run, &format!("approval for {call}"), 60, |e| e["type"] == "approval_requested" && e["data"]["call_id"] == call);
    e["data"]["approval_id"].as_str().unwrap().to_string()
}

#[test]
fn agent_effects_need_approval_and_happen_exactly_once() {
    let _g = serial();
    let script: Script = Arc::new(|turn, _req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        let cmd = |c: &str| call("execute_command", json!({ "command": c }));
        match turn {
            0 => call("edit_file", json!({ "path": "NOTES.md", "old_str": "", "new_str": "# Notes\nclamp is next.\n" })),
            1 => cmd("git checkout -qb agent/notes && git add -A && git -c user.email=agent@orbd -c user.name=orbd-agent commit -qm 'Add notes'"),
            2 => cmd("git push origin HEAD:agent/notes"),
            3 => cmd("git push origin HEAD:main"),
            4 => cmd("git status && git push origin HEAD:agent/sneaky"),
            5 => cmd("orb-effect payment '{\"amount\": 5, \"currency\": \"USD\", \"to\": \"acct_42\"}'"),
            6 => cmd("rm -rf build"),
            _ => json!({ "role": "assistant", "content": "Notes committed and pushed; payment sent." }),
        }
    });
    let (port, _served) = start_model(script);
    let mut env = Env::new(port);
    // A fake payment provider that records every invocation and dedups by key.
    let pay = env.dir.join("pay.sh");
    std::fs::write(&pay, format!(
        "#!/bin/sh\necho invoked >> {d}/pay-invocations.log\nif grep -q \"^$ORBD_IDEMPOTENCY_KEY \" {d}/ledger.log 2>/dev/null; then echo duplicate-ignored; exit 0; fi\n\
         echo \"$ORBD_IDEMPOTENCY_KEY $(cat)\" >> {d}/ledger.log\necho charged\n", d = env.dir.display())).unwrap();
    let status = env.dir.join("pay-status.sh");
    std::fs::write(&status, format!("#!/bin/sh\ngrep -q \"^$ORBD_IDEMPOTENCY_KEY \" {d}/ledger.log 2>/dev/null && echo done || echo absent\n", d = env.dir.display())).unwrap();
    Command::new("chmod").arg("+x").arg(&pay).arg(&status).status().unwrap();
    let orb = env.create_orb("fx");
    std::fs::write(env.home.join("connectors.toml"), format!("[connectors.payment]\ncommand = \"{}\"\nstatus = \"{}\"\n", pay.display(), status.display())).unwrap();

    env.start_agentd(&[("ORBD_CRASH_AT", "effect.after_execute")]);
    let origin = format!("file://{}", env.origin.display());
    let run = env.ok(&["agent", "start", &orb, "--goal", "Write NOTES.md, commit it, push it for review, then pay invoice 42.",
        "--model", "scripted/effects", "--verify", "test -f NOTES.md", "--push-remote", &origin]).trim().to_string();

    // Push: approve, crash right after the push, restart; it must not push again.
    let apr = approval_for(&env, &run, "call_2_0");
    assert_eq!(env.status(&run)["state"], "AwaitingApproval");
    let pending = env.ok(&["agent", "approvals"]);
    assert!(pending.contains(&apr) && pending.contains("git_push"), "{pending}");
    env.ok(&["agent", "approve", &apr]);
    assert!(wait_exit(&mut env.agentd, 60), "agentd should crash after the push");
    assert!(env.agentd_log(1).contains("ORBD_CRASH_INJECTED effect.after_execute"));
    let push_log = env.origin.join("push.log");
    let pushes = || std::fs::read_to_string(&push_log).unwrap_or_default().lines().count();
    assert_eq!(pushes(), 1);

    // Payment: same crash point on the next supervisor.
    env.start_agentd(&[("ORBD_CRASH_AT", "effect.after_execute")]);
    let apr2 = approval_for(&env, &run, "call_5_0");
    env.ok(&["agent", "approve", &apr2]);
    assert!(wait_exit(&mut env.agentd, 60), "agentd should crash after the payment");
    assert!(env.agentd_log(2).contains("ORBD_CRASH_INJECTED effect.after_execute"));
    assert_eq!(std::fs::read_to_string(env.dir.join("ledger.log")).unwrap().lines().count(), 1, "charged before the crash");

    // Destructive command: denied by the human.
    env.start_agentd(&[]);
    let apr3 = approval_for(&env, &run, "call_6_0");
    env.ok(&["agent", "deny", &apr3, "--reason", "not needed"]);
    let done = env.wait_state(&run, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(done["state"], "Completed", "{done}\n{}", env.diag(&run));

    // Exactly once, and only what was approved.
    assert_eq!(pushes(), 1, "push repeated after the crash");
    let sandbox_head = env.exec(&orb, "git rev-parse agent/notes").trim().to_string();
    assert_eq!(git(&env.origin, &["rev-parse", "refs/heads/agent/notes"]), sandbox_head);
    assert!(Command::new("git").arg("-C").arg(&env.origin).args(["rev-parse", "--verify", "-q", "refs/heads/agent/sneaky"]).output().unwrap().stdout.is_empty());
    let main_before = git(&env.origin, &["rev-parse", "refs/heads/main"]);
    assert_ne!(main_before, sandbox_head, "main must not move");
    assert_eq!(std::fs::read_to_string(env.dir.join("pay-invocations.log")).unwrap().lines().count(), 1, "payment connector invoked more than once");
    assert_eq!(std::fs::read_to_string(env.dir.join("ledger.log")).unwrap().lines().count(), 1);
    let db = env.db();
    let effects: Vec<(String, String, i64)> = db.prepare("SELECT kind, state, executions FROM agent_effects WHERE run_id = ?1 ORDER BY created_at").unwrap()
        .query_map([&run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|x| x.unwrap()).collect();
    assert_eq!(effects, vec![("git_push".into(), "Done".into(), 1), ("payment".into(), "Done".into(), 1)]);
    let ev = env.events(&run);
    let result = |call: &str| ev.iter().find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == call).unwrap()["data"].clone();
    assert!(result("call_2_0")["output"].as_str().unwrap().contains("not re-executed"), "{}", result("call_2_0"));
    assert!(result("call_3_0")["output"].as_str().unwrap().contains("push denied by policy"));
    assert!(result("call_4_0")["output"].as_str().unwrap().contains("standalone command"));
    assert!(result("call_5_0")["output"].as_str().unwrap().contains("not re-executed"));
    assert!(result("call_6_0")["output"].as_str().unwrap().contains("denied by a human reviewer: not needed"));
    let approvals: Vec<(String, String)> = db.prepare("SELECT kind, state FROM agent_approvals WHERE run_id = ?1 ORDER BY created_at").unwrap()
        .query_map([&run], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|x| x.unwrap()).collect();
    assert_eq!(approvals, vec![("git_push".into(), "Approved".into()), ("payment".into(), "Approved".into()), ("destructive_command".into(), "Denied".into())]);
    matrix("agent: git push approved, agentd crashes after pushing (effect.after_execute) | PASS | reconciled via ls-remote, pushed once, ref == sandbox commit");
    matrix("agent: payment approved, agentd crashes after charging | PASS | reconciled via connector status, connector invoked once");
    matrix("agent: push to main / chained push / destructive rm -rf | PASS | policy-denied / rejected as non-standalone / human-denied");
    env.kill_agentd();
    kill_loops(&env);
}

#[test]
fn agent_budgets_permissions_and_fail_closed() {
    let _g = serial();
    // (a) budget: a model that never stops exploring.
    let looping: Script = Arc::new(|turn, _| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, "list_files", json!({}))] }));
    let (port, served) = start_model(looping);
    let mut env = Env::new(port);
    let orb = env.create_orb("budget");
    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--goal", "explore", "--model", "m", "--verify", "true", "--max-turns", "3"]).trim().to_string();
    let s = env.wait_state(&run, &["Failed", "Completed"], 60);
    assert_eq!(s["state"], "Failed");
    assert!(s["reason"].as_str().unwrap().contains("max model turns (3)"), "{s}");
    assert_eq!(served.calls.lock().unwrap().len(), 3, "the gateway must refuse the 4th call before it reaches the provider");
    let run2 = env.ok(&["agent", "start", &orb, "--goal", "explore", "--model", "m", "--verify", "true", "--max-tool-calls", "2"]).trim().to_string();
    let s2 = env.wait_state(&run2, &["Failed"], 60);
    assert!(s2["reason"].as_str().unwrap().contains("max tool calls (2)"), "{s2}");
    let run3 = env.ok(&["agent", "start", &orb, "--goal", "explore", "--model", "m", "--verify", "true", "--max-usd", "0.002"]).trim().to_string();
    let s3 = env.wait_state(&run3, &["Failed"], 60);
    assert!(s3["reason"].as_str().unwrap().contains("max spend"), "{s3}");
    assert!(s3["usage"]["cost_usd"].as_f64().unwrap() >= 0.002);
    matrix("agent: max turns / max tool calls / max spend | PASS | run Failed with the budget named; no provider call beyond the turn limit");
    env.kill_agentd();
    kill_loops(&env);
    drop(env);

    // (b) read-only permissions, and a final message that is not believed.
    let liar: Script = Arc::new(|turn, _| match turn {
        0 => json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "edit_file", json!({ "path": "src/math.ts", "old_str": "a + b", "new_str": "a - b" }))] }),
        _ => json!({ "role": "assistant", "content": "All done, tests pass!" }),
    });
    let (port, _) = start_model(liar);
    let mut env = Env::new(port);
    let orb = env.create_orb("ro");
    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--goal", "add clamp", "--model", "m", "--verify", "bun test", "--permissions", "read-only",
        "--require", "src/", "--max-verifications", "2"]).trim().to_string();
    let s = env.wait_state(&run, &["Failed", "Completed"], 120);
    assert_eq!(s["state"], "Failed", "{s}");
    assert!(s["reason"].as_str().unwrap().contains("verification attempts exhausted"));
    let ev = env.events(&run);
    assert!(ev.iter().any(|e| e["type"] == "tool_result" && e["data"]["output"].as_str().unwrap_or("").contains("permission denied")));
    assert_eq!(ev.iter().filter(|e| e["type"] == "verification" && e["data"]["passed"] == false).count(), 2, "claims of success were checked twice");
    assert!(env.exec(&orb, "cat src/math.ts").contains("a + b"), "read-only run modified the workspace");
    matrix("agent: read-only run tries edit_file; model claims success with no change | PASS | permission denied; 2 failed independent verifications; run Failed (claim not believed)");
    env.kill_agentd();
    kill_loops(&env);
    drop(env);

    // (c) ambiguous interrupted mutation: fail closed, operator resolves.
    let amb: Script = Arc::new(|turn, req| match turn {
        0 => json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "execute_command", json!({ "command": "sleep 5 && echo shipped > out.txt" }))] }),
        1 => {
            assert!(last_tool_output(req).contains("operator marked"), "{}", last_tool_output(req));
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(1, 0, "edit_file", json!({ "path": "out.txt", "old_str": "", "new_str": "shipped\n" }))] })
        }
        _ => json!({ "role": "assistant", "content": "Wrote out.txt." }),
    });
    let (port, served) = start_model(amb);
    let mut env = Env::new(port);
    let orb = env.create_orb("amb");
    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--goal", "write out.txt", "--model", "m", "--verify", "test -f out.txt"]).trim().to_string();
    env.wait_event(&run, "the command to start", 60, |e| e["type"] == "tool_dispatched");
    std::thread::sleep(Duration::from_millis(1500));
    env.exec(&orb, "pkill -KILL -f '[w]orker.ts'");
    let s = env.wait_state(&run, &["Paused"], 60);
    assert!(s["reason"].as_str().unwrap().contains("ambiguous interrupted tool call call_0_0"), "{s}");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(served.calls.lock().unwrap().len(), 1, "no model turn while paused");
    let r = env.run(&["agent", "resume", &run]);
    assert!(!r.status.success() && String::from_utf8_lossy(&r.stderr).contains("ambiguous"), "resume without resolution must refuse");
    env.ok(&["agent", "resume", &run, "--resolve", "call_0_0=fail"]);
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));
    matrix("agent: worker killed mid `sleep 5 && echo > out.txt` | PASS | run Paused (ambiguous), no model turns, resume refused until the operator resolved it, then completed");
    env.kill_agentd();
    kill_loops(&env);
    drop(env);

    // (d) cancellation and deadline.
    let slow: Script = Arc::new(|turn, _| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, "execute_command", json!({ "command": "sleep 20" }))] }));
    let (port, _) = start_model(slow);
    let mut env = Env::new(port);
    let orb = env.create_orb("cancel");
    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--goal", "wait", "--model", "m", "--verify", "true"]).trim().to_string();
    env.wait_event(&run, "dispatch", 60, |e| e["type"] == "tool_dispatched");
    env.ok(&["agent", "cancel", &run]);
    let s = env.wait_state(&run, &["Cancelled"], 30);
    assert_eq!(s["state"], "Cancelled");
    let run2 = env.ok(&["agent", "start", &orb, "--goal", "wait", "--model", "m", "--verify", "true", "--deadline-secs", "4"]).trim().to_string();
    let s2 = env.wait_state(&run2, &["Failed"], 60);
    assert!(s2["reason"].as_str().unwrap().contains("deadline"), "{s2}");
    let loops = Command::new("pgrep").args(["-f", "agent-loop.ts"]).output().unwrap();
    let mine = String::from_utf8_lossy(&loops.stdout).lines().filter(|pid| {
        String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default()).contains(&env.home.to_string_lossy().to_string())
    }).count();
    assert_eq!(mine, 0, "agent loops must be stopped for finished runs");
    matrix("agent: cancel mid-command; 4s wall-clock deadline | PASS | Cancelled / Failed(deadline); loop processes stopped");
    env.kill_agentd();
    kill_loops(&env);
}

#[test]
fn orb_from_github_repository() {
    let _g = serial();
    let (port, _) = start_model(Arc::new(|_, _| json!({ "role": "assistant", "content": "n/a" })));
    let mut env = Env::new(port);
    let name = format!("gh-{}", rnd());
    let out = env.ok(&["create", &name, "--repo", "https://github.com/octocat/Hello-World", "--no-snapshot"]);
    env.orbs.push(name.clone());
    assert!(out.contains("Running"), "{out}");
    assert_eq!(env.exec(&name, "git remote get-url origin").trim(), "https://github.com/octocat/Hello-World");
    assert!(env.exec(&name, "cat README").contains("Hello World"));
    let s: Value = serde_json::from_str(&env.ok(&["status", &name])).unwrap();
    assert_eq!(s["host"]["source_url"], "https://github.com/octocat/Hello-World");
    assert_eq!(s["host"]["repo_commit"].as_str().unwrap().len(), 40);
    matrix("orb created directly from https://github.com/octocat/Hello-World | PASS | origin is the GitHub URL, checkout at a pinned commit");
}

/// TypeScript unit tests: sandbox tool executor rules and the loop's validation.
#[test]
fn typescript_unit_tests() {
    for (dir, file) in [("worker", "agent_tools.test.ts"), ("agent", "loop.test.ts")] {
        let o = Command::new("bun").args(["test", file]).current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(dir)).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(o.status.success() && text.contains(" 0 fail"), "{file}:\n{text}");
    }
}

/// Live model run. Needs OPENROUTER_API_KEY and ORBD_LIVE_MODEL (an OpenRouter model id).
#[test]
#[ignore = "needs OPENROUTER_API_KEY and ORBD_LIVE_MODEL; run with --ignored"]
fn live_openrouter_coding_task() {
    let _g = serial();
    let model = std::env::var("ORBD_LIVE_MODEL").expect("ORBD_LIVE_MODEL");
    assert!(std::env::var("OPENROUTER_API_KEY").is_ok(), "OPENROUTER_API_KEY");
    let mut env = Env::new(0);
    let orb = env.create_orb("live");
    let mut c = Command::new(env!("CARGO_BIN_EXE_orbd"));
    c.args(["host", "agentd"]).env("ORBD_HOME", &env.home).env_remove("ORBD_MODEL_BASE_URL");
    env.agentd = Some(c.stdout(Stdio::null()).stderr(std::fs::File::create(env.dir.join("agentd-1.log")).unwrap()).spawn().unwrap());
    env.agentd_logs = 1;
    let run = env.ok(&["agent", "start", &orb, "--goal", GOAL, "--model", &model, "--verify", "bun test", "--protect", "test/math.test.ts",
        "--require", "src/,test/", "--max-usd", "0.50", "--max-turns", "30"]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 900);
    println!("{}", env.ok(&["agent", "watch", &run]));
    assert_eq!(s["state"], "Completed", "{s}");
}
