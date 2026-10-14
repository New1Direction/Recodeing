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
    /// (turn, request body sha, prompt tokens, completion tokens, cost) per answered request.
    calls: Arc<Mutex<Vec<(usize, String, i64, i64, f64)>>>,
    /// Authorization header of every chat request ("" if absent).
    auth: Arc<Mutex<Vec<String>>>,
}

/// Prices the scripted provider charges (USD per token), published like OpenRouter's /models.
const P_IN: f64 = 1e-6;
const P_OUT: f64 = 4e-6;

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
                let mut first = String::new();
                let mut auth = String::new();
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if first.is_empty() {
                        first = line.clone();
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if line.to_ascii_lowercase().starts_with("authorization:") {
                        auth = line[14..].trim().to_string();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                if first.starts_with("GET") && first.contains("/models") {
                    let ids = ["scripted/acceptance", "scripted/effects", "scripted/creds", "scripted/lost", "scripted/net", "m", "rehearsal"];
                    let data: Vec<Value> = ids.iter().map(|id| json!({ "id": id, "pricing": { "prompt": P_IN.to_string(), "completion": P_OUT.to_string() } })).collect();
                    let b = json!({ "data": data }).to_string();
                    let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
                    return;
                }
                served.auth.lock().unwrap().push(auth);
                let mut body = vec![0u8; len];
                r.read_exact(&mut body).unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                let turn = req["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "assistant").count();
                let message = script(turn, &req);
                let pt = (body.len() / 4) as i64;
                let ct = 40 + turn as i64;
                let cost = pt as f64 * P_IN + ct as f64 * P_OUT;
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
        Env::new_with(model_port, |_| {})
    }

    fn new_with(model_port: u16, tweak: impl FnOnce(&Path)) -> Env {
        require_docker();
        let dir = std::env::temp_dir().join(format!("orbd-agent-{}", rnd()));
        let work = dir.join("work");
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mathlib");
        assert!(Command::new("cp").arg("-a").arg(&fixture).arg(&work).status().unwrap().success());
        std::fs::write(work.join("nonce.txt"), rnd()).unwrap();
        tweak(&work);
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

    fn thread_ok(&self, args: &[&str]) -> String {
        let o = Command::new(env!("CARGO_BIN_EXE_orbd")).arg("thread").args(args).env("ORBD_HOME", &self.home).output().unwrap();
        assert!(o.status.success(), "orbd thread {args:?}:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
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
    // The fresh sandbox ran the *modified* code: the snapshot alone has 2 tests
    // and no clamp; the independent run must have executed the agent's 3 new ones.
    let ind_log: String = db.query_row("SELECT independent_log FROM agent_verifications WHERE run_id = ?1 ORDER BY seq DESC", [&run], |r| r.get(0)).unwrap();
    assert!(ind_log.contains("(pass) clamp inside range") && ind_log.contains("(pass) clamp rejects inverted range"), "{ind_log}");
    assert!(ind_log.contains(" 5 pass") && ind_log.contains(" 0 fail"), "{ind_log}");
    let snap_tests = Command::new("docker").args(["run", "--rm", "--network", "none", &v.4, "bash", "-c", "cd /workspace/project && bun test 2>&1 | tail -4"]).output().unwrap();
    let snap_out = String::from_utf8_lossy(&snap_tests.stdout);
    assert!(snap_out.contains(" 2 pass") && !snap_out.contains("clamp"), "control: the unmodified snapshot runs only the original tests: {snap_out}");
    let receipt_path = env.ok(&["agent", "receipt", &run]).lines().next().unwrap().to_string();
    let receipt: Value = serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["state"], "Completed");
    assert_eq!(receipt["sandbox"]["worker_identity"].as_str().unwrap(), worker_before);
    assert_eq!(receipt["tool_calls"].as_array().unwrap().len(), 9);
    let diff = std::fs::read_to_string(receipt["diff"]["path"].as_str().unwrap()).unwrap();
    assert!(diff.contains("+export function clamp") && diff.contains("test/clamp.test.ts"), "{diff}");
    let files: Vec<String> = serde_json::from_str::<Vec<Value>>(&v.3).map(|_| vec![]).unwrap_or_default();
    let _ = files;
    // --- the event stream shows the whole story (egress is restored on the next reconcile pass)
    env.wait_event(&run, "network restore", 30, |e| e["type"] == "network_restored");
    let ev = env.events(&run);
    let types: Vec<&str> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
    for t in ["network_restricted", "network_restored", "run_started", "model_request", "model_response", "tool_call", "tool_dispatched", "tool_result", "diff", "test_result",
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
    let before = served.calls.lock().unwrap().len();
    let run3 = env.ok(&["agent", "start", &orb, "--goal", "explore", "--model", "m", "--verify", "true", "--max-usd", "0.02"]).trim().to_string();
    let s3 = env.wait_state(&run3, &["Failed"], 60);
    assert!(s3["reason"].as_str().unwrap().contains("spend ceiling"), "{s3}");
    let spent = s3["usage"]["cost_usd"].as_f64().unwrap();
    let provider: f64 = served.calls.lock().unwrap()[before..].iter().map(|c| c.4).sum();
    assert!(spent > 0.0 && spent <= 0.02, "strict ceiling crossed: ${spent}");
    assert!((spent - provider).abs() < 1e-9, "accounted ${spent} != provider ${provider}");
    matrix(&format!("agent: max turns / max tool calls / strict $0.02 ceiling | PASS | Failed naming the budget; no call beyond the turn limit; spent ${spent:.5} <= $0.02 (calls shrunk/refused using provider prices)"));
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

/// Spike 002B live validation with a real OpenRouter model.
///   OPENROUTER_API_KEY=… ORBD_LIVE_MODEL=<openrouter model id> \
///   [ORBD_LIVE_MAX_USD=0.50] cargo test --test agent live_openrouter -- --ignored --nocapture
/// The key goes into the host credential store (never into an orb). The test
/// injects a lost model call, kills both supervisors mid-run, and requires an
/// independently verified completion. Evidence is written to target/live-evidence/.
#[test]
#[ignore = "needs OPENROUTER_API_KEY and ORBD_LIVE_MODEL; run with --ignored"]
fn live_openrouter_coding_task() {
    let _g = serial();
    let model = std::env::var("ORBD_LIVE_MODEL").expect("set ORBD_LIVE_MODEL to an OpenRouter model id");
    // `rehearsal` runs this exact test against the scripted provider, to check
    // the harness before spending money. It proves nothing about real models.
    let rehearsal = model == "rehearsal";
    let mock = rehearsal.then(|| start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        match turn {
            0 => call("execute_command", json!({ "command": "bun test" })),
            1 => { assert!(last_tool_output(req).contains("exit_code: 1")); call("read_file", json!({ "path": "src/math.ts" })) }
            2 => call("edit_file", json!({ "path": "src/math.ts", "old_str": "  return a - b;\n}\n", "new_str": "  return a - b;\n}\n\nexport function clamp(value: number, min: number, max: number): number {\n  if (min > max) throw new RangeError(\"min > max\");\n  return Math.min(max, Math.max(min, value));\n}\n" })),
            3 => call("edit_file", json!({ "path": "test/clamp.test.ts", "old_str": "test(\"clamp inside range\"", "new_str": "test(\"clamp at bounds\", () => {\n  expect(clamp(0, 0, 10)).toBe(0);\n});\n\ntest(\"clamp inside range\"" })),
            4 => call("execute_command", json!({ "command": "sleep 4 && bun test" })),
            _ => json!({ "role": "assistant", "content": "Implemented clamp and added a bounds test; bun test passes." }),
        }
    })));
    let key = if rehearsal { "rehearsal-key".to_string() } else { std::env::var("OPENROUTER_API_KEY").expect("set OPENROUTER_API_KEY") };
    let max_usd = std::env::var("ORBD_LIVE_MAX_USD").unwrap_or_else(|_| "0.50".into());
    let mut env = Env::new_with(0, |w| {
        // A failing test the agent must make pass: clamp is not implemented yet.
        std::fs::write(w.join("test/clamp.test.ts"), CLAMP_TESTS).unwrap();
    });
    let mut c = env.cmd(&["credential", "set", "OPENROUTER_API_KEY"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(key.as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let orb = env.create_orb("live");
    let state_dir = env.orb_state_dir(&orb);
    let worker_before: String = rusqlite::Connection::open(state_dir.join("orb.db")).unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| r.get(0)).unwrap();
    let goal = "Run `bun test` first: test/clamp.test.ts fails because `clamp(value, min, max)` does not exist yet. \
Implement clamp in src/math.ts (inclusive range; throw RangeError when min > max) so that all tests pass, \
then add one more test case to test/clamp.test.ts. Do not modify test/math.test.ts.";
    let mock_port = mock.as_ref().map(|(p, served)| (*p, served.clone()));
    let start = |env: &mut Env, extra: &[(&str, &str)]| {
        let mut c = env.cmd(&["agentd"]);
        c.env_remove("OPENROUTER_API_KEY").env_remove("ORBD_MODEL_BASE_URL");
        if let Some((port, _)) = &mock_port {
            c.env("ORBD_MODEL_BASE_URL", format!("http://127.0.0.1:{port}/v1")).env("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1");
        }
        for (k, v) in extra {
            c.env(k, v);
        }
        env.agentd_logs += 1;
        let log = std::fs::File::create(env.dir.join(format!("agentd-{}.log", env.agentd_logs))).unwrap();
        env.agentd = Some(c.stdout(Stdio::null()).stderr(log).spawn().unwrap());
        std::thread::sleep(Duration::from_millis(300));
    };
    // Phase 1: lose the first real model response (billed, never recorded).
    start(&mut env, &[("ORBD_CRASH_AT", "agent.model.after_upstream")]);
    let run = env.ok(&["agent", "start", &orb, "--goal", goal, "--model", &model, "--verify", "bun test",
        "--protect", "test/math.test.ts", "--require", "src/,test/", "--max-usd", &max_usd, "--max-turns", "30",
        "--max-tool-calls", "60", "--deadline-secs", "900", "--tool-timeout-secs", "120"]).trim().to_string();
    assert!(wait_exit(&mut env.agentd, 180), "agentd should die after the first model response");
    start(&mut env, &[]);
    // Phase 2: kill both supervisors while a command runs in the sandbox.
    env.wait_event(&run, "a command dispatch", 600, |e| e["type"] == "tool_dispatched" && e["data"]["call_id"].is_string()
        && env.events(&run).iter().any(|c| c["type"] == "tool_call" && c["data"]["call_id"] == e["data"]["call_id"] && c["data"]["name"] == "execute_command"));
    env.kill_agentd();
    env.exec(&orb, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    std::thread::sleep(Duration::from_secs(2));
    start(&mut env, &[]);
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused", "Cancelled"], 900);

    // Evidence, whatever the outcome.
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/live-evidence").join(&run);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("trace.txt"), env.ok(&["agent", "watch", &run])).unwrap();
    std::fs::write(out.join("events.jsonl"), env.ok(&["agent", "watch", &run, "--json"])).unwrap();
    std::fs::write(out.join("status.json"), serde_json::to_string_pretty(&s).unwrap()).unwrap();
    if let Ok(r) = std::fs::read(env.home.join("agent").join(&run).join("receipt.json")) {
        std::fs::write(out.join("receipt.json"), r).unwrap();
    }
    println!("live evidence: {}\n{}", out.display(), serde_json::to_string_pretty(&s).unwrap());

    assert_eq!(s["state"], "Completed", "live run did not complete: {s}");
    let u = &s["usage"];
    assert!(u["cost_usd"].as_f64().unwrap() > 0.0, "provider-reported cost missing: {u}");
    assert!(u["lost_model_calls"].as_i64().unwrap() >= 1 && u["lost_cost_upper_usd"].as_f64().unwrap() > 0.0, "{u}");
    assert!(u["cost_usd"].as_f64().unwrap() + u["lost_cost_upper_usd"].as_f64().unwrap() <= max_usd.parse::<f64>().unwrap() + 1e-9);
    let ev = env.events(&run);
    assert!(ev.iter().any(|e| e["type"] == "test_result" && e["data"]["phase"] == "agent" && e["data"]["exit_code"] != 0),
        "the agent never observed a failing test run");
    assert!(ev.iter().any(|e| e["type"] == "supervisor_attached"));
    let db = env.db();
    let ledger = std::fs::read_to_string(state_dir.join("spool/ledger/executions.log")).unwrap();
    let tids: Vec<i64> = db.prepare("SELECT orb_task_id FROM agent_tool_calls WHERE run_id = ?1 AND orb_task_id IS NOT NULL").unwrap()
        .query_map([&run], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect();
    for t in tids {
        assert_eq!(ledger.lines().filter(|l| l.split_whitespace().next() == Some(&t.to_string())).count(), 1, "orb task {t} ran more than once");
    }
    let (ind_exit, ind_log): (i64, String) = db.query_row(
        "SELECT independent_exit, independent_log FROM agent_verifications WHERE run_id = ?1 AND passed = 1", [&run], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(ind_exit, 0);
    assert!(ind_log.contains("clamp"), "fresh sandbox did not run the clamp tests: {ind_log}");
    let worker_after: String = rusqlite::Connection::open(state_dir.join("orb.db")).unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(worker_before, worker_after);
    env.kill_agentd();
}


// ---------------------------------------------------------------------------
// Spike 002B validation (no live model needed)

fn write_then_finish(file: &'static str) -> Script {
    Arc::new(move |turn, _| match turn {
        0 => json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "edit_file", json!({ "path": file, "old_str": "", "new_str": "ok\n" }))] }),
        _ => json!({ "role": "assistant", "content": "done" }),
    })
}

#[test]
fn agent_credentials_stay_on_host() {
    let _g = serial();
    const KEY: &str = "sk-or-v1-fake-test-key-7f3a9c";
    let script: Script = Arc::new(|turn, _| match turn {
        0 => json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "execute_command", json!({ "command":
            "env; cat /orb/state/runtime/secrets.env 2>&1; grep -rIl 'fake-test-key' / --exclude-dir=proc --exclude-dir=sys 2>/dev/null; echo scan-done" }))] }),
        1 => json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(1, 0, "edit_file", json!({ "path": "note.txt", "old_str": "", "new_str": "x\n" }))] }),
        _ => json!({ "role": "assistant", "content": "done" }),
    });
    let (port, served) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("cred");
    // Provider keys cannot go into the orb secret store at all.
    let mut c = env.cmd(&["secret", "set", "OPENROUTER_API_KEY"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(KEY.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("credential set"), "{}", String::from_utf8_lossy(&o.stderr));
    let mut c = env.cmd(&["credential", "set", "OPENROUTER_API_KEY"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(KEY.as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let mode = std::fs::metadata(env.home.join("credentials.env")).unwrap().permissions();
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o600);

    env.start_agentd(&[("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1")]);
    let run = env.ok(&["agent", "start", &orb, "--goal", "inspect", "--model", "scripted/creds", "--verify", "test -f note.txt"]).trim().to_string();
    env.wait_event(&run, "first dispatch", 60, |e| e["type"] == "tool_dispatched");
    let loop_pid = std::fs::read_to_string(env.home.join("agent").join(&run).join("loop.pid")).unwrap();
    let loop_env = String::from_utf8_lossy(&std::fs::read(format!("/proc/{}/environ", loop_pid.trim())).unwrap_or_default()).to_string();
    assert!(!loop_env.is_empty() && !loop_env.contains(KEY) && !loop_env.contains("OPENROUTER"), "loop env: {loop_env}");
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}");
    let out = env.events(&run).into_iter().find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == "call_0_0").unwrap();
    let full: String = env.db().query_row("SELECT result FROM agent_tool_calls WHERE run_id = ?1 AND call_id = 'call_0_0'", [&run], |r| r.get(0)).unwrap();
    assert!(full.contains("scan-done") && !full.contains(KEY) && !full.contains("fake-test-key"), "sandbox could see the key: {}", out["data"]["output"]);
    let orb_secrets = std::fs::read_to_string(env.orb_state_dir(&orb).join("runtime/secrets.env")).unwrap_or_default();
    assert!(!orb_secrets.contains(KEY));
    // The host gateway did use it.
    assert!(served.auth.lock().unwrap().iter().all(|a| a == &format!("Bearer {KEY}")), "{:?}", served.auth.lock().unwrap());
    // And never sends it to a non-OpenRouter base unless explicitly allowed.
    env.kill_agentd();
    env.start_agentd(&[]);
    let n = served.auth.lock().unwrap().len();
    let run2 = env.ok(&["agent", "start", &orb, "--goal", "again", "--model", "scripted/creds", "--verify", "true", "--max-turns", "1"]).trim().to_string();
    env.wait_state(&run2, &["Failed", "Completed", "Paused"], 60);
    assert_eq!(served.auth.lock().unwrap()[n..].iter().filter(|a| !a.is_empty()).count(), 0, "key sent to a custom base without opt-in");
    matrix("agent: OpenRouter key in host credential store | PASS | refused by orb secret store; absent from sandbox env, files (grep -r /), orb runtime secrets and the loop process; only the host gateway sent it; not sent to custom bases without opt-in");
    env.kill_agentd();
}

#[test]
fn agent_interrupted_model_requests_are_charged_conservatively() {
    let _g = serial();
    let (port, served) = start_model(write_then_finish("f.txt"));
    let mut env = Env::new(port);
    let orb = env.create_orb("lost");
    for point in ["agent.model.after_upstream", "agent.model.before_upstream"] {
        let before = served.calls.lock().unwrap().len();
        env.start_agentd(&[("ORBD_CRASH_AT", point)]);
        let run = env.ok(&["agent", "start", &orb, "--goal", "write f.txt", "--model", "scripted/lost", "--verify", "test -f f.txt", "--max-usd", "1"]).trim().to_string();
        assert!(wait_exit(&mut env.agentd, 60), "agentd should crash at {point}");
        env.start_agentd(&[]);
        let s = env.wait_state(&run, &["Completed", "Failed"], 120);
        assert_eq!(s["state"], "Completed", "{s}");
        let calls = served.calls.lock().unwrap()[before..].to_vec();
        let provider_total: f64 = calls.iter().map(|c| c.4).sum();
        let turn0 = calls.iter().filter(|c| c.0 == 0).count();
        let u = &s["usage"];
        let (known, lost_upper) = (u["cost_usd"].as_f64().unwrap(), u["lost_cost_upper_usd"].as_f64().unwrap());
        assert_eq!(u["lost_model_calls"], 1, "{point}");
        let db = env.db();
        let states: Vec<String> = db.prepare("SELECT state FROM model_calls WHERE run_id = ?1 AND turn = 0 ORDER BY attempt").unwrap()
            .query_map([&run], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(states, vec!["Lost".to_string(), "Completed".to_string()], "{point}");
        if point == "agent.model.after_upstream" {
            // The provider answered (and billed) turn 0 twice; one answer was lost.
            assert_eq!(turn0, 2);
            let lost_actual = calls.iter().find(|c| c.0 == 0).unwrap().4;
            assert!(lost_upper >= lost_actual, "upper bound ${lost_upper} < real ${lost_actual}");
            assert!((known - (provider_total - lost_actual)).abs() < 1e-9, "known ${known} vs provider-minus-lost");
        } else {
            // Crashed before sending: nothing billed, but we cannot know that, so it is still charged.
            assert_eq!(turn0, 1);
            assert!((known - provider_total).abs() < 1e-9);
            assert!(lost_upper > 0.0);
        }
        assert!(known + lost_upper >= provider_total, "accounted ${} < provider ${provider_total}", known + lost_upper);
        let receipt: Value = serde_json::from_str(&env.ok(&["agent", "receipt", &run]).splitn(2, '\n').nth(1).unwrap()).unwrap();
        assert_eq!(receipt["usage"]["lost_model_calls"], 1);
        assert!(receipt["model_calls"].as_array().unwrap().iter().any(|m| m["state"] == "Lost" && m["reserved_usd"].as_f64().unwrap() == lost_upper));
        matrix(&format!("agent: crash at {point} | PASS | turn re-asked; lost call charged at its ${lost_upper:.6} reservation; known ${known:.6} == provider-billed persisted calls; accounted >= provider ${provider_total:.6}"));
        env.kill_agentd();
    }
}

#[test]
fn agent_sandbox_network_restricted_during_runs() {
    let _g = serial();
    let script: Script = Arc::new(|turn, _| {
        let cmd = |c: &str| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, "execute_command", json!({ "command": c }))] });
        match turn {
            0 => cmd("getent hosts github.com >/dev/null && echo DNS-OK || echo NO-DNS; timeout 5 bash -c 'exec 3<>/dev/tcp/140.82.112.3/443' 2>/dev/null && echo TCP-OK || echo NO-TCP"),
            1 => cmd("bun test"),
            2 => json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(2, 0, "edit_file", json!({ "path": "n.txt", "old_str": "", "new_str": "x\n" }))] }),
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    });
    let (port, _) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("net");
    let dns = |env: &Env| env.exec(&orb, "getent hosts github.com >/dev/null && echo DNS-OK || echo NO-DNS").trim().to_string();
    assert_eq!(dns(&env), "DNS-OK", "precondition: orbs have egress by default");
    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--goal", "check", "--model", "scripted/net", "--verify", "bun test"]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}");
    let ev = env.events(&run);
    let out = |call: &str| ev.iter().find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == call).unwrap()["data"]["output"].as_str().unwrap().to_string();
    assert!(out("call_0_0").contains("NO-DNS") && out("call_0_0").contains("NO-TCP"), "{}", out("call_0_0"));
    assert!(out("call_1_0").contains("exit_code: 0"), "offline test workflow must still work: {}", out("call_1_0"));
    env.wait_event(&run, "network restore", 30, |e| e["type"] == "network_restored");
    assert_eq!(dns(&env), "DNS-OK", "egress restored after the run");
    // Opt-in: full network.
    let run2 = env.ok(&["agent", "start", &orb, "--goal", "check", "--model", "scripted/net", "--verify", "bun test", "--network", "full", "--max-turns", "1"]).trim().to_string();
    env.wait_state(&run2, &["Failed", "Completed"], 60);
    let out2 = env.events(&run2).into_iter().find(|e| e["type"] == "tool_result").unwrap()["data"]["output"].as_str().unwrap().to_string();
    assert!(out2.contains("DNS-OK"), "{out2}");
    matrix("agent: default restricted network | PASS | sandbox had no DNS and no outbound TCP during the run; offline `bun test` passed; egress restored afterwards; --network full opts out");
    env.kill_agentd();
}

// ---------------------------------------------------------------------------
// Spike 002C.1 acceptance: historical reasoning ("why did we do this?").

#[test]
fn historical_reasoning_cites_real_evidence_and_refuses_to_fabrication() {
    let _g = serial();
    // The agent investigates history, then answers. Its answer depends on what
    // the retrieval tools actually returned (empty => "no recorded reason").
    let script: Script = Arc::new(|turn, req| {
        let out = last_tool_output(req);
        let call = |n: &str, a: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, n, a)] });
        match turn {
            0 if req["messages"].as_array().unwrap().iter().any(|m| m["content"].as_str().unwrap_or("").contains("parseAmount")) =>
                call("find_related_changes", json!({ "target": "src/math.ts" })),
            0 => call("find_related_changes", json!({ "target": "src/ghost.ts" })),
            1 => {
                let v: Value = serde_json::from_str(&out).unwrap_or(json!({}));
                if v["commits"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                    // Nothing found: do not call more tools, answer honestly.
                    json!({ "role": "assistant", "content": "No recorded reason: there is no thread, commit, or decision about that in ImOrb's history." })
                } else {
                    call("get_decision_history", json!({ "query": "parseAmount" }))
                }
            }
            2 => {
                let v: Value = serde_json::from_str(&out).unwrap_or(json!({}));
                let d = &v["decisions"][0];
                json!({ "role": "assistant", "content": format!("parseAmount rejects negatives because: {}. Evidence: decision {} and {:?}.",
                    d["rationale"].as_str().unwrap_or(""), d["id"].as_str().unwrap_or(""), d["evidence"]) })
            }
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    });
    let (port, _served) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("hist");
    // A real commit in the orb with a specific, explainable behaviour.
    env.exec(&orb, "printf '\nexport function parseAmount(s){const n=Number(s); if(n<0) throw new Error(\"negative\"); return n;}\n' >> src/math.ts && git add -A && git -c user.email=a@a -c user.name=a commit -q -m 'Add parseAmount: reject negatives to prevent ledger underflow (issue #42)'");
    let sha = env.exec(&orb, "git rev-parse HEAD").trim().to_string();
    // Record the history: thread, commits, decision, external issue link.
    env.thread_ok(&["ingest-git", "--orb-name", &orb, "--thread", "t-ledger", "--max", "5"]);
    env.thread_ok(&["decision", "--thread", "t-ledger", "--summary", "parseAmount rejects negative inputs",
        "--rationale", "A negative amount caused a ledger underflow incident; rejecting negatives at parse time prevents recurrence.",
        "--evidence", &format!("[{{\"kind\":\"commit\",\"ref\":\"{sha}\"}},{{\"kind\":\"issue\",\"ref\":\"#42\"}}]")]);
    env.thread_ok(&["link", "--kind", "github_issue", "--id", "owner/repo#42", "--thread", "t-ledger",
        "--title", "Ledger underflow on negative amount", "--body", "Negative amounts caused an underflow in the ledger."]);

    // Retrieval works directly (CLI "why").
    let why: Value = serde_json::from_str(&env.thread_ok(&["why", "src/math.ts"])).unwrap();
    assert!(why["commits"].as_array().unwrap().iter().any(|c| c["commit_sha"].as_str().unwrap().starts_with(&sha[..12])), "{why}");
    assert_eq!(why["decisions"][0]["summary"], "parseAmount rejects negative inputs");
    // Search finds the commit by content.
    let found: Value = serde_json::from_str(&env.thread_ok(&["search", "parseAmount ledger underflow"])).unwrap();
    assert!(found.as_array().unwrap().iter().any(|r| r["provenance"]["commit_sha"].as_str().map(|s| s.starts_with(&sha[..12])).unwrap_or(false)), "{found}");

    env.start_agentd(&[]);
    // Positive: the agent explains with cited evidence.
    let run = env.ok(&["agent", "start", &orb, "--model", "scripted/history", "--verify", "true",
        "--goal", "Why does parseAmount reject negative inputs? Use the history tools and cite real evidence."]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(s["state"], "Completed", "{s}
{}", env.diag(&run));
    let ev = env.events(&run);
    let out = |call: &str| ev.iter().find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == call).unwrap()["data"]["output"].as_str().unwrap().to_string();
    assert!(out("call_0_0").contains(&sha[..12]) && out("call_0_0").contains("parseAmount"), "find_related_changes must return the real commit: {}", out("call_0_0"));
    assert!(out("call_1_0").contains("underflow"), "get_decision_history must return the real rationale: {}", out("call_1_0"));
    let answer = ev.iter().find(|e| e["type"] == "final_message").unwrap()["data"]["content"].as_str().unwrap().to_string();
    assert!(answer.contains("underflow") && answer.contains("dec-"), "answer must cite the decision: {answer}");

    // Negative: no history -> the agent says so, having invented nothing.
    let run2 = env.ok(&["agent", "start", &orb, "--model", "scripted/history", "--verify", "true",
        "--goal", "Why does the ghost subsystem exist?"]).trim().to_string();
    let s2 = env.wait_state(&run2, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(s2["state"], "Completed", "{s2}");
    let ev2 = env.events(&run2);
    let find2 = ev2.iter().find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == "call_0_0").unwrap()["data"]["output"].as_str().unwrap().to_string();
    let v: Value = serde_json::from_str(&find2).unwrap();
    assert!(v["commits"].as_array().unwrap().is_empty() && v["decisions"].as_array().unwrap().is_empty(), "retrieval must return nothing to invent from: {find2}");
    let answer2 = ev2.iter().find(|e| e["type"] == "final_message").unwrap()["data"]["content"].as_str().unwrap().to_string();
    assert!(answer2.to_lowercase().contains("no recorded reason"), "{answer2}");
    assert!(!answer2.contains("dec-"), "must not cite a fabricated decision: {answer2}");

    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/thread-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("why.json"), serde_json::to_string_pretty(&why).unwrap()).unwrap();
    std::fs::write(out_dir.join("positive-trace.txt"), env.ok(&["agent", "watch", &run])).unwrap();
    std::fs::write(out_dir.join("negative-trace.txt"), env.ok(&["agent", "watch", &run2])).unwrap();
    matrix(&format!("historical reasoning: \"why does parseAmount reject negatives?\" | PASS | find_related_changes returned commit {} + thread t-ledger; get_decision_history returned the underflow rationale; answer cited decision; negative query returned empty retrieval and a \"no recorded reason\" answer with no fabricated citation", &sha[..12]));
    env.kill_agentd();
    kill_loops(&env);
}

// ---------------------------------------------------------------------------
// Spike 002C.2 acceptance: malleable orb — install a dep (scoped egress),
// build an app, run a service, preview it through an authenticated portal,
// and prove the base snapshot is not contaminated.

const APP_TS: &str = r#"import ms from "ms";
const port = Number(process.env.PORT);
Bun.serve({ port, hostname: "0.0.0.0", fetch(req) {
  const u = new URL(req.url);
  if (u.pathname === "/healthz") return new Response("ok");
  return new Response(`<!doctype html><title>Dashboard</title><h1>Spending dashboard</h1><p>window: ${ms(86400000)}</p>`, { headers: { "content-type": "text/html" } });
}});
"#;

fn portal_get(port: u16, host: &str, path: &str, token: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let code = out.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (code, out)
}

#[test]
fn malleable_orb_installs_builds_serves_and_previews_without_contaminating_base() {
    let _g = serial();
    const PORT: u16 = 4310;
    let script: Script = Arc::new(|turn, req| {
        let out = last_tool_output(req);
        let call = |n: &str, a: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, n, a)] });
        match turn {
            0 => call("execute_command", json!({ "command": "set -o pipefail; bun add ms@2.1.3 2>&1 | tail -5", "timeout_secs": 120 })),
            1 => {
                assert!(out.contains("exit_code: 0"), "bun add should succeed via the egress proxy: {out}");
                // While the run is restricted, a non-allowlisted host must be unreachable.
                call("execute_command", json!({ "command": "curl -s -o /dev/null -w 'code=%{http_code}' --max-time 8 https://example.com; echo \" exit=$?\"" }))
            }
            2 => {
                assert!(!out.contains("code=200"), "non-allowlisted egress must be blocked during the run: {out}");
                call("edit_file", json!({ "path": "app.ts", "old_str": "", "new_str": APP_TS }))
            }
            3 => call("register_service", json!({ "name": "dash", "command": "bun run app.ts", "port": PORT, "health": "/healthz" })),
            4 => {
                assert!(out.contains("\"healthy\": true"), "service must be healthy: {out}");
                json!({ "role": "assistant", "content": "Installed ms, wrote app.ts, and registered the dash service; preview is live." })
            }
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    });
    let (mport, _served) = start_model(script);
    let mut env = Env::new(mport);
    let orb = env.create_orb("mally");

    let mut egress = KillOnDrop(env.cmd(&["egress", "serve"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap());
    let portal_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut portal = KillOnDrop(env.cmd(&["serve", "--bind", &format!("127.0.0.1:{portal_port}")]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap());
    std::thread::sleep(Duration::from_millis(800));
    for (what, d) in [("egress proxy", &mut egress), ("portal", &mut portal)] {
        if let Some(st) = d.0.try_wait().unwrap() {
            let mut err = String::new();
            let _ = std::io::Read::read_to_string(d.0.stderr.as_mut().unwrap(), &mut err);
            panic!("{what} exited ({st}): {err}");
        }
    }

    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--model", "scripted/mally", "--verify", "test -f app.ts",
        "--goal", "Build a small spending dashboard web app (install 'ms', write app.ts, run it as a service), and give me a preview URL.",
        "--allow-egress", "registry.npmjs.org", "--max-turns", "12", "--deadline-secs", "600"]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 240);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));

    assert_eq!(env.exec(&orb, "test -d node_modules/ms && echo yes || echo no").trim(), "yes", "ms not installed in the orb");
    assert!(!std::path::Path::new("node_modules/ms").exists(), "dependency leaked onto the control host");

    let log: Value = serde_json::from_str(&env.ok(&["egress", "log", "--orb-name", &orb])).unwrap();
    assert!(log.as_array().unwrap().iter().any(|e| e["decision"] == "allow" && e["host"].as_str().unwrap().ends_with("npmjs.org")), "egress audit missing npm allow: {log}");
    let log2: Value = serde_json::from_str(&env.ok(&["egress", "log", "--orb-name", &orb])).unwrap();
    assert!(log2.as_array().unwrap().iter().any(|e| e["decision"] == "deny" && e["host"] == "example.com"), "deny not audited: {log2}");

    let token = env.ok(&["portal-url", &orb, "dash"]).lines().next().unwrap().split("orb_token=").nth(1).unwrap().trim().to_string();
    let host = format!("dash--{orb}.localhost");
    assert_eq!(portal_get(portal_port, &host, "/", "wrong-token").0, 401);
    let (code, body) = portal_get(portal_port, &host, "/", &token);
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("Spending dashboard"), "portal did not serve the app: {body}");
    assert!(env.ok(&["portal-open", "--orb-name", &orb, "dash"]).contains("dash--"));

    // The service survives an orb stop: a portal request wakes the orb and
    // reconcile restarts the desired-Running service.
    env.ok(&["stop", &orb]);
    let list: Value = serde_json::from_str(&env.ok(&["list", "--json"])).unwrap();
    assert!(list.to_string().contains("Stopped"), "orb not stopped: {list}");
    let (code, body2) = portal_get(portal_port, &host, "/", &token);
    assert_eq!(code, 200, "service not restarted after wake: {body2}");
    assert!(body2.contains("Spending dashboard"));

    let orb2 = env.create_orb("mally");
    assert_eq!(env.exec(&orb2, "test -d node_modules/ms && echo yes || echo no").trim(), "no", "task-specific install leaked into the base snapshot");
    assert_eq!(env.exec(&orb2, "test -f app.ts && echo yes || echo no").trim(), "no");
    assert!(!env.ok(&["service", "list", "--orb-name", &orb2]).contains("dash"), "service leaked to the new orb");

    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/malleable-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("preview.html"), &body).unwrap();
    std::fs::write(out_dir.join("egress-log.json"), serde_json::to_string_pretty(&log2).unwrap()).unwrap();
    std::fs::write(out_dir.join("trace.txt"), env.ok(&["agent", "watch", &run])).unwrap();
    matrix("malleable orb: agent installed ms via scoped egress (npm allowed, example.com denied+audited), wrote app.ts, registered the dash service (healthy), served it through the authenticated portal (200, token-gated); a second orb from the same snapshot had no ms/app.ts/service | PASS");

    env.kill_agentd();
    kill_loops(&env);
}

/// Child process killed when the test ends, pass or panic.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
