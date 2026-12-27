//! Spike 002 acceptance: autonomous coding agent on real orbs.
//!
//! The model is a *scripted* OpenRouter-compatible server (no API key here):
//! it returns a fixed sequence of tool calls, keyed by turn. Everything else is
//! real: the Rust gateway and journal, the Bun agent loop, the sandboxed orb,
//! the worker executing tools, Docker, git, the independent verifier.
mod common;
use common::{matrix, require_docker, serial};
use serde_json::{Value, json};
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
    /// (turn, canonical request JSON sha, prompt tokens, completion tokens, cost) per answered request.
    calls: Arc<Mutex<Vec<(usize, String, i64, i64, f64)>>>,
    /// Authorization header of every chat request ("" if absent).
    auth: Arc<Mutex<Vec<String>>>,
    workspaces: Arc<Mutex<Vec<String>>>,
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
                let mut workspace = String::new();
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
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("anthropic-workspace-id")
                    {
                        workspace = value.trim().to_string();
                    }
                    if line == "\r\n" {
                        break;
                    }
                }
                if first.starts_with("GET") && first.contains("/key ") {
                    let b = r#"{"data":{"label":"local fixture"}}"#;
                    let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
                    return;
                }
                if first.starts_with("GET") && first.contains("/models") {
                    let ids = [
                        "scripted/acceptance",
                        "scripted/effects",
                        "scripted/creds",
                        "scripted/lost",
                        "scripted/net",
                        "scripted/reviewer",
                        "scripted/recover-reviewer",
                        "m",
                        "rehearsal",
                    ];
                    let data: Vec<Value> = ids.iter().map(|id| json!({ "id": id, "pricing": { "prompt": P_IN.to_string(), "completion": P_OUT.to_string() } })).collect();
                    let b = json!({ "data": data }).to_string();
                    let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
                    return;
                }
                served.auth.lock().unwrap().push(auth);
                served.workspaces.lock().unwrap().push(workspace);
                let mut body = vec![0u8; len];
                r.read_exact(&mut body).unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                // Strict OpenAI-compatible endpoints (including Groq) reject
                // OpenRouter's deprecated top-level usage.include extension.
                if req.get("usage").is_some() {
                    let b =
                        json!({"error":{"message":"property 'usage' is unsupported"}}).to_string();
                    let _ = c.write_all(format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
                    return;
                }
                let turn = req["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| m["role"] == "assistant")
                    .count();
                let mut message = script(turn, &req);
                // A scripted provider can return malformed/missing usage without
                // changing the independent accounting of what it received.
                let usage_override = message
                    .as_object_mut()
                    .and_then(|m| m.remove("_test_usage"));
                let pt = (body.len() / 4) as i64;
                let ct = 40 + turn as i64;
                let cost = pt as f64 * P_IN + ct as f64 * P_OUT;
                let sha = orbd::util::sha256_hex(req.to_string().as_bytes());
                served.calls.lock().unwrap().push((turn, sha, pt, ct, cost));
                let mut resp = json!({
                    "id": format!("gen-{turn}"), "model": req["model"], "object": "chat.completion",
                    "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": pt, "completion_tokens": ct, "total_tokens": pt + ct, "cost": cost },
                });
                // Anthropic's OpenAI compatibility API reports tokens, not USD.
                if req["model"] == "anthropic/compat" {
                    resp["usage"].as_object_mut().unwrap().remove("cost");
                }
                if let Some(usage) = usage_override {
                    resp["usage"] = usage;
                }
                let b = resp.to_string();
                let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
            });
        }
    });
    (port, served)
}

fn last_tool_output(req: &Value) -> String {
    req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .to_string()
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
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut b)
        .unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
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
        assert!(
            Command::new("cp")
                .arg("-a")
                .arg(&fixture)
                .arg(&work)
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(work.join("nonce.txt"), rnd()).unwrap();
        tweak(&work);
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["add", "-A"]);
        git(
            &work,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "mathlib",
            ],
        );
        let origin = dir.join("origin.git");
        assert!(
            Command::new("git")
                .args(["clone", "-q", "--bare"])
                .arg(&work)
                .arg(&origin)
                .status()
                .unwrap()
                .success()
        );
        // Count every push the remote receives.
        let hook = origin.join("hooks/post-receive");
        std::fs::write(&hook, "#!/bin/sh\nwhile read old new ref; do echo \"$new $ref\" >> \"$GIT_DIR/push.log\"; done\n").unwrap();
        Command::new("chmod").arg("+x").arg(&hook).status().unwrap();
        Env {
            home: dir.join("home"),
            origin,
            dir,
            orbs: vec![],
            agentd: None,
            model_port,
            agentd_logs: 0,
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_orbd"));
        c.arg("host").args(args).env("ORBD_HOME", &self.home);
        if self.model_port != 0 {
            c.env(
                "ORBD_MODEL_BASE_URL",
                format!("http://127.0.0.1:{}/v1", self.model_port),
            )
            .env_remove("OPENROUTER_API_KEY");
        }
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    fn thread_ok(&self, args: &[&str]) -> String {
        let o = Command::new(env!("CARGO_BIN_EXE_orbd"))
            .arg("thread")
            .args(args)
            .env("ORBD_HOME", &self.home)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "orbd thread {args:?}:\n{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(
            o.status.success(),
            "orbd host {args:?}:\n{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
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
        let log = std::fs::File::create(self.dir.join(format!("agentd-{}.log", self.agentd_logs)))
            .unwrap();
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
        // A beginner task starts its daemon from the workbench, not this harness.
        // Check both process identity and the exact test home before stopping it.
        let owner: Value = std::fs::read(self.home.join("workbench-agentd.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        if let (Some(pid), Some(start)) = (owner["pid"].as_i64(), owner["start"].as_u64()) {
            let expected = format!("ORBD_HOME={}", self.home.display());
            let environment = common::pid_environ(pid as i32);
            if orbd::procs::is_same_process(pid as i32, start)
                && environment
                    .split(|b| *b == 0)
                    .any(|v| v == expected.as_bytes())
            {
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                }
                for _ in 0..100 {
                    if !orbd::procs::flock_held(&self.home.join("agentd.lock")).unwrap_or(false) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn agentd_log(&self, n: usize) -> String {
        std::fs::read_to_string(self.dir.join(format!("agentd-{n}.log"))).unwrap_or_default()
    }

    fn status(&self, run: &str) -> Value {
        serde_json::from_str(&self.ok(&["agent", "status", run])).unwrap()
    }

    fn events(&self, run: &str) -> Vec<Value> {
        self.ok(&["agent", "watch", run, "--json"])
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn wait_state(&self, run: &str, states: &[&str], secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let s = self.status(run);
            if states.contains(&s["state"].as_str().unwrap()) {
                return s;
            }
            assert!(
                Instant::now() < until,
                "run {run} stuck in {} (wanted {states:?})\n{}\n{}",
                s["state"],
                self.ok(&["agent", "watch", run]),
                self.diag(run)
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn wait_event(&self, run: &str, what: &str, secs: u64, pred: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(e) = self.events(run).into_iter().find(|e| pred(e)) {
                return e;
            }
            assert!(
                Instant::now() < until,
                "timed out waiting for {what}\n{}\n{}",
                self.ok(&["agent", "watch", run]),
                self.diag(run)
            );
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn diag(&self, run: &str) -> String {
        let mut s =
            std::fs::read_to_string(self.home.join("workbench-agentd.log")).unwrap_or_default();
        for i in 1..=self.agentd_logs {
            s += &format!("--- agentd-{i}.log\n{}", self.agentd_log(i));
        }
        s += &format!(
            "--- loop.log\n{}",
            std::fs::read_to_string(self.home.join("agent").join(run).join("loop.log"))
                .unwrap_or_default()
        );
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
        if std::env::var("ORBD_KEEP_E2E").is_err() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn kill_loops(env: &Env) {
    // Loop / engine processes are sessions of their own; kill any for this home
    // (matched by their environment, never by command line alone).
    let o = Command::new("pgrep")
        .args([
            "-f",
            "agent-loop.ts|engine-driver.ts|engine-broker.ts|claude",
        ])
        .output()
        .unwrap();
    for pid in String::from_utf8_lossy(&o.stdout).lines() {
        let Ok(pid_num) = pid.trim().parse::<i32>() else {
            continue;
        };
        let environ = common::pid_environ(pid_num);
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
            3 => call(
                "edit_file",
                json!({ "path": "src/math.ts", "old_str": "}\n", "new_str": format!("}}\n{CLAMP_BUGGY}") }),
            ),
            4 => {
                assert!(
                    out.contains("matches 2 times"),
                    "expected non-unique match error, got {out}"
                );
                call(
                    "edit_file",
                    json!({ "path": "src/math.ts", "old_str": "  return a - b;\n}\n", "new_str": format!("  return a - b;\n}}{CLAMP_BUGGY}") }),
                )
            }
            5 => call(
                "edit_file",
                json!({ "path": "test/clamp.test.ts", "old_str": "", "new_str": CLAMP_TESTS }),
            ),
            6 => call("execute_command", json!({ "command": "bun test" })),
            7 => {
                assert!(
                    out.contains("exit_code: 1"),
                    "tests should fail on the buggy clamp: {out}"
                );
                call(
                    "edit_file",
                    json!({ "path": "src/math.ts", "old_str": "return Math.max(max, Math.min(min, value));", "new_str": "return Math.min(max, Math.max(min, value));" }),
                )
            }
            // Long enough to kill the supervisors while it runs.
            8 => call(
                "execute_command",
                json!({ "command": "sleep 6 && bun test" }),
            ),
            9 => {
                assert!(
                    out.contains("exit_code: 0"),
                    "tests should pass after the fix: {out}"
                );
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
    let orb = format!("beginner-{}", rnd());
    env.orbs.push(orb.clone());
    // No pre-initialized host, copied token, pre-created orb or separately started
    // daemon: exercise the exact beginner setup/client APIs before the same task.
    let mut child = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["app", "--no-open", "--bind", "127.0.0.1:0"])
        .env("ORBD_HOME", &env.home)
        .env("ORBD_MODEL_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let base = line.trim().split("http://").nth(1).unwrap();
    let mut workbench = common::Sup {
        child,
        log: env.dir.join("unused.log"),
    };
    let request = json!({"action":"start","orb":orb,"goal":GOAL,"model":"scripted/acceptance","verify":"bun test","protect":["test/math.test.ts"],"require":["src/","test/"],"max_usd":1.0,"spend_confirmed":true});
    let output=Command::new("bun").args(["-e",r#"
        const {ImOrbClient}=await import(process.env.CLIENT_PATH);
        const c=new ImOrbClient(process.env.BASE,'');
        const {token}=await c.connectCode(await Bun.file(process.env.HOME_PATH+'/workbench.connect').text());
        c.token=token;
        const provider={provider:'openrouter',key:'fixture-not-a-real-key'};
        const {models}=await c.setup('models',provider);
        if(!models.some(m=>m.id==='scripted/acceptance'))throw Error('model unavailable');
        await c.setup('provider',{...provider,model:'scripted/acceptance'});
        const workspace={action:'create_workspace',name:process.env.ORB_NAME,source:process.env.SOURCE,setup_confirmed:true};
        const job=await c.command(workspace,'acceptance-workspace');
        if((await c.command(workspace,'acceptance-workspace')).job!==job.job)throw Error('duplicate setup');
        const until=Date.now()+180000;
        for(;;){
          const state=(await c.options()).setup.jobs.find(j=>j.id===job.job);
          if(state?.state==='Completed')break;
          if(['Failed','Interrupted'].includes(state?.state)||Date.now()>until)throw Error('workspace setup: '+JSON.stringify(state));
          await Bun.sleep(200);
        }
        const command=JSON.parse(process.env.REQUEST);
        try{await c.command({...command,model:'scripted/reviewer'},'wrong-model');throw Error('wrong model accepted')}
        catch(e){if(e.status!==409)throw e;}
        try{await c.command({...command,spend_confirmed:false},'unconfirmed');throw Error('unconfirmed spending accepted')}
        catch(e){if(e.status!==409)throw e;}
        const first=await c.command(command,'acceptance-start');
        const replay=await c.command(command,'acceptance-start');
        if(first.run!==replay.run)throw Error('duplicate paid run');
        console.log(first.run);
    "#]).env("BASE",format!("http://{base}")).env("HOME_PATH",&env.home).env("ORB_NAME",&orb).env("SOURCE",env.dir.join("work"))
        .env("CLIENT_PATH",Path::new(env!("CARGO_MANIFEST_DIR")).join("src/workbench/client.js")).env("REQUEST",request.to_string()).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = String::from_utf8(output.stdout).unwrap().trim().to_string();
    let state_dir = env.orb_state_dir(&orb);
    let worker_before: String = rusqlite::Connection::open(state_dir.join("orb.db"))
        .unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        env.exec(&orb, "git remote get-url origin")
            .contains("/work"),
        "local source remains the orb origin"
    );
    assert!(
        env.home.join("workbench-agentd.json").exists(),
        "supervisor started automatically"
    );
    workbench.sigkill();

    // Kill both supervisors while `sleep 6 && bun test` runs inside the orb.
    let running = env.wait_event(&run, "the long test command to be dispatched", 120, |e| {
        e["type"] == "tool_dispatched" && e["data"]["call_id"] == "call_8_0"
    });
    let orb_task = running["data"]["orb_task_id"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    env.kill_agentd();
    env.exec(&orb, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    let messages_at_kill: i64 = env
        .db()
        .query_row(
            "SELECT count(*) FROM agent_messages WHERE run_id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));

    // Restore supervision.
    env.start_agentd(&[]);
    let done = env.wait_state(&run, &["Completed", "Failed", "Paused"], 240);
    assert_eq!(done["state"], "Completed", "{done}\n{}", env.diag(&run));

    // --- no duplicate effects: every tool call ran exactly once in the sandbox
    let ledger = std::fs::read_to_string(state_dir.join("spool/ledger/executions.log")).unwrap();
    let execs = |tid: i64| {
        ledger
            .lines()
            .filter(|l| l.split_whitespace().next() == Some(&tid.to_string()))
            .count()
    };
    assert_eq!(
        execs(orb_task),
        1,
        "the command running during the kill was executed {} times",
        execs(orb_task)
    );
    let db = env.db();
    let mut st = db.prepare("SELECT call_id, orb_task_id, state, attempt FROM agent_tool_calls WHERE run_id = ?1 ORDER BY turn").unwrap();
    let calls: Vec<(String, Option<i64>, String, i64)> = st
        .query_map([&run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(|x| x.unwrap())
        .collect();
    assert_eq!(calls.len(), 9, "{calls:?}");
    for (call, tid, state, attempt) in &calls {
        assert_eq!(state, "Completed", "{call}");
        assert_eq!(*attempt, 1, "{call} was retried");
        if let Some(t) = tid {
            assert_eq!(
                execs(*t),
                1,
                "{call} (orb task {t}) executed more than once"
            );
        }
    }
    // --- the scripted provider answered each turn exactly once; accounting matches it
    let served_calls = served.calls.lock().unwrap().clone();
    let turns: Vec<usize> = served_calls.iter().map(|c| c.0).collect();
    assert_eq!(
        turns,
        (0..=9).collect::<Vec<_>>(),
        "model calls were duplicated or skipped"
    );
    let (pt, ct, cost) = served_calls
        .iter()
        .fold((0i64, 0i64, 0f64), |a, c| (a.0 + c.2, a.1 + c.3, a.2 + c.4));
    let usage = &done["usage"];
    assert_eq!(usage["turns"], 10);
    assert_eq!(usage["prompt_tokens"].as_i64().unwrap(), pt);
    assert_eq!(usage["completion_tokens"].as_i64().unwrap(), ct);
    assert!(
        (usage["cost_usd"].as_f64().unwrap() - cost).abs() < 1e-9,
        "cost {} != provider {cost}",
        usage["cost_usd"]
    );
    assert_eq!(usage["lost_model_calls"], 0);
    // --- conversation survived: everything before the kill is still there, in order
    let msgs: i64 = db
        .query_row(
            "SELECT count(*) FROM agent_messages WHERE run_id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        msgs > messages_at_kill && msgs == 1 + 10 + 9,
        "messages: {msgs} (at kill {messages_at_kill})"
    );
    // --- the worker kept its identity and workspace
    let worker_after: String = rusqlite::Connection::open(state_dir.join("orb.db"))
        .unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(worker_before, worker_after, "worker identity changed");
    assert!(
        env.exec(&orb, "cat src/math.ts")
            .contains("Math.min(max, Math.max(min, value))")
    );
    // --- independent verification passed in a fresh sandbox, with evidence
    let v: (i64, i64, i64, String, String) = db.query_row(
        "SELECT passed, in_orb_exit, independent_exit, criteria, image FROM agent_verifications WHERE run_id = ?1 ORDER BY seq DESC", [&run],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap();
    assert_eq!((v.0, v.1, v.2), (1, 0, 0), "criteria: {}", v.3);
    assert!(
        v.4.starts_with("orbd-snapshot:"),
        "independent check should use the prepared snapshot, used {}",
        v.4
    );
    // The fresh sandbox ran the *modified* code: the snapshot alone has 2 tests
    // and no clamp; the independent run must have executed the agent's 3 new ones.
    let ind_log: String = db
        .query_row(
            "SELECT independent_log FROM agent_verifications WHERE run_id = ?1 ORDER BY seq DESC",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        ind_log.contains("(pass) clamp inside range")
            && ind_log.contains("(pass) clamp rejects inverted range"),
        "{ind_log}"
    );
    assert!(
        ind_log.contains(" 5 pass") && ind_log.contains(" 0 fail"),
        "{ind_log}"
    );
    let snap_tests = Command::new("docker")
        .args([
            "run",
            "--rm",
            "--network",
            "none",
            &v.4,
            "bash",
            "-c",
            "cd /workspace/project && bun test 2>&1 | tail -4",
        ])
        .output()
        .unwrap();
    let snap_out = String::from_utf8_lossy(&snap_tests.stdout);
    assert!(
        snap_out.contains(" 2 pass") && !snap_out.contains("clamp"),
        "control: the unmodified snapshot runs only the original tests: {snap_out}"
    );
    let receipt_path = env
        .ok(&["agent", "receipt", &run])
        .lines()
        .next()
        .unwrap()
        .to_string();
    let receipt: Value = serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["state"], "Completed");
    assert_eq!(
        receipt["sandbox"]["worker_identity"].as_str().unwrap(),
        worker_before
    );
    assert_eq!(receipt["tool_calls"].as_array().unwrap().len(), 9);
    let diff = std::fs::read_to_string(receipt["diff"]["path"].as_str().unwrap()).unwrap();
    assert!(
        diff.contains("+export function clamp") && diff.contains("test/clamp.test.ts"),
        "{diff}"
    );
    let files: Vec<String> = serde_json::from_str::<Vec<Value>>(&v.3)
        .map(|_| vec![])
        .unwrap_or_default();
    let _ = files;
    // --- the event stream shows the whole story (egress is restored on the next reconcile pass)
    env.wait_event(&run, "network restore", 30, |e| {
        e["type"] == "network_restored"
    });
    let ev = env.events(&run);
    let types: Vec<&str> = ev.iter().map(|e| e["type"].as_str().unwrap()).collect();
    for t in [
        "network_restricted",
        "network_restored",
        "run_started",
        "model_request",
        "model_response",
        "tool_call",
        "tool_dispatched",
        "tool_result",
        "diff",
        "test_result",
        "supervisor_attached",
        "final_message",
        "verification_started",
        "verification",
        "run_completed",
    ] {
        assert!(types.contains(&t), "missing event {t}: {types:?}");
    }
    let tests: Vec<&Value> = ev.iter().filter(|e| e["type"] == "test_result").collect();
    assert_eq!(
        tests.first().unwrap()["data"]["exit_code"],
        1,
        "first agent test run fails"
    );
    assert!(
        tests.iter().any(
            |e| e["data"]["phase"] == "verification_independent" && e["data"]["exit_code"] == 0
        )
    );
    assert!(
        ev.iter().any(|e| e["type"] == "tool_result"
            && e["data"]["is_error"] == true
            && e["data"]["output"]
                .as_str()
                .unwrap()
                .contains("matches 2 times")),
        "non-unique edit should be rejected"
    );
    // Persist the human-readable trace as evidence.
    let trace = env.ok(&["agent", "watch", &run]);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/agent-acceptance-trace.txt");
    std::fs::write(
        &out,
        format!(
            "{trace}\n--- receipt {receipt_path}\n{}\n--- final diff\n{diff}",
            serde_json::to_string_pretty(&receipt).unwrap()
        ),
    )
    .unwrap();

    matrix(&format!(
        "agent acceptance: agentd SIGKILL + in-orb supervisor SIGKILL during `sleep 6 && bun test` | PASS | {} turns, {} tool calls each executed once, cost ${:.6} == provider, same worker {}, independent verification passed",
        usage["turns"],
        calls.len(),
        cost,
        worker_before
    ));
    env.kill_agentd();
    kill_loops(&env);
}

// ---------------------------------------------------------------------------

fn wait_exit(child: &mut Option<Child>, secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if let Some(c) = child.as_mut()
            && c.try_wait().unwrap().is_some()
        {
            child.take();
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn approval_for(env: &Env, run: &str, call: &str) -> String {
    let e = env.wait_event(run, &format!("approval for {call}"), 60, |e| {
        e["type"] == "approval_requested" && e["data"]["call_id"] == call
    });
    e["data"]["approval_id"].as_str().unwrap().to_string()
}

#[test]
fn agent_effects_need_approval_and_happen_exactly_once() {
    let _g = serial();
    let script: Script = Arc::new(|turn, _req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        let cmd = |c: &str| call("execute_command", json!({ "command": c }));
        match turn {
            0 => call(
                "edit_file",
                json!({ "path": "NOTES.md", "old_str": "", "new_str": "# Notes\nclamp is next.\n" }),
            ),
            1 => cmd(
                "git checkout -qb agent/notes && git add -A && git -c user.email=agent@orbd -c user.name=orbd-agent commit -qm 'Add notes'",
            ),
            2 => cmd("git push origin HEAD:agent/notes"),
            3 => cmd("git push origin HEAD:main"),
            4 => cmd("git status && git push origin HEAD:agent/sneaky"),
            5 => cmd(
                "orb-effect payment '{\"amount\": 5, \"currency\": \"USD\", \"to\": \"acct_42\"}'",
            ),
            6 => cmd("rm -rf build"),
            _ => {
                json!({ "role": "assistant", "content": "Notes committed and pushed; payment sent." })
            }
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
    Command::new("chmod")
        .arg("+x")
        .arg(&pay)
        .arg(&status)
        .status()
        .unwrap();
    let orb = env.create_orb("fx");
    std::fs::write(
        env.home.join("connectors.toml"),
        format!(
            "[connectors.payment]\ncommand = \"{}\"\nstatus = \"{}\"\n",
            pay.display(),
            status.display()
        ),
    )
    .unwrap();

    env.start_agentd(&[("ORBD_CRASH_AT", "effect.after_execute")]);
    let origin = format!("file://{}", env.origin.display());
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "Write NOTES.md, commit it, push it for review, then pay invoice 42.",
            "--model",
            "scripted/effects",
            "--verify",
            "test -f NOTES.md",
            "--push-remote",
            &origin,
        ])
        .trim()
        .to_string();

    // Push: approve, crash right after the push, restart; it must not push again.
    let apr = approval_for(&env, &run, "call_2_0");
    assert_eq!(env.status(&run)["state"], "AwaitingApproval");
    let pending = env.ok(&["agent", "approvals"]);
    assert!(
        pending.contains(&apr) && pending.contains("git_push"),
        "{pending}"
    );
    env.ok(&["agent", "approve", &apr]);
    assert!(
        wait_exit(&mut env.agentd, 60),
        "agentd should crash after the push"
    );
    assert!(
        env.agentd_log(1)
            .contains("ORBD_CRASH_INJECTED effect.after_execute")
    );
    let push_log = env.origin.join("push.log");
    let pushes = || {
        std::fs::read_to_string(&push_log)
            .unwrap_or_default()
            .lines()
            .count()
    };
    assert_eq!(pushes(), 1);

    // Payment: same crash point on the next supervisor.
    env.start_agentd(&[("ORBD_CRASH_AT", "effect.after_execute")]);
    let apr2 = approval_for(&env, &run, "call_5_0");
    env.ok(&["agent", "approve", &apr2]);
    assert!(
        wait_exit(&mut env.agentd, 60),
        "agentd should crash after the payment"
    );
    assert!(
        env.agentd_log(2)
            .contains("ORBD_CRASH_INJECTED effect.after_execute")
    );
    assert_eq!(
        std::fs::read_to_string(env.dir.join("ledger.log"))
            .unwrap()
            .lines()
            .count(),
        1,
        "charged before the crash"
    );

    // Destructive command: denied by the human.
    env.start_agentd(&[]);
    let apr3 = approval_for(&env, &run, "call_6_0");
    env.ok(&["agent", "deny", &apr3, "--reason", "not needed"]);
    let done = env.wait_state(&run, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(done["state"], "Completed", "{done}\n{}", env.diag(&run));

    // Exactly once, and only what was approved.
    assert_eq!(pushes(), 1, "push repeated after the crash");
    let sandbox_head = env
        .exec(&orb, "git rev-parse agent/notes")
        .trim()
        .to_string();
    assert_eq!(
        git(&env.origin, &["rev-parse", "refs/heads/agent/notes"]),
        sandbox_head
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&env.origin)
            .args(["rev-parse", "--verify", "-q", "refs/heads/agent/sneaky"])
            .output()
            .unwrap()
            .stdout
            .is_empty()
    );
    let main_before = git(&env.origin, &["rev-parse", "refs/heads/main"]);
    assert_ne!(main_before, sandbox_head, "main must not move");
    assert_eq!(
        std::fs::read_to_string(env.dir.join("pay-invocations.log"))
            .unwrap()
            .lines()
            .count(),
        1,
        "payment connector invoked more than once"
    );
    assert_eq!(
        std::fs::read_to_string(env.dir.join("ledger.log"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let db = env.db();
    let effects: Vec<(String, String, i64)> = db.prepare("SELECT kind, state, executions FROM agent_effects WHERE run_id = ?1 ORDER BY created_at").unwrap()
        .query_map([&run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|x| x.unwrap()).collect();
    assert_eq!(
        effects,
        vec![
            ("git_push".into(), "Done".into(), 1),
            ("payment".into(), "Done".into(), 1)
        ]
    );
    let ev = env.events(&run);
    let result = |call: &str| {
        ev.iter()
            .find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == call)
            .unwrap()["data"]
            .clone()
    };
    assert!(
        result("call_2_0")["output"]
            .as_str()
            .unwrap()
            .contains("not re-executed"),
        "{}",
        result("call_2_0")
    );
    assert!(
        result("call_3_0")["output"]
            .as_str()
            .unwrap()
            .contains("push denied by policy")
    );
    assert!(
        result("call_4_0")["output"]
            .as_str()
            .unwrap()
            .contains("standalone command")
    );
    assert!(
        result("call_5_0")["output"]
            .as_str()
            .unwrap()
            .contains("not re-executed")
    );
    assert!(
        result("call_6_0")["output"]
            .as_str()
            .unwrap()
            .contains("denied by a human reviewer: not needed")
    );
    let approvals: Vec<(String, String)> = db
        .prepare("SELECT kind, state FROM agent_approvals WHERE run_id = ?1 ORDER BY created_at")
        .unwrap()
        .query_map([&run], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|x| x.unwrap())
        .collect();
    assert_eq!(
        approvals,
        vec![
            ("git_push".into(), "Approved".into()),
            ("payment".into(), "Approved".into()),
            ("destructive_command".into(), "Denied".into())
        ]
    );
    matrix(
        "agent: git push approved, agentd crashes after pushing (effect.after_execute) | PASS | reconciled via ls-remote, pushed once, ref == sandbox commit",
    );
    matrix(
        "agent: payment approved, agentd crashes after charging | PASS | reconciled via connector status, connector invoked once",
    );
    matrix(
        "agent: push to main / chained push / destructive rm -rf | PASS | policy-denied / rejected as non-standalone / human-denied",
    );
    env.kill_agentd();
    kill_loops(&env);
}

#[test]
fn agent_budgets_permissions_and_fail_closed() {
    let _g = serial();
    // (a) budget: a model that never stops exploring.
    let looping: Script = Arc::new(
        |turn, _| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, "list_files", json!({}))] }),
    );
    let (port, served) = start_model(looping);
    let mut env = Env::new(port);
    let orb = env.create_orb("budget");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "explore",
            "--model",
            "m",
            "--verify",
            "true",
            "--max-turns",
            "3",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&run, &["Failed", "Completed"], 60);
    assert_eq!(s["state"], "Failed");
    assert!(
        s["reason"]
            .as_str()
            .unwrap()
            .contains("max model turns (3)"),
        "{s}"
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        3,
        "the gateway must refuse the 4th call before it reaches the provider"
    );
    let run2 = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "explore",
            "--model",
            "m",
            "--verify",
            "true",
            "--max-tool-calls",
            "2",
        ])
        .trim()
        .to_string();
    let s2 = env.wait_state(&run2, &["Failed"], 60);
    assert!(
        s2["reason"]
            .as_str()
            .unwrap()
            .contains("max tool calls (2)"),
        "{s2}"
    );
    let before = served.calls.lock().unwrap().len();
    let run3 = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "explore",
            "--model",
            "m",
            "--verify",
            "true",
            "--max-usd",
            "0.02",
        ])
        .trim()
        .to_string();
    let s3 = env.wait_state(&run3, &["Failed"], 60);
    assert!(
        s3["reason"].as_str().unwrap().contains("spend ceiling"),
        "{s3}"
    );
    let spent = s3["usage"]["cost_usd"].as_f64().unwrap();
    let provider: f64 = served.calls.lock().unwrap()[before..]
        .iter()
        .map(|c| c.4)
        .sum();
    assert!(
        spent > 0.0 && spent <= 0.02,
        "strict ceiling crossed: ${spent}"
    );
    assert!(
        (spent - provider).abs() < 1e-9,
        "accounted ${spent} != provider ${provider}"
    );
    matrix(&format!(
        "agent: max turns / max tool calls / strict $0.02 ceiling | PASS | Failed naming the budget; no call beyond the turn limit; spent ${spent:.5} <= $0.02 (calls shrunk/refused using provider prices)"
    ));
    env.kill_agentd();
    kill_loops(&env);
    drop(env);

    // (b) read-only permissions, and a final message that is not believed.
    let liar: Script = Arc::new(|turn, _| match turn {
        0 => {
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "edit_file", json!({ "path": "src/math.ts", "old_str": "a + b", "new_str": "a - b" }))] })
        }
        _ => json!({ "role": "assistant", "content": "All done, tests pass!" }),
    });
    let (port, _) = start_model(liar);
    let mut env = Env::new(port);
    let orb = env.create_orb("ro");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "add clamp",
            "--model",
            "m",
            "--verify",
            "bun test",
            "--permissions",
            "read-only",
            "--require",
            "src/",
            "--max-verifications",
            "2",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&run, &["Failed", "Completed"], 120);
    assert_eq!(s["state"], "Failed", "{s}");
    assert!(
        s["reason"]
            .as_str()
            .unwrap()
            .contains("verification attempts exhausted")
    );
    let ev = env.events(&run);
    assert!(ev.iter().any(|e| {
        e["type"] == "tool_result"
            && e["data"]["output"]
                .as_str()
                .unwrap_or("")
                .contains("permission denied")
    }));
    assert_eq!(
        ev.iter()
            .filter(|e| e["type"] == "verification" && e["data"]["passed"] == false)
            .count(),
        2,
        "claims of success were checked twice"
    );
    assert!(
        env.exec(&orb, "cat src/math.ts").contains("a + b"),
        "read-only run modified the workspace"
    );
    matrix(
        "agent: read-only run tries edit_file; model claims success with no change | PASS | permission denied; 2 failed independent verifications; run Failed (claim not believed)",
    );
    env.kill_agentd();
    kill_loops(&env);
    drop(env);

    // (c) ambiguous interrupted mutation: fail closed, operator resolves.
    let amb: Script = Arc::new(|turn, req| match turn {
        0 => {
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "execute_command", json!({ "command": "sleep 5 && echo shipped > out.txt" }))] })
        }
        1 => {
            assert!(
                last_tool_output(req).contains("operator marked"),
                "{}",
                last_tool_output(req)
            );
            assert!(
                req["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["content"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("Host resume freshness: unknown."))),
                "an interrupted call cannot establish a fresh workspace baseline"
            );
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(1, 0, "edit_file", json!({ "path": "out.txt", "old_str": "", "new_str": "shipped\n" }))] })
        }
        _ => json!({ "role": "assistant", "content": "Wrote out.txt." }),
    });
    let (port, served) = start_model(amb);
    let mut env = Env::new(port);
    let orb = env.create_orb("amb");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "write out.txt",
            "--model",
            "m",
            "--verify",
            "test -f out.txt",
        ])
        .trim()
        .to_string();
    env.wait_event(&run, "the command to start", 60, |e| {
        e["type"] == "tool_dispatched"
    });
    std::thread::sleep(Duration::from_millis(1500));
    env.exec(&orb, "pkill -KILL -f '[w]orker.ts'");
    let s = env.wait_state(&run, &["Paused"], 60);
    assert!(
        s["reason"]
            .as_str()
            .unwrap()
            .contains("ambiguous interrupted tool call call_0_0"),
        "{s}"
    );
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        served.calls.lock().unwrap().len(),
        1,
        "no model turn while paused"
    );
    let r = env.run(&["agent", "resume", &run]);
    assert!(
        !r.status.success() && String::from_utf8_lossy(&r.stderr).contains("ambiguous"),
        "resume without resolution must refuse"
    );
    env.ok(&["agent", "resume", &run, "--resolve", "call_0_0=fail"]);
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));
    matrix(
        "agent: worker killed mid `sleep 5 && echo > out.txt` | PASS | run Paused (ambiguous), no model turns, resume refused until the operator resolved it, then completed",
    );
    env.kill_agentd();
    kill_loops(&env);
    drop(env);

    // (d) cancellation and deadline.
    let slow: Script = Arc::new(
        |turn, _| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, "execute_command", json!({ "command": "sleep 20" }))] }),
    );
    let (port, _) = start_model(slow);
    let mut env = Env::new(port);
    let orb = env.create_orb("cancel");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent", "start", &orb, "--goal", "wait", "--model", "m", "--verify", "true",
        ])
        .trim()
        .to_string();
    env.wait_event(&run, "dispatch", 60, |e| e["type"] == "tool_dispatched");
    env.ok(&["agent", "cancel", &run]);
    let s = env.wait_state(&run, &["Cancelled"], 30);
    assert_eq!(s["state"], "Cancelled");
    let run2 = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "wait",
            "--model",
            "m",
            "--verify",
            "true",
            "--deadline-secs",
            "4",
        ])
        .trim()
        .to_string();
    let s2 = env.wait_state(&run2, &["Failed"], 60);
    assert!(s2["reason"].as_str().unwrap().contains("deadline"), "{s2}");
    let loops = Command::new("pgrep")
        .args(["-f", "agent-loop.ts"])
        .output()
        .unwrap();
    let mine = String::from_utf8_lossy(&loops.stdout)
        .lines()
        .filter(|pid| {
            pid.trim().parse::<i32>().ok().is_some_and(|p| {
                String::from_utf8_lossy(&common::pid_environ(p))
                    .contains(&env.home.to_string_lossy().to_string())
            })
        })
        .count();
    assert_eq!(mine, 0, "agent loops must be stopped for finished runs");
    matrix(
        "agent: cancel mid-command; 4s wall-clock deadline | PASS | Cancelled / Failed(deadline); loop processes stopped",
    );
    env.kill_agentd();
    kill_loops(&env);
}

#[test]
fn agent_concurrent_starts_have_one_workspace_owner() {
    let _g = serial();
    let mut env = Env::new(0);
    let orb = env.create_orb("admission");
    let gate = env.dir.join("admission-gate");
    let bin = env.dir.join("bin");
    std::fs::create_dir_all(&gate).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let docker = Command::new("sh")
        .args(["-c", "command -v docker"])
        .output()
        .unwrap();
    assert!(docker.status.success());
    let docker = String::from_utf8(docker.stdout).unwrap();
    let wrapper = bin.join("docker");
    // Hold both real CLI clients at read-only skill discovery: after the early
    // owner check, before either admission transaction. All Docker work is real.
    std::fs::write(
        &wrapper,
        r#"#!/bin/sh
case "$*" in
  *"bun -e"*)
    touch "$ADMISSION_GATE/$$"
    n=0
    while [ ! -f "$ADMISSION_GATE/release" ]; do
      n=$((n + 1))
      [ "$n" -lt 300 ] || exit 91
      sleep 0.1
    done
    ;;
esac
exec "$REAL_DOCKER" "$@"
"#,
    )
    .unwrap();
    assert!(
        Command::new("chmod")
            .arg("+x")
            .arg(&wrapper)
            .status()
            .unwrap()
            .success()
    );
    let args = [
        "agent",
        "start",
        &orb,
        "--goal",
        "own this workspace",
        "--model",
        "m",
        "--verify",
        "true",
    ];
    let spawn = || {
        env.cmd(&args)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("REAL_DOCKER", docker.trim())
            .env("ADMISSION_GATE", &gate)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn();
    let b = spawn();
    let until = Instant::now() + Duration::from_secs(20);
    while std::fs::read_dir(&gate).unwrap().count() < 2 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let arrived = std::fs::read_dir(&gate).unwrap().count();
    std::fs::write(gate.join("release"), "").unwrap();
    let results = [a.wait_with_output().unwrap(), b.wait_with_output().unwrap()];
    assert_eq!(
        arrived, 2,
        "both clients must pass the early owner check before release"
    );
    assert_eq!(
        results.iter().filter(|o| o.status.success()).count(),
        1,
        "concurrent admission must have exactly one winner: {results:?}"
    );
    let rejected = results.iter().find(|o| !o.status.success()).unwrap();
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("already has an active run"),
        "{rejected:?}"
    );
    assert_eq!(
        env.db()
            .query_row(
                "SELECT count(*) FROM agent_runs WHERE orb=?1",
                [&orb],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(
        env.db()
            .query_row("SELECT count(*) FROM model_calls", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    // A different workspace is not blocked by the winner; paused owners still
    // reserve their own tree (covered by the existing sequential ownership test).
    let other = env.create_orb("admission-other");
    env.ok(&[
        "agent",
        "start",
        &other,
        "--goal",
        "independent",
        "--model",
        "m",
        "--verify",
        "true",
    ]);
    matrix(
        "agent: two simultaneous starts pass the early check on one workspace | PASS | exactly one admitted, loser names owner; another workspace still admits; zero provider calls",
    );
}

#[test]
fn agent_repeated_failures_pause_without_resetting_budgets() {
    let _g = serial();
    let failing: Script = Arc::new(|turn, req| {
        let freshness: Vec<_> = req["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content"].as_str())
            .filter(|s| s.starts_with("Host resume freshness:"))
            .collect();
        if turn == 3 {
            assert!(
                freshness.is_empty(),
                "unchanged source must not invalidate observations"
            );
        }
        if turn == 6 {
            assert!(
                freshness
                    .iter()
                    .any(|s| s.starts_with("Host resume freshness: changed.")),
                "changed source must reach the model before more work"
            );
        }
        let mut call = tool_call(
            turn,
            0,
            "execute_command",
            json!({"command":"printf 'blocked\\n' >&2; exit 7", "timeout_secs":10}),
        );
        // JSON formatting/order is not a different approach.
        if turn % 2 == 1 {
            call["function"]["arguments"] = json!(
                "{ \"timeout_secs\": 10, \"command\": \"printf 'blocked\\\\n' >&2; exit 7\" }"
            );
        }
        json!({"role":"assistant", "content":null, "tool_calls":[call]})
    });
    let (port, served) = start_model(failing);
    let mut env = Env::new(port);
    let orb = env.create_orb("nonproductive");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "diagnose failure",
            "--model",
            "m",
            "--verify",
            "true",
            "--max-turns",
            "12",
        ])
        .trim()
        .to_string();
    let state = env.wait_state(&run, &["Paused", "Failed"], 90);
    assert_eq!(
        state["state"], "Paused",
        "repeated failures must pause before exhausting the turn budget: {state}"
    );
    assert!(
        state["reason"]
            .as_str()
            .unwrap_or("")
            .contains("3 consecutive identical failures"),
        "{state}"
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        3,
        "fourth paid request must not reach the provider"
    );
    env.wait_event(&run, "workspace checkpoint", 20, |e| {
        e["type"] == "workspace_checkpoint" && e["data"]["status"] == "observed"
    });
    let limits: (i64, i64, f64, i64) = env
        .db()
        .query_row(
            "SELECT max_turns,max_tokens,max_usd,deadline_at FROM agent_runs WHERE id=?1",
            [&run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    env.kill_agentd();
    kill_loops(&env);
    env.start_agentd(&[]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(env.status(&run)["state"], "Paused");
    assert_eq!(
        served.calls.lock().unwrap().len(),
        3,
        "restart cannot bypass the guard"
    );
    env.ok(&[
        "agent",
        "steer",
        &run,
        "Inspect the failed command and change approach.",
    ]);
    env.ok(&["agent", "resume", &run]);
    let state = env.wait_state(&run, &["Paused", "Failed"], 90);
    assert_eq!(
        state["state"], "Paused",
        "explicit resume allows another bounded attempt: {state}"
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        6,
        "resume starts a fresh failure window, not an immediate re-pause or unlimited loop"
    );
    assert!(
        env.events(&run)
            .iter()
            .any(|e| e["type"] == "workspace_freshness" && e["data"]["status"] == "unchanged")
    );
    let until = Instant::now() + Duration::from_secs(20);
    while env
        .events(&run)
        .iter()
        .filter(|e| e["type"] == "workspace_checkpoint")
        .count()
        < 2
    {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(100));
    }
    env.kill_agentd();
    kill_loops(&env);
    let host = orbd::host::Host::open(&env.home).unwrap();
    let identity = || orbd::contract::workspace_identity(&host, &orb).unwrap();
    let baseline = identity();
    env.exec(
        &orb,
        "cp nonce.txt /tmp/checkpoint-nonce; printf changed > nonce.txt",
    );
    assert_ne!(identity(), baseline, "tracked content drift");
    env.exec(&orb, "cp /tmp/checkpoint-nonce nonce.txt");
    assert_eq!(identity(), baseline, "mtime alone is not source drift");
    env.exec(&orb, "rm nonce.txt");
    assert_ne!(identity(), baseline, "tracked deletion");
    env.exec(
        &orb,
        "cp /tmp/checkpoint-nonce nonce.txt; printf new > freshness-new",
    );
    assert_ne!(identity(), baseline, "untracked source must count");
    env.exec(&orb, "rm freshness-new; ln -s src/math.ts freshness-link");
    let linked = identity();
    env.exec(&orb, "rm freshness-link; ln -s nonce.txt freshness-link");
    assert_ne!(identity(), linked, "symlink target drift");
    env.exec(&orb, "rm freshness-link; printf '\n.freshness-cache\n' >> .git/info/exclude; printf ignored > .freshness-cache");
    assert_eq!(
        identity(),
        baseline,
        "ignored build/cache outputs do not invalidate source observations"
    );
    env.exec(&orb, "git checkout -q --detach");
    assert_ne!(
        identity(),
        baseline,
        "branch identity matters even at the same commit"
    );
    env.exec(&orb, "git checkout -q -; printf staged-a > nonce.txt; git add nonce.txt; printf same-worktree > nonce.txt");
    let staged = identity();
    env.exec(
        &orb,
        "printf staged-b > nonce.txt; git add nonce.txt; printf same-worktree > nonce.txt",
    );
    assert_ne!(
        identity(),
        staged,
        "different staged blobs with identical worktree and status flags must count"
    );
    env.exec(
        &orb,
        "git reset -q HEAD -- nonce.txt; rm nonce.txt; mkfifo nonce.txt",
    );
    assert!(
        orbd::contract::workspace_identity(&host, &orb).is_err(),
        "special files must be inconclusive, never opened as blocking streams"
    );
    env.exec(
        &orb,
        "rm nonce.txt; cp /tmp/checkpoint-nonce nonce.txt; truncate -s 268435457 freshness-large",
    );
    assert!(
        orbd::contract::workspace_identity(&host, &orb).is_err(),
        "over-limit source must be inconclusive"
    );
    env.exec(&orb, "rm freshness-large");
    assert_eq!(identity(), baseline);
    env.exec(&orb, "printf changed > nonce.txt");
    env.ok(&["agent", "resume", &run]);
    env.start_agentd(&[]);
    assert_eq!(
        env.wait_state(&run, &["Paused", "Failed"], 90)["state"],
        "Paused"
    );
    assert_eq!(served.calls.lock().unwrap().len(), 9);
    assert!(
        env.events(&run)
            .iter()
            .any(|e| e["type"] == "workspace_freshness" && e["data"]["status"] == "changed")
    );
    let after: (i64, i64, f64, i64) = env
        .db()
        .query_row(
            "SELECT max_turns,max_tokens,max_usd,deadline_at FROM agent_runs WHERE id=?1",
            [&run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        limits, after,
        "pause/resume must not increase budgets or extend deadline"
    );
    let accounted: f64 = env
        .db()
        .query_row("SELECT cost_usd FROM agent_runs WHERE id=?1", [&run], |r| {
            r.get(0)
        })
        .unwrap();
    let charged: f64 = served.calls.lock().unwrap().iter().map(|c| c.4).sum();
    assert!(
        (accounted - charged).abs() < 1e-9,
        "failure guard must retain cumulative charges"
    );
    matrix(
        "agent: identical failures pause after 3 calls; unchanged restart/resume stays fresh; tracked edits/deletions, untracked files and symlink targets invalidate identity; ignored cache does not; drift reaches model before more work; cumulative costs and ceilings unchanged | PASS (scripted)",
    );
}

#[test]
fn agent_progress_and_alternating_failure_cycles() {
    let _g = serial();
    let script: Script = Arc::new(|turn, req| {
        let goal = req["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap();
        let call = if goal.starts_with("alternating") {
            tool_call(
                turn,
                0,
                "read_file",
                json!({"path":if turn % 2 == 0 {"missing-a"} else {"missing-b"}}),
            )
        } else if goal.starts_with("polling") || (goal.starts_with("success-reset") && turn == 2) {
            tool_call(turn, 0, "read_file", json!({"path":"src/math.ts"}))
        } else {
            let command = if goal.starts_with("output-progress") {
                "n=$(cat progress 2>/dev/null || echo 0); n=$((n+1)); echo $n > progress; echo attempt-$n; exit 7".to_string()
            } else if goal.starts_with("args-progress") {
                format!("exit 7 # attempt {turn}")
            } else {
                "exit 7".to_string()
            };
            tool_call(turn, 0, "execute_command", json!({"command":command}))
        };
        json!({"role":"assistant", "content":null, "tool_calls":[call]})
    });
    let (port, served) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("failure-controls");
    env.start_agentd(&[]);
    for goal in [
        "polling",
        "args-progress",
        "output-progress",
        "success-reset",
    ] {
        let before = served.calls.lock().unwrap().len();
        // Five turns leave room for a third total failure after the successful
        // read, so filtering successes out of the window would fail this test.
        let run = env
            .ok(&[
                "agent",
                "start",
                &orb,
                "--goal",
                goal,
                "--model",
                "m",
                "--verify",
                "true",
                "--max-turns",
                "5",
            ])
            .trim()
            .to_string();
        let state = env.wait_state(&run, &["Failed", "Paused"], 90);
        assert_eq!(
            state["state"], "Failed",
            "{goal} is not an unchanged failure cycle: {state}"
        );
        assert!(
            state["reason"]
                .as_str()
                .unwrap_or("")
                .contains("max model turns (5)"),
            "{state}"
        );
        assert_eq!(
            served.calls.lock().unwrap().len() - before,
            5,
            "{goal} must reach its existing hard budget, not pause early"
        );
    }
    let before = served.calls.lock().unwrap().len();
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "alternating",
            "--model",
            "m",
            "--verify",
            "true",
            "--max-turns",
            "8",
        ])
        .trim()
        .to_string();
    let state = env.wait_state(&run, &["Paused", "Failed"], 90);
    assert_eq!(state["state"], "Paused", "{state}");
    assert!(
        state["reason"]
            .as_str()
            .unwrap_or("")
            .contains("3 alternating failure pairs"),
        "{state}"
    );
    assert_eq!(
        served.calls.lock().unwrap().len() - before,
        6,
        "seventh paid request must be refused"
    );
    matrix(
        "agent: repeated successful reads, changing failed args/results, intervening success, and ABABAB errors | PASS | four controls reach their hard limits unchanged; alternating errors pause after six calls",
    );
}

#[test]
fn orb_from_github_repository() {
    let _g = serial();
    let (port, _) = start_model(Arc::new(
        |_, _| json!({ "role": "assistant", "content": "n/a" }),
    ));
    let mut env = Env::new(port);
    let name = format!("gh-{}", rnd());
    let out = env.ok(&[
        "create",
        &name,
        "--repo",
        "https://github.com/octocat/Hello-World",
        "--no-snapshot",
    ]);
    env.orbs.push(name.clone());
    assert!(out.contains("Running"), "{out}");
    assert_eq!(
        env.exec(&name, "git remote get-url origin").trim(),
        "https://github.com/octocat/Hello-World"
    );
    assert!(env.exec(&name, "cat README").contains("Hello World"));
    let s: Value = serde_json::from_str(&env.ok(&["status", &name])).unwrap();
    assert_eq!(
        s["host"]["source_url"],
        "https://github.com/octocat/Hello-World"
    );
    assert_eq!(s["host"]["repo_commit"].as_str().unwrap().len(), 40);
    matrix(
        "orb created directly from https://github.com/octocat/Hello-World | PASS | origin is the GitHub URL, checkout at a pinned commit",
    );
}

/// TypeScript unit tests: sandbox tool executor rules and the loop's validation.
#[test]
fn typescript_unit_tests() {
    for (dir, file) in [("worker", "agent_tools.test.ts"), ("agent", "loop.test.ts")] {
        let o = Command::new("bun")
            .args(["test", file])
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(dir))
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            o.status.success() && text.contains(" 0 fail"),
            "{file}:\n{text}"
        );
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
    let model =
        std::env::var("ORBD_LIVE_MODEL").expect("set ORBD_LIVE_MODEL to an OpenRouter model id");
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
    let key = if rehearsal {
        "rehearsal-key".to_string()
    } else {
        std::env::var("OPENROUTER_API_KEY").expect("set OPENROUTER_API_KEY")
    };
    let max_usd = std::env::var("ORBD_LIVE_MAX_USD").unwrap_or_else(|_| "0.50".into());
    let mut env = Env::new_with(0, |w| {
        // A failing test the agent must make pass: clamp is not implemented yet.
        std::fs::write(w.join("test/clamp.test.ts"), CLAMP_TESTS).unwrap();
    });
    let mut c = env
        .cmd(&["credential", "set", "OPENROUTER_API_KEY"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(key.as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let orb = env.create_orb("live");
    let state_dir = env.orb_state_dir(&orb);
    let worker_before: String = rusqlite::Connection::open(state_dir.join("orb.db"))
        .unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let goal = "Run `bun test` first: test/clamp.test.ts fails because `clamp(value, min, max)` does not exist yet. \
Implement clamp in src/math.ts (inclusive range; throw RangeError when min > max) so that all tests pass, \
then add one more test case to test/clamp.test.ts. Do not modify test/math.test.ts.";
    let mock_port = mock.as_ref().map(|(p, served)| (*p, served.clone()));
    let start = |env: &mut Env, extra: &[(&str, &str)]| {
        let mut c = env.cmd(&["agentd"]);
        c.env_remove("OPENROUTER_API_KEY")
            .env_remove("ORBD_MODEL_BASE_URL");
        if let Some((port, _)) = &mock_port {
            c.env("ORBD_MODEL_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
                .env("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1");
        }
        for (k, v) in extra {
            c.env(k, v);
        }
        env.agentd_logs += 1;
        let log =
            std::fs::File::create(env.dir.join(format!("agentd-{}.log", env.agentd_logs))).unwrap();
        env.agentd = Some(c.stdout(Stdio::null()).stderr(log).spawn().unwrap());
        std::thread::sleep(Duration::from_millis(300));
    };
    // Phase 1: lose the first real model response (billed, never recorded).
    start(&mut env, &[("ORBD_CRASH_AT", "agent.model.after_upstream")]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            goal,
            "--model",
            &model,
            "--verify",
            "bun test",
            "--protect",
            "test/math.test.ts",
            "--require",
            "src/,test/",
            "--max-usd",
            &max_usd,
            "--max-turns",
            "30",
            "--max-tool-calls",
            "60",
            "--deadline-secs",
            "900",
            "--tool-timeout-secs",
            "120",
        ])
        .trim()
        .to_string();
    assert!(
        wait_exit(&mut env.agentd, 180),
        "agentd should die after the first model response"
    );
    start(&mut env, &[]);
    // Phase 2: kill both supervisors while a command runs in the sandbox.
    env.wait_event(&run, "a command dispatch", 600, |e| {
        e["type"] == "tool_dispatched"
            && e["data"]["call_id"].is_string()
            && env.events(&run).iter().any(|c| {
                c["type"] == "tool_call"
                    && c["data"]["call_id"] == e["data"]["call_id"]
                    && c["data"]["name"] == "execute_command"
            })
    });
    env.kill_agentd();
    env.exec(&orb, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    std::thread::sleep(Duration::from_secs(2));
    start(&mut env, &[]);
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused", "Cancelled"], 900);

    // Evidence, whatever the outcome.
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/live-evidence")
        .join(&run);
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("trace.txt"), env.ok(&["agent", "watch", &run])).unwrap();
    std::fs::write(
        out.join("events.jsonl"),
        env.ok(&["agent", "watch", &run, "--json"]),
    )
    .unwrap();
    std::fs::write(
        out.join("status.json"),
        serde_json::to_string_pretty(&s).unwrap(),
    )
    .unwrap();
    if let Ok(r) = std::fs::read(env.home.join("agent").join(&run).join("receipt.json")) {
        std::fs::write(out.join("receipt.json"), r).unwrap();
    }
    println!(
        "live evidence: {}\n{}",
        out.display(),
        serde_json::to_string_pretty(&s).unwrap()
    );

    assert_eq!(s["state"], "Completed", "live run did not complete: {s}");
    let u = &s["usage"];
    assert!(
        u["cost_usd"].as_f64().unwrap() > 0.0,
        "provider-reported cost missing: {u}"
    );
    assert!(
        u["lost_model_calls"].as_i64().unwrap() >= 1
            && u["lost_cost_upper_usd"].as_f64().unwrap() > 0.0,
        "{u}"
    );
    assert!(
        u["cost_usd"].as_f64().unwrap() + u["lost_cost_upper_usd"].as_f64().unwrap()
            <= max_usd.parse::<f64>().unwrap() + 1e-9
    );
    let ev = env.events(&run);
    assert!(
        ev.iter().any(|e| e["type"] == "test_result"
            && e["data"]["phase"] == "agent"
            && e["data"]["exit_code"] != 0),
        "the agent never observed a failing test run"
    );
    assert!(ev.iter().any(|e| e["type"] == "supervisor_attached"));
    let db = env.db();
    let ledger = std::fs::read_to_string(state_dir.join("spool/ledger/executions.log")).unwrap();
    let tids: Vec<i64> = db.prepare("SELECT orb_task_id FROM agent_tool_calls WHERE run_id = ?1 AND orb_task_id IS NOT NULL").unwrap()
        .query_map([&run], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect();
    for t in tids {
        assert_eq!(
            ledger
                .lines()
                .filter(|l| l.split_whitespace().next() == Some(&t.to_string()))
                .count(),
            1,
            "orb task {t} ran more than once"
        );
    }
    let (ind_exit, ind_log): (i64, String) = db.query_row(
        "SELECT independent_exit, independent_log FROM agent_verifications WHERE run_id = ?1 AND passed = 1", [&run], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(ind_exit, 0);
    assert!(
        ind_log.contains("clamp"),
        "fresh sandbox did not run the clamp tests: {ind_log}"
    );
    let worker_after: String = rusqlite::Connection::open(state_dir.join("orb.db"))
        .unwrap()
        .query_row("SELECT container_id FROM worker WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(worker_before, worker_after);
    env.kill_agentd();
}

// ---------------------------------------------------------------------------
// Spike 002B validation (no live model needed)

#[test]
fn anthropic_compat_uses_host_key_and_accounts_token_cost() {
    let _g = serial();
    let script: Script = Arc::new(|turn, _| match turn {
        0 => {
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "edit_file",
            json!({ "path": "note.txt", "old_str": "", "new_str": "anthropic compatibility\n" }))] })
        }
        _ => json!({ "role": "assistant", "content": "done" }),
    });
    let (port, served) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("anthropic");
    for (name, key) in [
        ("ANTHROPIC_API_KEY", "fake-anthropic-key"),
        ("OPENROUTER_API_KEY", "wrong-provider-key"),
    ] {
        let mut c = env
            .cmd(&["credential", "set", name])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(key.as_bytes()).unwrap();
        assert!(c.wait().unwrap().success());
    }
    let settings = [
        ("ORBD_MODEL_PROVIDER", "anthropic"),
        ("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1"),
        ("ANTHROPIC_WORKSPACE_ID", "wrkspc_acceptance_fixture"),
        ("ANTHROPIC_API_KEY", ""),
        ("ORBD_PRICE_IN_PER_MTOK", "1"),
        ("ORBD_PRICE_OUT_PER_MTOK", "5"),
    ];
    env.start_agentd(&settings);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "write note",
            "--model",
            "anthropic/compat",
            "--verify",
            "grep -qx 'anthropic compatibility' note.txt",
            "--max-usd",
            "0.50",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}");
    assert!(
        served
            .auth
            .lock()
            .unwrap()
            .iter()
            .all(|a| a == "Bearer fake-anthropic-key")
    );
    let calls = served.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        *served.workspaces.lock().unwrap(),
        vec!["wrkspc_acceptance_fixture"; 2]
    );
    let expected: f64 = calls
        .iter()
        .map(|(_, _, pt, ct, _)| (*pt as f64 + 5.0 * *ct as f64) / 1e6)
        .sum();
    assert!(
        (s["usage"]["cost_usd"].as_f64().unwrap() - expected).abs() < 1e-9,
        "{s}"
    );

    // A budget below the next request's reservation must never reach upstream.
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "no budget",
            "--model",
            "anthropic/compat",
            "--verify",
            "true",
            "--max-usd",
            "0.000001",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&run, &["Failed"], 60);
    assert!(s["reason"].as_str().unwrap().contains("ceiling"), "{s}");
    assert_eq!(served.calls.lock().unwrap().len(), 2);
    env.kill_agentd();
    // Without explicit prices, refuse even with a valid host credential.
    env.start_agentd(&[
        ("ORBD_MODEL_PROVIDER", "anthropic"),
        ("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1"),
        ("ANTHROPIC_API_KEY", ""),
        ("ORBD_PRICE_IN_PER_MTOK", ""),
        ("ORBD_PRICE_OUT_PER_MTOK", ""),
    ]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "no prices",
            "--model",
            "anthropic/compat",
            "--verify",
            "true",
        ])
        .trim()
        .to_string();
    env.wait_state(&run, &["Failed"], 60);
    assert_eq!(served.calls.lock().unwrap().len(), 2);
    matrix(
        "Anthropic compatibility | PASS | correct host key, token-based USD cost, independent verification, underfunded/unpriced calls never sent",
    );
}

#[test]
fn agent_credentials_stay_on_host() {
    let _g = serial();
    const KEY: &str = "sk-or-v1-fake-test-key-7f3a9c";
    let script: Script = Arc::new(|turn, _| match turn {
        0 => {
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(0, 0, "execute_command", json!({ "command":
            "env; cat /orb/state/runtime/secrets.env 2>&1; grep -rIl 'fake-test-key' / --exclude-dir=proc --exclude-dir=sys 2>/dev/null; echo scan-done" }))] })
        }
        1 => {
            json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(1, 0, "edit_file", json!({ "path": "note.txt", "old_str": "", "new_str": "x\n" }))] })
        }
        _ => json!({ "role": "assistant", "content": "done" }),
    });
    let (port, served) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("cred");
    // Provider keys cannot go into the orb secret store at all.
    let mut c = env
        .cmd(&["secret", "set", "OPENROUTER_API_KEY"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(KEY.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(
        !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("credential set"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let mut c = env
        .cmd(&["credential", "set", "OPENROUTER_API_KEY"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(KEY.as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let mode = std::fs::metadata(env.home.join("credentials.env"))
        .unwrap()
        .permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );

    env.start_agentd(&[
        ("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1"),
        ("ANTHROPIC_WORKSPACE_ID", "must-not-reach-openrouter"),
    ]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "inspect",
            "--model",
            "scripted/creds",
            "--verify",
            "test -f note.txt",
        ])
        .trim()
        .to_string();
    env.wait_event(&run, "first dispatch", 60, |e| {
        e["type"] == "tool_dispatched"
    });
    let loop_pid =
        std::fs::read_to_string(env.home.join("agent").join(&run).join("loop.pid")).unwrap();
    let loop_pid_num: i32 = loop_pid.trim().parse().unwrap();
    let loop_env = String::from_utf8_lossy(&common::pid_environ(loop_pid_num)).to_string();
    assert!(
        !loop_env.is_empty() && !loop_env.contains(KEY) && !loop_env.contains("OPENROUTER"),
        "loop env: {loop_env}"
    );
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}");
    let out = env
        .events(&run)
        .into_iter()
        .find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == "call_0_0")
        .unwrap();
    let full: String = env
        .db()
        .query_row(
            "SELECT result FROM agent_tool_calls WHERE run_id = ?1 AND call_id = 'call_0_0'",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        full.contains("scan-done") && !full.contains(KEY) && !full.contains("fake-test-key"),
        "sandbox could see the key: {}",
        out["data"]["output"]
    );
    let orb_secrets = std::fs::read_to_string(env.orb_state_dir(&orb).join("runtime/secrets.env"))
        .unwrap_or_default();
    assert!(!orb_secrets.contains(KEY));
    // The host gateway did use it.
    assert!(
        served
            .auth
            .lock()
            .unwrap()
            .iter()
            .all(|a| a == &format!("Bearer {KEY}")),
        "{:?}",
        served.auth.lock().unwrap()
    );
    assert!(
        served
            .workspaces
            .lock()
            .unwrap()
            .iter()
            .all(String::is_empty)
    );
    // And never sends it to a non-OpenRouter base unless explicitly allowed.
    env.kill_agentd();
    env.start_agentd(&[]);
    let n = served.auth.lock().unwrap().len();
    let run2 = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "again",
            "--model",
            "scripted/creds",
            "--verify",
            "true",
            "--max-turns",
            "1",
        ])
        .trim()
        .to_string();
    env.wait_state(&run2, &["Failed", "Completed", "Paused"], 60);
    assert_eq!(
        served.auth.lock().unwrap()[n..]
            .iter()
            .filter(|a| !a.is_empty())
            .count(),
        0,
        "key sent to a custom base without opt-in"
    );
    matrix(
        "agent: OpenRouter key in host credential store | PASS | refused by orb secret store; absent from sandbox env, files (grep -r /), orb runtime secrets and the loop process; only the host gateway sent it; not sent to custom bases without opt-in",
    );
    env.kill_agentd();
}

#[test]
fn agent_completion_publishes_receipt_atomically() {
    let _g = serial();
    for point in ["agent.receipt.before_write", "agent.receipt.after_write"] {
        let (port, served) = start_model(Arc::new(|turn, _| {
            if turn == 0 {
                json!({ "role": "assistant", "tool_calls": [tool_call(0, 0, "edit_file",
                    json!({ "path": "receipt-test.txt", "old_str": "", "new_str": "receipt\n" }))] })
            } else {
                json!({ "role": "assistant", "content": "done" })
            }
        }));
        let mut env = Env::new(port);
        let orb = env.create_orb("receipt");
        env.start_agentd(&[("ORBD_CRASH_AT", point)]);
        let run = env
            .ok(&[
                "agent",
                "start",
                &orb,
                "--goal",
                "write receipt-test.txt",
                "--model",
                "scripted/lost",
                "--verify",
                "test -f receipt-test.txt",
            ])
            .trim()
            .to_string();
        assert!(
            wait_exit(&mut env.agentd, 120),
            "agentd should crash at {point}"
        );
        assert!(
            env.agentd_log(1)
                .contains(&format!("ORBD_CRASH_INJECTED {point}"))
        );
        assert_eq!(
            env.status(&run)["state"],
            "Verifying",
            "completion must not precede its receipt at {point}"
        );
        assert!(!env.run(&["agent", "receipt", &run]).status.success());
        let provider_calls = served.calls.lock().unwrap().len();
        env.start_agentd(&[]);
        assert_eq!(
            env.wait_state(&run, &["Completed", "Failed"], 120)["state"],
            "Completed"
        );
        let receipt_output = env.ok(&["agent", "receipt", &run]);
        let receipt: Value =
            serde_json::from_str(receipt_output.split_once('\n').unwrap().1).unwrap();
        assert_eq!(receipt["state"], "Completed");
        let (path, sha): (String, String) = env
            .db()
            .query_row(
                "SELECT receipt_path, receipt_sha256 FROM agent_runs WHERE id = ?1",
                [&run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(orbd::util::sha256_hex(&bytes), sha);
        assert_eq!(
            env.events(&run)
                .iter()
                .filter(|e| e["type"] == "run_completed")
                .count(),
            1
        );
        assert_eq!(
            served.calls.lock().unwrap().len(),
            provider_calls,
            "receipt recovery must not ask the model again"
        );
        env.kill_agentd();
        env.start_agentd(&[]);
        assert_eq!(
            env.ok(&["agent", "receipt", &run]),
            receipt_output,
            "completed receipt stays immutable on recovery"
        );
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        matrix(&format!(
            "agent: crash at {point} | PASS | never Completed without receipt; recovery publishes matching hash once; no extra model call"
        ));
        env.kill_agentd();
    }
}

#[test]
fn agent_interrupted_model_requests_are_charged_conservatively() {
    let _g = serial();
    use std::sync::atomic::{AtomicBool, Ordering};
    let hold = Arc::new(AtomicBool::new(false));
    let holding = hold.clone();
    let bad_usage = Arc::new(AtomicBool::new(false));
    let bad = bad_usage.clone();
    let upstream_error = Arc::new(AtomicBool::new(false));
    let failing = upstream_error.clone();
    let (port, served) = start_model(Arc::new(move |turn, _| {
        while holding.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if failing.swap(false, Ordering::SeqCst) {
            return Value::Null;
        }
        let mut message = json!({"role":"assistant","tool_calls":[tool_call(turn,0,"execute_command",json!({"command":"rm -rf unused"}))]});
        if bad.swap(false, Ordering::SeqCst) {
            message["_test_usage"] = Value::Null;
        }
        message
    }));
    // The supervisor requires a real isolated Orb before starting any loop.
    // The returned command waits for approval (never granted), so no tool
    // executes and no additional model turn races the accounting assertions.
    let mut env = Env::new(port);
    let orb = env.create_orb("model");
    for point in [
        "agent.model.after_upstream",
        "agent.model.before_upstream",
        "outstanding",
        "unknown_usage",
        "legacy_failure",
        "upstream_error",
    ] {
        let before = served.calls.lock().unwrap().len();
        let received = served.auth.lock().unwrap().len();
        let undispatched = matches!(point, "agent.model.before_upstream" | "legacy_failure");
        hold.store(point == "outstanding", Ordering::SeqCst);
        bad_usage.store(point == "unknown_usage", Ordering::SeqCst);
        upstream_error.store(point == "upstream_error", Ordering::SeqCst);
        let run = format!("model-{}", rnd());
        env.db().execute("INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit, verify_command,
            max_turns, max_tool_calls, max_tokens, max_usd, max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at)
            VALUES (?1,?1,?2,'read unused','scripted/lost','Running','standard','base','true',15,30,100000,1,2,9999999999999,60,0,0)", [&run, &orb]).unwrap();
        env.db().execute("INSERT INTO agent_messages (run_id,seq,role,content,created_at) VALUES (?1,1,'user','read unused',0)", [&run]).unwrap();
        env.start_agentd(&[(
            "ORBD_CRASH_AT",
            if point == "legacy_failure" {
                "agent.model.before_upstream"
            } else {
                point
            },
        )]);
        if point == "outstanding" {
            let until = Instant::now() + Duration::from_secs(30);
            while served.auth.lock().unwrap().len() == received {
                assert!(Instant::now() < until, "provider never received request");
                std::thread::sleep(Duration::from_millis(10));
            }
            env.kill_agentd();
            hold.store(false, Ordering::SeqCst);
        } else if !matches!(point, "unknown_usage" | "upstream_error") {
            assert!(
                wait_exit(&mut env.agentd, 60),
                "agentd should crash at {point}"
            );
        } else {
            env.wait_state(&run, &["Paused"], 10);
            env.kill_agentd();
        }
        if point == "legacy_failure" {
            env.db().execute("UPDATE model_calls SET state='Failed', error='original legacy error' WHERE run_id=?1", [&run]).unwrap();
        }
        env.start_agentd(&[]);
        let paused = env.wait_state(&run, &["Paused", "Completed", "Failed"], 60);
        assert_eq!(
            paused["state"], "Paused",
            "must not automatically re-request: {paused}"
        );
        let original: (String, String, f64) = env.db().query_row("SELECT request, request_sha256, reserved_usd FROM model_calls WHERE run_id=?1 AND turn=0 AND attempt=1", [&run], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(orbd::util::sha256_hex(original.0.as_bytes()), original.1);
        // Repeated recoveries and ordinary/tool resume never authorize spending.
        for _ in 0..2 {
            env.kill_agentd();
            env.start_agentd(&[]);
            std::thread::sleep(Duration::from_millis(600));
            assert_eq!(env.status(&run)["state"], "Paused");
            assert_eq!(
                env.status(&run)["usage"]["lost_cost_upper_usd"],
                paused["usage"]["lost_cost_upper_usd"]
            );
            assert_eq!(
                env.db()
                    .query_row(
                        "SELECT count(*) FROM model_calls WHERE run_id=?1",
                        [&run],
                        |r| r.get::<_, i64>(0)
                    )
                    .unwrap(),
                1
            );
            assert!(!env.run(&["agent", "resume", &run]).status.success());
            assert!(
                !env.run(&["agent", "resume", &run, "--resolve", "call_0_0=retry"])
                    .status
                    .success()
            );
        }
        assert_eq!(
            served.auth.lock().unwrap().len() - received,
            if undispatched { 0 } else { 1 }
        );
        let cost: Option<f64> = env
            .db()
            .query_row(
                "SELECT cost_usd FROM model_calls WHERE run_id=?1",
                [&run],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cost, None, "unknown is not a confirmed charge");
        let refused = Command::new("curl").args(["-fsS", "--unix-socket"]).arg(env.home.join("agentd.sock"))
            .args(["http://agentd/v1/model", "-H", "content-type: application/json", "-d", &json!({"run":run,"turn":0,"request":serde_json::from_str::<Value>(&original.0).unwrap()}).to_string()]).output().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&refused.stdout).unwrap()["stop"],
            "Paused",
            "gateway must refuse even if a client ignores the loop policy"
        );
        env.ok(&["agent", "steer", &run, "deliver only after this turn"]);
        // Budget refusal leaves the original reservation and paused state intact.
        env.db()
            .execute(
                "UPDATE agent_runs SET max_usd=?1 WHERE id=?2",
                rusqlite::params![original.2 * 1.5, run],
            )
            .unwrap();
        assert!(
            !env.run(&[
                "agent",
                "retry-model",
                &run,
                "--turn",
                "0",
                "--attempt",
                "1",
                "--reason",
                "scripted test"
            ])
            .status
            .success()
        );
        assert_eq!(env.status(&run)["state"], "Paused");
        env.db()
            .execute("UPDATE agent_runs SET max_usd=1 WHERE id=?1", [&run])
            .unwrap();
        assert!(
            !env.run(&[
                "agent",
                "retry-model",
                &run,
                "--turn",
                "0",
                "--attempt",
                "2",
                "--reason",
                "stale identity"
            ])
            .status
            .success()
        );
        // One grant cannot authorize an unlimited sequence of uncertain calls.
        bad_usage.store(point == "unknown_usage", Ordering::SeqCst);
        env.ok(&[
            "agent",
            "retry-model",
            &run,
            "--turn",
            "0",
            "--attempt",
            "1",
            "--reason",
            "explicit scripted-provider replacement",
        ]);
        if point == "unknown_usage" {
            env.wait_event(&run, "lost replacement", 10, |e| {
                e["type"] == "model_call_lost" && e["data"]["attempt"] == 2
            });
            env.kill_agentd();
            env.start_agentd(&[]);
            assert_eq!(env.status(&run)["state"], "Paused");
            assert_eq!(served.auth.lock().unwrap().len() - received, 2);
            assert!(!env.run(&["agent", "resume", &run]).status.success());
            assert!(
                !env.run(&[
                    "agent",
                    "retry-model",
                    &run,
                    "--turn",
                    "0",
                    "--attempt",
                    "1",
                    "--reason",
                    "reuse grant"
                ])
                .status
                .success()
            );
            env.ok(&[
                "agent",
                "retry-model",
                &run,
                "--turn",
                "0",
                "--attempt",
                "2",
                "--reason",
                "separate replacement authorization",
            ]);
        }
        env.wait_event(&run, "authorized response", 30, |e| {
            e["type"] == "model_response"
        });
        env.ok(&["agent", "pause", &run]);
        let s = env.wait_state(&run, &["Paused"], 10);
        let calls = served.calls.lock().unwrap()[before..].to_vec();
        let provider_total: f64 = calls.iter().map(|c| c.4).sum();
        let turn0 = calls.iter().filter(|c| c.0 == 0).count();
        let u = &s["usage"];
        let (known, lost_upper) = (
            u["cost_usd"].as_f64().unwrap(),
            u["lost_cost_upper_usd"].as_f64().unwrap(),
        );
        let lost_calls = if point == "unknown_usage" { 2 } else { 1 };
        assert_eq!(u["lost_model_calls"], lost_calls, "{point}");
        assert!(
            (lost_upper - original.2 * lost_calls as f64).abs() < 1e-9,
            "all reservations survive"
        );
        let db = env.db();
        let states: Vec<String> = db
            .prepare(
                "SELECT state FROM model_calls WHERE run_id = ?1 AND turn = 0 ORDER BY attempt",
            )
            .unwrap()
            .query_map([&run], |r| r.get(0))
            .unwrap()
            .map(|x| x.unwrap())
            .collect();
        let mut expected = vec!["Lost".to_string(); lost_calls];
        expected.push("Completed".to_string());
        assert_eq!(states, expected, "{point}");
        if !undispatched {
            // Only an explicit operator grant allowed the second provider call.
            assert_eq!(turn0, lost_calls + 1);
            let lost_actual: f64 = calls[..lost_calls].iter().map(|c| c.4).sum();
            assert!(
                lost_upper >= lost_actual,
                "upper bound ${lost_upper} < real ${lost_actual}"
            );
            assert!(
                (known - (provider_total - lost_actual)).abs() < 1e-9,
                "known ${known} vs provider-minus-lost"
            );
        } else {
            // Crashed before sending: retain a reservation, not a confirmed charge.
            assert_eq!(turn0, 1);
            assert!((known - provider_total).abs() < 1e-9);
            assert!(lost_upper > 0.0);
        }
        assert!(
            known + lost_upper >= provider_total,
            "accounted ${} < provider ${provider_total}",
            known + lost_upper
        );
        let saved: (String, String, f64) = env.db().query_row("SELECT request, request_sha256, reserved_usd FROM model_calls WHERE run_id=?1 AND turn=0 AND attempt=1", [&run], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(original, saved, "authorization must not rewrite history");
        let replacement: String = env.db().query_row("SELECT request_sha256 FROM model_calls WHERE run_id=?1 AND turn=0 ORDER BY attempt DESC LIMIT 1", [&run], |r| r.get(0)).unwrap();
        assert_eq!(
            replacement, original.1,
            "steering must not alter an authorized replacement"
        );
        if point == "unknown_usage" {
            let response: String = env
                .db()
                .query_row(
                    "SELECT response FROM model_calls WHERE run_id=?1 AND turn=0 AND attempt=1",
                    [&run],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                serde_json::from_str::<Value>(&response).unwrap()["usage"].is_null(),
                "preserve incomplete provider evidence"
            );
        }
        if point == "legacy_failure" {
            let error: String = env
                .db()
                .query_row(
                    "SELECT error FROM model_calls WHERE run_id=?1 AND attempt=1",
                    [&run],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                error.starts_with("original legacy error"),
                "preserve legacy evidence"
            );
        }
        // Even a stale client's request for the completed turn is a free replay.
        let n = served.auth.lock().unwrap().len();
        let response = Command::new("curl")
            .args(["-fsS", "--unix-socket"])
            .arg(env.home.join("agentd.sock"))
            .args([
                "http://agentd/v1/model",
                "-H",
                "content-type: application/json",
                "-d",
                &json!({"run":run,"turn":0}).to_string(),
            ])
            .output()
            .unwrap();
        assert!(response.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&response.stdout).unwrap()["replayed"],
            true
        );
        assert_eq!(served.auth.lock().unwrap().len(), n);
        assert!(
            calls.iter().all(|call| call.1 == original.1),
            "provider received the journaled request (canonical JSON)"
        );
        let evidence = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/recovery-evidence")
            .join(&run);
        std::fs::create_dir_all(&evidence).unwrap();
        let exported = Command::new("python3")
            .arg("scripts/acceptance/export-evidence.py")
            .arg(env.home.join("host.db"))
            .arg(&run)
            .arg(&evidence)
            .output()
            .unwrap();
        assert!(
            exported.status.success(),
            "{}",
            String::from_utf8_lossy(&exported.stderr)
        );
        std::fs::write(evidence.join("status.json"), s.to_string()).unwrap();
        std::fs::write(evidence.join("control.json"), json!({"scenario":point,"provider_calls":calls,
            "provider_requests":n-received,"scripted_provider_only":true,"actual_provider_charge_usd":null}).to_string()).unwrap();
        matrix(&format!(
            "agent: crash at {point} | PASS | paused across repeated restarts; no automatic provider retry; explicit identity-bound grant; budget refusal; immutable request/reservation; completed replay free; upper ${lost_upper:.6}, known ${known:.6}"
        ));
        env.kill_agentd();
    }
}

#[test]
fn acceptance_source_pins_registered_branch_from_detached_checkout() {
    let _g = serial();
    let dir = std::env::temp_dir().join(format!("orbd-source-{}", rnd()));
    let evidence = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/recovery-evidence")
        .join(format!("source-{}", rnd()));
    std::fs::create_dir_all(&evidence).unwrap();
    for (i, branch) in ["main", "release/trusted"].iter().enumerate() {
        let seed = dir.join(format!("seed-{i}"));
        std::fs::create_dir_all(seed.join("projects")).unwrap();
        std::fs::write(
            seed.join("projects/imorb.toml"),
            format!("default_branch = {branch:?}\n"),
        )
        .unwrap();
        std::fs::write(seed.join("source.txt"), "approved source\n").unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        git(&seed, &["add", "-A"]);
        git(
            &seed,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "approved",
            ],
        );
        let pin = git(&seed, &["rev-parse", "HEAD"]);
        // Match Actions' SHA-only shallow fetch, with no refs/heads/main.
        let checkout = dir.join(format!("checkout-{i}"));
        std::fs::create_dir_all(&checkout).unwrap();
        git(&checkout, &["init", "-q"]);
        git(
            &checkout,
            &[
                "fetch",
                "-q",
                "--depth=1",
                &format!("file://{}", seed.display()),
                &pin,
            ],
        );
        git(&checkout, &["checkout", "-q", "--detach", "FETCH_HEAD"]);
        assert_eq!(git(&checkout, &["for-each-ref", "refs/heads"]), "");
        let old = dir.join(format!("old-{i}.git"));
        git(
            &checkout,
            &[
                "clone",
                "-q",
                "--bare",
                checkout.to_str().unwrap(),
                old.to_str().unwrap(),
            ],
        );
        let failed = Command::new("git")
            .args(["clone", "-q", "--branch", branch])
            .arg(&old)
            .arg(dir.join(format!("failed-{i}")))
            .output()
            .unwrap();
        assert!(!failed.status.success());
        assert!(String::from_utf8_lossy(&failed.stderr).contains(&format!(
            "Remote branch {branch} not found in upstream origin"
        )));
        std::fs::write(evidence.join(format!("before-{i}.log")), &failed.stderr).unwrap();
        let prepare = |name: &str, sha: &str| {
            Command::new("python3")
                .arg("scripts/acceptance/prepare-source.py")
                .arg(&checkout)
                .arg(dir.join(format!("{name}-{i}.git")))
                .arg(sha)
                .output()
                .unwrap()
        };
        let prepared = prepare("prepared", &pin);
        assert!(
            prepared.status.success(),
            "{}",
            String::from_utf8_lossy(&prepared.stderr)
        );
        std::fs::write(
            evidence.join(format!("prepared-{i}.json")),
            &prepared.stdout,
        )
        .unwrap();
        let bare = dir.join(format!("prepared-{i}.git"));
        let clone = dir.join(format!("verified-{i}"));
        git(
            &seed,
            &[
                "clone",
                "-q",
                "--branch",
                branch,
                bare.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), pin);
        assert_eq!(
            git(&bare, &["symbolic-ref", "HEAD"]),
            format!("refs/heads/{branch}")
        );
        assert_eq!(
            std::fs::read_to_string(clone.join("source.txt")).unwrap(),
            "approved source\n"
        );
        assert_eq!(
            git(&checkout, &["for-each-ref", "refs/heads"]),
            "",
            "preparation must not create source refs"
        );
        // A newer branch tip must never override the approved detached commit.
        git(&checkout, &["checkout", "-q", "-b", branch]);
        std::fs::write(checkout.join("source.txt"), "unapproved branch tip\n").unwrap();
        git(&checkout, &["add", "source.txt"]);
        git(
            &checkout,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "drift",
            ],
        );
        let drift = git(&checkout, &["rev-parse", "HEAD"]);
        let refused = prepare("refused", &pin);
        assert!(!refused.status.success());
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains("source HEAD does not match the exact approved SHA")
        );
        assert!(!dir.join(format!("refused-{i}.git")).exists());
        git(&checkout, &["checkout", "-q", "--detach", &pin]);
        let pinned = prepare("pinned", &pin);
        assert!(
            pinned.status.success(),
            "{}",
            String::from_utf8_lossy(&pinned.stderr)
        );
        assert_eq!(
            git(
                &dir.join(format!("pinned-{i}.git")),
                &["rev-parse", &format!("refs/heads/{branch}")]
            ),
            pin
        );
        assert_eq!(
            git(&checkout, &["rev-parse", &format!("refs/heads/{branch}")]),
            drift,
            "source branch must stay untouched"
        );
        assert!(
            !prepare("symbolic", branch).status.success(),
            "a moving branch is not a SHA pin"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
    matrix(
        "acceptance: detached SHA source | PASS | exact missing-main failure reproduced; registered main/non-main branches materialized only in disposable copy at the pin; source refs unchanged; drift/symbolic pins refused",
    );
}

#[test]
fn agent_workspace_grounding_corrects_wrong_directory() {
    let _g = serial();
    let (port, served) = start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({"role":"assistant","tool_calls":[tool_call(turn,0,name,args)]});
        let task = req["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "user")
            .unwrap()["content"]
            .as_str()
            .unwrap();
        let out = last_tool_output(req);
        // Replay the observed mistake once. Without explicit task AND tool
        // grounding this scripted provider repeats it until the turn cap.
        if turn == 0
            || !task.contains("Repository root: /workspace/project\n")
            || !out.starts_with("Repository root: /workspace/project (")
        {
            return call(
                "execute_command",
                json!({"command":"cd /orb && bun test ./test/clamp.test.ts"}),
            );
        }
        match turn {
            1 => call("read_file", json!({"path":"src/math.ts"})),
            2 => call(
                "execute_command",
                json!({"command":"bun test ./test/clamp.test.ts"}),
            ),
            3 => call(
                "edit_file",
                json!({"path":"src/math.ts","old_str":"Math.max(max, Math.min(min, value))","new_str":"Math.max(min, Math.min(max, value))"}),
            ),
            4 => call("execute_command", json!({"command":"bun test"})),
            _ => {
                json!({"role":"assistant","content":"Fixed clamp in the registered checkout; tests pass."})
            }
        }
    }));
    let mut env = Env::new_with(port, |work| {
        let path = work.join("src/math.ts");
        let source = std::fs::read_to_string(&path).unwrap();
        std::fs::write(path, format!("{source}{CLAMP_BUGGY}")).unwrap();
        std::fs::write(work.join("test/clamp.test.ts"), CLAMP_TESTS).unwrap();
        std::fs::create_dir(work.join("projects")).unwrap();
        std::fs::write(
            work.join("projects/imorb.toml"),
            "default_branch = \"main\"\n",
        )
        .unwrap();
    });
    let work = env.dir.join("work");
    let pin = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["checkout", "-q", "--detach"]);
    git(&work, &["branch", "-D", "main"]);
    env.origin = env.dir.join("prepared.git");
    let prepared = Command::new("python3")
        .arg("scripts/acceptance/prepare-source.py")
        .arg(&work)
        .arg(&env.origin)
        .arg(&pin)
        .output()
        .unwrap();
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let orb = env.create_orb("grounding");
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/recovery-evidence")
        .join(&orb);
    let check = |label: &str| {
        Command::new("python3")
            .arg("scripts/acceptance/workspace-check.py")
            .arg(&env.home)
            .arg(&orb)
            .arg(&env.origin)
            .arg(out.join(label))
            .args(["src/math.ts", "test/clamp.test.ts", "package.json"])
            .output()
            .unwrap()
    };
    let base = env.exec(&orb, "git rev-parse HEAD").trim().to_string();
    env.exec(
        &orb,
        "git -c user.name=test -c user.email=test@test commit --allow-empty -qm divergent",
    );
    assert!(!check("wrong-revision").status.success());
    env.exec(&orb, &format!("git reset --hard {base}"));
    env.exec(&orb, "chmod 000 src/math.ts");
    assert!(!check("unreadable").status.success());
    env.exec(&orb, "chmod 644 src/math.ts; printf '\\n' >> src/math.ts");
    assert!(!check("changed-source").status.success());
    env.exec(&orb, "git checkout -- src/math.ts; mv src/math.ts /tmp/grounding-math.ts; ln -s /tmp/grounding-math.ts src/math.ts");
    assert!(!check("outside-symlink").status.success());
    env.exec(
        &orb,
        "rm src/math.ts; mv /tmp/grounding-math.ts src/math.ts; mv .git .git-hidden",
    );
    assert!(!check("missing-checkout").status.success());
    env.exec(&orb, "mv .git-hidden .git");
    let checked = check("preflight");
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    assert!(
        served.calls.lock().unwrap().is_empty(),
        "checkout checks must not invoke a provider"
    );
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--goal",
            "Fix clamp in src/math.ts; do not change tests.",
            "--verify",
            "bun test",
            "--protect",
            "test/",
            "--max-turns",
            "6",
            "--max-usd",
            "0.50",
        ])
        .trim()
        .to_string();
    let status = env.wait_state(&run, &["Completed", "Failed", "Paused"], 60);
    assert!(
        Command::new("python3")
            .arg("scripts/acceptance/export-evidence.py")
            .arg(env.home.join("host.db"))
            .arg(&run)
            .arg(out.join("run"))
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new("cp")
            .arg("-r")
            .arg(env.home.join("agent").join(&run))
            .arg(out.join("run/files"))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(status["state"], "Completed", "{status}\n{}", env.diag(&run));
    let events = env.events(&run);
    let results: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "tool_result")
        .collect();
    assert!(
        results[0]["data"]["output"]
            .as_str()
            .unwrap()
            .contains("had no matches"),
        "{}",
        results[0]
    );
    assert!(
        results[2]["data"]["output"]
            .as_str()
            .unwrap()
            .contains("exit_code: 1")
    );
    assert_eq!(
        results[2]["data"]["exit_code"], 1,
        "failed command must not look successful to API clients"
    );
    assert!(
        results[4]["data"]["output"]
            .as_str()
            .unwrap()
            .contains("exit_code: 0")
    );
    assert_eq!(results[4]["data"]["exit_code"], 0);
    assert_eq!(env.exec(&orb, "git diff --name-only").trim(), "src/math.ts");
    let proof: Value = serde_json::from_str(&env.ok(&["agent", "proof", &run, "--json"])).unwrap();
    assert_eq!(proof["passed"], true);
    assert_eq!(proof["digests_ok"], true);
    matrix(
        "agent: workspace grounding | PASS | wrong-directory command reproduced; explicit task/tool root corrects next commands; clamp independently verified; checkout/revision/readability/content/symlink controls fail before inference",
    );
}

#[test]
fn agent_tool_barrier_survives_supervisor_reconnect() {
    tool_barrier_finalization(false);
}

#[test]
fn agent_tool_barrier_exports_receipt_when_coding_fails() {
    tool_barrier_finalization(true);
}

fn tool_barrier_finalization(fail_coding: bool) {
    let _g = serial();
    let command = Arc::new(Mutex::new(String::new()));
    let cmd = command.clone();
    let (port, served) = start_model(Arc::new(move |turn, _| match turn {
        0 => {
            json!({"role":"assistant","tool_calls":[tool_call(0,0,"execute_command",json!({"command":cmd.lock().unwrap().clone(),"timeout_secs":120}))]})
        }
        1 => {
            json!({"role":"assistant","tool_calls":[tool_call(1,0,"edit_file",json!({"path":"barrier-result.txt","old_str":"","new_str":"verified\n"}))]})
        }
        _ => json!({"role":"assistant","content":"done"}),
    }));
    let mut env = Env::new(port);
    let orb = env.create_orb("barrier");
    let evidence = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/recovery-evidence")
        .join(&orb);
    let out = evidence.join("tool-recovery");
    let probe = |env: &Env, op: &str, run: &str| {
        Command::new("python3")
            .arg("scripts/acceptance/tool-barrier.py")
            .arg(op)
            .arg(&env.home)
            .arg(&orb)
            .arg(&out)
            .arg(run)
            .output()
            .unwrap()
    };
    let prepared = probe(&env, "prepare", "");
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    *command.lock().unwrap() = String::from_utf8(prepared.stdout)
        .unwrap()
        .trim_end()
        .into();
    assert!(
        !command.lock().unwrap().contains('/'),
        "the model's probe command must not expose infrastructure paths"
    );
    assert_eq!(
        env.exec(&orb, "git status --porcelain").trim(),
        "",
        "the barrier helper must not modify source files"
    );
    env.start_agentd(&[("ORBD_CRASH_AT", "agent.model.after_upstream")]);
    // No worker start means timeout, never permission to kill the supervisor.
    if !fail_coding {
        let missing = probe(&env, "wait", "nonexistent-run");
        assert!(
            !missing.status.success()
                && String::from_utf8_lossy(&missing.stderr).contains("barrier timeout")
        );
    }
    assert!(env.agentd.as_mut().unwrap().try_wait().unwrap().is_none());
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--goal",
            "barrier probe",
            "--max-usd",
            "0.50",
            "--max-turns",
            if fail_coding { "1" } else { "15" },
            "--verify",
            "test -f barrier-result.txt",
        ])
        .trim()
        .to_string();
    assert!(wait_exit(&mut env.agentd, 30));
    env.start_agentd(&[]);
    env.wait_state(&run, &["Paused"], 10);
    let model_probe = |env: &Env, op: &str| {
        Command::new("python3")
            .arg("scripts/acceptance/model-recovery.py")
            .arg(op)
            .arg(&env.home)
            .arg(&run)
            .arg(evidence.join("model-recovery"))
            .output()
            .unwrap()
    };
    let checkpoint = model_probe(&env, "checkpoint");
    assert!(
        checkpoint.status.success(),
        "{}",
        String::from_utf8_lossy(&checkpoint.stderr)
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        1,
        "checkpoint must not authorize spending"
    );
    assert!(!env.run(&["agent", "resume", &run]).status.success());
    env.ok(&[
        "agent",
        "retry-model",
        &run,
        "--turn",
        "0",
        "--attempt",
        "1",
        "--reason",
        "explicit scripted combined-recovery authorization",
    ]);
    let ready = probe(&env, "wait", &run);
    assert!(
        ready.status.success(),
        "{}",
        String::from_utf8_lossy(&ready.stderr)
    );
    let before = std::fs::read(out.join("before.json")).unwrap();
    // A dispatch alone, without the durable command-start marker, is rejected.
    let starts = env
        .orb_state_dir(&orb)
        .join("runtime/acceptance-barrier/starts");
    let marker = std::fs::read(&starts).unwrap();
    std::fs::remove_file(&starts).unwrap();
    assert!(!probe(&env, "check", &run).status.success());
    std::fs::write(&starts, marker).unwrap();
    env.kill_agentd();
    env.start_agentd(&[]);
    let reconnected = probe(&env, "check", &run);
    assert!(
        reconnected.status.success(),
        "{}",
        String::from_utf8_lossy(&reconnected.stderr)
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        2,
        "no model request while the tool is held"
    );
    let mut wrong: Value = serde_json::from_slice(&before).unwrap();
    wrong["fence"] = json!(-1);
    std::fs::write(out.join("before.json"), wrong.to_string()).unwrap();
    assert!(
        !probe(&env, "release", &run).status.success(),
        "changed identity must never release the barrier"
    );
    std::fs::write(out.join("before.json"), before).unwrap();
    let released = probe(&env, "release", &run);
    assert!(
        released.status.success(),
        "{}",
        String::from_utf8_lossy(&released.stderr)
    );
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 60);
    assert_eq!(
        s["state"],
        if fail_coding { "Failed" } else { "Completed" },
        "{s}"
    );
    // Use the real gate finalizer, not a direct worker-verifier call: its old
    // short-circuit on failed coding/model verification lost the final receipt.
    let run_out = evidence.join("run");
    std::fs::create_dir_all(&run_out).unwrap();
    std::fs::write(run_out.join("status.json"), s.to_string()).unwrap();
    let proof = env.run(&["agent", "proof", &run, "--json"]);
    std::fs::write(
        run_out.join("proof.json"),
        if proof.status.success() {
            proof.stdout
        } else {
            b"{}".to_vec()
        },
    )
    .unwrap();
    assert!(
        Command::new("python3")
            .arg("scripts/acceptance/export-evidence.py")
            .arg(env.home.join("host.db"))
            .arg(&run)
            .arg(&run_out)
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::write(run_out.join("recovery-trace.log"), env.diag(&run)).unwrap();
    let calls_before = served.calls.lock().unwrap().len();
    let finalized = Command::new("bash")
        .arg("scripts/acceptance/finalize.sh")
        .arg(&env.home)
        .arg(&orb)
        .arg(&evidence)
        .arg(&run)
        .args(["1", "1"])
        .output()
        .unwrap();
    std::fs::write(
        evidence.join("finalization.log"),
        [&finalized.stdout[..], &finalized.stderr[..]].concat(),
    )
    .unwrap();
    assert_eq!(
        finalized.status.success(),
        !fail_coding,
        "{}",
        String::from_utf8_lossy(&finalized.stderr)
    );
    assert!(
        out.join("worker-receipt.json").is_file(),
        "coding failure must not suppress the completed worker receipt"
    );
    let final_state: Value =
        serde_json::from_slice(&std::fs::read(evidence.join("finalization.json")).unwrap())
            .unwrap();
    assert_eq!(final_state["passed"], !fail_coding);
    assert_eq!(final_state["tool_check_ok"], true);
    assert_eq!(final_state["model_check_ok"], !fail_coding);
    for name in [
        "completed.json",
        "tool-call.json",
        "tool-results.json",
        "verified.json",
    ] {
        assert!(out.join(name).is_file(), "missing {name}");
    }
    let receipt: Value =
        serde_json::from_slice(&std::fs::read(out.join("worker-receipt.json")).unwrap()).unwrap();
    let body = receipt["body"].as_str().unwrap();
    assert_eq!(receipt["sha256"], orbd::util::sha256_hex(body.as_bytes()));
    let body: Value = serde_json::from_str(body).unwrap();
    assert!(!body["artifacts"].as_array().unwrap().is_empty());
    for artifact in body["artifacts"].as_array().unwrap() {
        let data = std::fs::read(
            out.join("worker-artifacts")
                .join(artifact["name"].as_str().unwrap()),
        )
        .unwrap();
        assert_eq!(artifact["sha256"], orbd::util::sha256_hex(&data));
    }
    assert_eq!(
        served.calls.lock().unwrap().len(),
        calls_before,
        "finalization must not call the model"
    );
    if fail_coding {
        assert!(
            s["reason"].as_str().unwrap().contains("max model turns"),
            "{s}"
        );
        assert_eq!(
            calls_before, 2,
            "only the lost attempt and explicit replacement"
        );
    }
    assert!(
        !probe(&env, "check", &run).status.success(),
        "historical completion is not an active barrier"
    );
    assert_eq!(s["usage"]["lost_model_calls"], 1);
    matrix(&format!(
        "agent: combined model/tool recovery (coding {}) | PASS | injected model loss pauses; explicit replacement; same worker identity; one execution/result; finalizer exports hashed worker receipt and artifacts without more model calls; coding failure remains gate failure",
        s["state"]
    ));
}

#[test]
fn agent_sandbox_network_restricted_during_runs() {
    let _g = serial();
    let script: Script = Arc::new(|turn, _| {
        let cmd = |c: &str| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, "execute_command", json!({ "command": c }))] });
        match turn {
            0 => cmd(
                "getent hosts github.com >/dev/null && echo DNS-OK || echo NO-DNS; timeout 5 bash -c 'exec 3<>/dev/tcp/140.82.112.3/443' 2>/dev/null && echo TCP-OK || echo NO-TCP",
            ),
            1 => cmd("bun test"),
            2 => {
                json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(2, 0, "edit_file", json!({ "path": "n.txt", "old_str": "", "new_str": "x\n" }))] })
            }
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    });
    let (port, _) = start_model(script);
    let mut env = Env::new(port);
    let orb = env.create_orb("net");
    let dns = |env: &Env| {
        env.exec(
            &orb,
            "getent hosts github.com >/dev/null && echo DNS-OK || echo NO-DNS",
        )
        .trim()
        .to_string()
    };
    assert_eq!(dns(&env), "NO-DNS", "default-deny applies before a run");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "check",
            "--model",
            "scripted/net",
            "--verify",
            "bun test",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&run, &["Completed", "Failed"], 120);
    assert_eq!(s["state"], "Completed", "{s}");
    let ev = env.events(&run);
    let out = |call: &str| {
        ev.iter()
            .find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == call)
            .unwrap()["data"]["output"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        out("call_0_0").contains("NO-DNS") && out("call_0_0").contains("NO-TCP"),
        "{}",
        out("call_0_0")
    );
    assert!(
        out("call_1_0").contains("exit_code: 0"),
        "offline test workflow must still work: {}",
        out("call_1_0")
    );
    env.wait_event(&run, "network restore", 30, |e| {
        e["type"] == "network_restored"
    });
    assert_eq!(
        dns(&env),
        "NO-DNS",
        "completion must not restore unrestricted egress"
    );
    for flags in [["--network", "full"], ["--engine", "claude-code"]] {
        let denied = env
            .cmd(&[
                "agent",
                "start",
                &orb,
                "--goal",
                "check",
                "--model",
                "scripted/net",
                "--verify",
                "bun test",
                flags[0],
                flags[1],
            ])
            .output()
            .unwrap();
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("hardened profile"));
    }
    matrix(
        "agent: default-deny before, during and after run | PASS | no direct DNS/TCP; offline tests and fresh verification passed; full network and Claude Code refused",
    );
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
            0 if req["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["content"].as_str().unwrap_or("").contains("parseAmount")) =>
            {
                call("find_related_changes", json!({ "target": "src/math.ts" }))
            }
            0 => call("find_related_changes", json!({ "target": "src/ghost.ts" })),
            1 => {
                let v: Value = serde_json::from_str(&out).unwrap_or(json!({}));
                if v["commits"]
                    .as_array()
                    .map(|a| a.is_empty())
                    .unwrap_or(true)
                {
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
    env.thread_ok(&[
        "ingest-git",
        "--orb-name",
        &orb,
        "--thread",
        "t-ledger",
        "--max",
        "5",
    ]);
    env.thread_ok(&["decision", "--thread", "t-ledger", "--summary", "parseAmount rejects negative inputs",
        "--rationale", "A negative amount caused a ledger underflow incident; rejecting negatives at parse time prevents recurrence.",
        "--evidence", &format!("[{{\"kind\":\"commit\",\"ref\":\"{sha}\"}},{{\"kind\":\"issue\",\"ref\":\"#42\"}}]")]);
    env.thread_ok(&[
        "link",
        "--kind",
        "github_issue",
        "--id",
        "owner/repo#42",
        "--thread",
        "t-ledger",
        "--title",
        "Ledger underflow on negative amount",
        "--body",
        "Negative amounts caused an underflow in the ledger.",
    ]);

    // Retrieval works directly (CLI "why").
    let why: Value = serde_json::from_str(&env.thread_ok(&["why", "src/math.ts"])).unwrap();
    assert!(
        why["commits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["commit_sha"].as_str().unwrap().starts_with(&sha[..12])),
        "{why}"
    );
    assert_eq!(
        why["decisions"][0]["summary"],
        "parseAmount rejects negative inputs"
    );
    // Search finds the commit by content.
    let found: Value =
        serde_json::from_str(&env.thread_ok(&["search", "parseAmount ledger underflow"])).unwrap();
    assert!(
        found
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["provenance"]["commit_sha"]
                .as_str()
                .map(|s| s.starts_with(&sha[..12]))
                .unwrap_or(false)),
        "{found}"
    );

    env.start_agentd(&[]);
    // Positive: the agent explains with cited evidence.
    let run = env.ok(&["agent", "start", &orb, "--model", "scripted/history", "--verify", "true",
        "--goal", "Why does parseAmount reject negative inputs? Use the history tools and cite real evidence."]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(
        s["state"],
        "Completed",
        "{s}
{}",
        env.diag(&run)
    );
    let ev = env.events(&run);
    let out = |call: &str| {
        ev.iter()
            .find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == call)
            .unwrap()["data"]["output"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        out("call_0_0").contains(&sha[..12]) && out("call_0_0").contains("parseAmount"),
        "find_related_changes must return the real commit: {}",
        out("call_0_0")
    );
    assert!(
        out("call_1_0").contains("underflow"),
        "get_decision_history must return the real rationale: {}",
        out("call_1_0")
    );
    let answer = ev.iter().find(|e| e["type"] == "final_message").unwrap()["data"]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        answer.contains("underflow") && answer.contains("dec-"),
        "answer must cite the decision: {answer}"
    );

    // Negative: no history -> the agent says so, having invented nothing.
    let run2 = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/history",
            "--verify",
            "true",
            "--goal",
            "Why does the ghost subsystem exist?",
        ])
        .trim()
        .to_string();
    let s2 = env.wait_state(&run2, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(s2["state"], "Completed", "{s2}");
    let ev2 = env.events(&run2);
    let find2 = ev2
        .iter()
        .find(|e| e["type"] == "tool_result" && e["data"]["call_id"] == "call_0_0")
        .unwrap()["data"]["output"]
        .as_str()
        .unwrap()
        .to_string();
    let v: Value = serde_json::from_str(&find2).unwrap();
    assert!(
        v["commits"].as_array().unwrap().is_empty()
            && v["decisions"].as_array().unwrap().is_empty(),
        "retrieval must return nothing to invent from: {find2}"
    );
    let answer2 = ev2.iter().find(|e| e["type"] == "final_message").unwrap()["data"]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        answer2.to_lowercase().contains("no recorded reason"),
        "{answer2}"
    );
    assert!(
        !answer2.contains("dec-"),
        "must not cite a fabricated decision: {answer2}"
    );

    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/thread-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(
        out_dir.join("why.json"),
        serde_json::to_string_pretty(&why).unwrap(),
    )
    .unwrap();
    std::fs::write(
        out_dir.join("positive-trace.txt"),
        env.ok(&["agent", "watch", &run]),
    )
    .unwrap();
    std::fs::write(
        out_dir.join("negative-trace.txt"),
        env.ok(&["agent", "watch", &run2]),
    )
    .unwrap();
    matrix(&format!(
        "historical reasoning: \"why does parseAmount reject negatives?\" | PASS | find_related_changes returned commit {} + thread t-ledger; get_decision_history returned the underflow rationale; answer cited decision; negative query returned empty retrieval and a \"no recorded reason\" answer with no fabricated citation",
        &sha[..12]
    ));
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
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let code = out
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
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
            0 => call(
                "execute_command",
                json!({ "command": "set -o pipefail; bun add ms@2.1.3 2>&1 | tail -5", "timeout_secs": 120 }),
            ),
            1 => {
                assert!(
                    out.contains("exit_code: 0"),
                    "bun add should succeed via the egress proxy: {out}"
                );
                // While the run is restricted, a non-allowlisted host must be unreachable.
                call(
                    "execute_command",
                    json!({ "command": "curl -s -o /dev/null -w 'code=%{http_code}' --max-time 8 https://example.com; echo \" exit=$?\"" }),
                )
            }
            2 => {
                assert!(
                    !out.contains("code=200"),
                    "non-allowlisted egress must be blocked during the run: {out}"
                );
                call(
                    "edit_file",
                    json!({ "path": "app.ts", "old_str": "", "new_str": APP_TS }),
                )
            }
            3 => call(
                "register_service",
                json!({ "name": "dash", "command": "bun run app.ts", "port": PORT, "health": "/healthz" }),
            ),
            4 => {
                assert!(
                    out.contains("\"healthy\": true"),
                    "service must be healthy: {out}"
                );
                json!({ "role": "assistant", "content": "Installed ms, wrote app.ts, and registered the dash service; preview is live." })
            }
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    });
    let (mport, _served) = start_model(script);
    let mut env = Env::new(mport);
    let orb = env.create_orb("mally");

    let mut egress = KillOnDrop(
        env.cmd(&["egress", "serve"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let portal_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut portal = KillOnDrop(
        env.cmd(&["serve", "--bind", &format!("127.0.0.1:{portal_port}")])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(800));
    for (what, d) in [("egress proxy", &mut egress), ("portal", &mut portal)] {
        if let Some(st) = d.0.try_wait().unwrap() {
            let mut err = String::new();
            let _ = std::io::Read::read_to_string(d.0.stderr.as_mut().unwrap(), &mut err);
            panic!("{what} exited ({st}): {err}");
        }
    }

    env.start_agentd(&[]);
    let run = env.ok(&["agent", "start", &orb, "--model", "scripted/mally", "--verify", "test -f app.ts && curl -fsS --max-time 10 https://registry.npmjs.org/ms >/dev/null",
        "--goal", "Build a small spending dashboard web app (install 'ms', write app.ts, run it as a service), and give me a preview URL.",
        "--allow-egress", "registry.npmjs.org", "--max-turns", "12", "--deadline-secs", "600"]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 240);
    let evs = env.events(&run);
    if s["state"] != "Completed" {
        let failed: Vec<_> = evs.iter()
            .filter(|e| e["type"] == "verification")
            .filter_map(|e| e["data"]["criteria"].as_array())
            .flatten()
            .filter(|c| c["ok"] != true)
            .map(|c| &c["name"])
            .collect();
        panic!("verification failures {failed:?}\n{s}\n{}", env.diag(&run));
    }

    // Isolation is in place before anything can run: both events precede the first tool.
    let pos = |ty: &str| {
        evs.iter()
            .position(|e| e["type"] == ty)
            .unwrap_or(usize::MAX)
    };
    assert!(
        pos("network_restricted") < pos("tool_dispatched")
            && pos("egress_granted") < pos("tool_dispatched"),
        "a tool ran before isolation was applied"
    );
    assert_eq!(
        env.exec(&orb, "test -d node_modules/ms && echo yes || echo no")
            .trim(),
        "yes",
        "ms not installed in the orb"
    );
    assert!(
        !std::path::Path::new("node_modules/ms").exists(),
        "dependency leaked onto the control host"
    );

    let log: Value = serde_json::from_str(&env.ok(&["egress", "log", "--orb-name", &orb])).unwrap();
    assert!(log.as_array().unwrap().iter().any(|e| e["decision"] == "allow" && e["host"].as_str().unwrap().ends_with("npmjs.org")), "egress audit missing npm allow: {log}");
    let verifier = format!("verify-{run}-{}", s["usage"]["verifications"]);
    // The proxy appends its audit row when the tunnel closes.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let verified: Value =
            serde_json::from_str(&env.ok(&["egress", "log", "--orb-name", &verifier])).unwrap();
        if verified.as_array().unwrap().iter().any(|e| {
            e["decision"] == "allow" && e["host"] == "registry.npmjs.org"
        }) {
            break;
        }
        assert!(Instant::now() < until, "missing registry grant for {verifier}: {verified}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let log2: Value =
        serde_json::from_str(&env.ok(&["egress", "log", "--orb-name", &orb])).unwrap();
    assert!(
        log2.as_array()
            .unwrap()
            .iter()
            .any(|e| e["decision"] == "deny" && e["host"] == "example.com"),
        "deny not audited: {log2}"
    );

    let token = env
        .ok(&["portal-url", &orb, "dash"])
        .lines()
        .next()
        .unwrap()
        .split("orb_token=")
        .nth(1)
        .unwrap()
        .trim()
        .to_string();
    let host = format!("dash--{orb}.localhost");
    assert_eq!(portal_get(portal_port, &host, "/", "wrong-token").0, 401);
    let (code, body) = portal_get(portal_port, &host, "/", &token);
    assert_eq!(code, 200, "{body}");
    assert!(
        body.contains("Spending dashboard"),
        "portal did not serve the app: {body}"
    );
    assert!(
        env.ok(&["portal-open", "--orb-name", &orb, "dash"])
            .contains("dash--")
    );

    // The service survives an orb stop: a portal request wakes the orb and
    // reconcile restarts the desired-Running service.
    env.ok(&["stop", &orb]);
    let list: Value = serde_json::from_str(&env.ok(&["list", "--json"])).unwrap();
    assert!(
        list.to_string().contains("Stopped"),
        "orb not stopped: {list}"
    );
    let (code, body2) = portal_get(portal_port, &host, "/", &token);
    assert_eq!(code, 200, "service not restarted after wake: {body2}");
    assert!(body2.contains("Spending dashboard"));

    let orb2 = env.create_orb("mally");
    assert_eq!(
        env.exec(&orb2, "test -d node_modules/ms && echo yes || echo no")
            .trim(),
        "no",
        "task-specific install leaked into the base snapshot"
    );
    assert_eq!(
        env.exec(&orb2, "test -f app.ts && echo yes || echo no")
            .trim(),
        "no"
    );
    assert!(
        !env.ok(&["service", "list", "--orb-name", &orb2])
            .contains("dash"),
        "service leaked to the new orb"
    );

    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/malleable-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("preview.html"), &body).unwrap();
    std::fs::write(
        out_dir.join("egress-log.json"),
        serde_json::to_string_pretty(&log2).unwrap(),
    )
    .unwrap();
    std::fs::write(out_dir.join("trace.txt"), env.ok(&["agent", "watch", &run])).unwrap();
    matrix(
        "malleable orb: agent installed ms via scoped egress (npm allowed, example.com denied+audited), wrote app.ts, registered the dash service (healthy), served it through the authenticated portal (200, token-gated); a second orb from the same snapshot had no ms/app.ts/service | PASS",
    );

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

// ---------------------------------------------------------------------------
// Test 5 (Spike 002C.3): the unmodified Claude Code CLI as an engine.
//
// Real `claude` binary; the upstream is a scripted Anthropic-compatible server
// standing in for api.anthropic.com, so no real credential is involved. The
// test proves the security properties, not model quality.

#[derive(Clone, Default)]
struct AnthServed {
    /// (lower-cased headers, body) of every /v1/messages request.
    reqs: Arc<Mutex<Vec<(std::collections::HashMap<String, String>, Value)>>>,
}

type AnthScript = Arc<dyn Fn(usize, &Value) -> Vec<Value> + Send + Sync>;

fn start_anthropic(script: AnthScript) -> (u16, AnthServed) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let served = AnthServed::default();
    let s2 = served.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let (script, served) = (script.clone(), s2.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut headers = std::collections::HashMap::new();
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let len: usize = headers
                    .get("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                r.read_exact(&mut body).unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
                served.reqs.lock().unwrap().push((headers, req.clone()));
                let main = req["tools"].as_array().is_some_and(|t| !t.is_empty());
                let turn = req["messages"]
                    .as_array()
                    .map(|a| a.iter().filter(|m| m["role"] == "assistant").count())
                    .unwrap_or(0);
                let content = if main {
                    script(turn, &req)
                } else {
                    vec![json!({ "type": "text", "text": "ok" })]
                };
                let stop = if content.iter().any(|b| b["type"] == "tool_use") {
                    "tool_use"
                } else {
                    "end_turn"
                };
                let b = json!({ "id": format!("msg_{turn}"), "type": "message", "role": "assistant", "model": req["model"], "content": content,
                    "stop_reason": stop, "stop_sequence": null, "usage": { "input_tokens": len / 4, "output_tokens": 30 } }).to_string();
                let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len()).as_bytes());
            });
        }
    });
    (port, served)
}

fn claude_bin() -> Option<String> {
    if let Ok(b) = std::env::var("ORBD_CLAUDE_BIN") {
        return Some(b);
    }
    let o = Command::new("bash")
        .args(["-lc", "command -v claude"])
        .output()
        .ok()?;
    let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (!p.is_empty()).then_some(p)
}

fn last_tool_result(req: &Value) -> String {
    let m = req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .cloned()
        .unwrap_or(json!({}));
    m["content"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|b| b["type"] == "tool_result")
        .map(|b| match &b["content"] {
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .filter_map(|x| x["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn unix_post(sock: &Path, path: &str, body: &Value) -> Value {
    let mut s = std::os::unix::net::UnixStream::connect(sock).unwrap();
    let b = body.to_string();
    s.write_all(format!("POST {path} HTTP/1.1\r\nHost: agentd\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()).as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap_or("{}")).unwrap()
}

fn gateway_post(port: u16, headers: &[(&str, &str)]) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let b = json!({ "model": "x", "max_tokens": 10, "messages": [{ "role": "user", "content": "hi" }] }).to_string();
    let h: String = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    s.write_all(format!("POST /v1/messages HTTP/1.1\r\nHost: x\r\n{h}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()).as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    (
        out.split_whitespace()
            .nth(1)
            .unwrap_or("0")
            .parse()
            .unwrap_or(0),
        out,
    )
}

fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut hits = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if std::fs::read(&p)
                .map(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
                .unwrap_or(false)
            {
                hits.push(p);
            }
        }
    }
    hits
}

#[test]
#[ignore = "historical external-engine acceptance; unavailable in the hardened first-party profile"]
fn claude_code_engine_is_isolated_brokered_and_hands_off() {
    let _g = serial();
    let Some(claude) = claude_bin() else {
        eprintln!("SKIP: no claude binary (set ORBD_CLAUDE_BIN)");
        return;
    };
    let real_key = format!("sk-ant-api03-imorb-test-REALKEY-{}", rnd());
    let env_seen: Arc<Mutex<String>> = Arc::default();
    let marker = std::env::temp_dir().join(format!("imorb-host-marker-{}", rnd()));
    let (marker_s, env_seen2) = (marker.to_string_lossy().to_string(), env_seen.clone());
    let use_ = |id: &str, name: &str, input: Value| json!({ "type": "tool_use", "id": id, "name": name, "input": input });
    let script: AnthScript = Arc::new(move |turn, req| match turn {
        // A built-in tool the engine must not have: it must never run on the host.
        0 => vec![
            json!({ "type": "text", "text": "Let me look around." }),
            use_(
                "toolu_0",
                "Bash",
                json!({ "command": format!("touch {marker_s}") }),
            ),
        ],
        1 => vec![use_(
            "toolu_1",
            "mcp__imorb__execute_command",
            json!({ "command": "env; ls -a ~" }),
        )],
        2 => {
            *env_seen2.lock().unwrap() = last_tool_result(req);
            vec![use_(
                "toolu_2",
                "mcp__imorb__execute_command",
                json!({ "command": "rm -rf src" }),
            )]
        }
        3 => {
            assert!(
                last_tool_result(req).contains("denied by a human reviewer"),
                "denial must reach the engine: {}",
                last_tool_result(req)
            );
            vec![use_(
                "toolu_3",
                "mcp__imorb__edit_file",
                json!({ "path": "NOTES.md", "old_str": "", "new_str": "engine: claude-code\n" }),
            )]
        }
        _ => vec![
            json!({ "type": "text", "text": "Added NOTES.md; src left intact because deleting it was denied." }),
        ],
    });
    let (aport, served) = start_anthropic(script);
    let handoff_seen: Arc<Mutex<String>> = Arc::default();
    let hs = handoff_seen.clone();
    let (mport, _m) = start_model(Arc::new(move |turn, req| {
        if turn == 0 {
            *hs.lock().unwrap() = req["messages"][1]["content"]
                .as_str()
                .unwrap_or("")
                .to_string();
        }
        json!({ "role": "assistant", "content": "Continuing from the handoff: NOTES.md is already present." })
    }));
    let mut env = Env::new(mport);
    let mut c = env
        .cmd(&["credential", "set", "ANTHROPIC_API_KEY"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(real_key.as_bytes())
        .unwrap();
    assert!(c.wait().unwrap().success());
    let orb = env.create_orb("engine");
    let aurl = format!("http://127.0.0.1:{aport}");
    env.start_agentd(&[
        ("ORBD_ANTHROPIC_BASE_URL", &aurl),
        ("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1"),
        ("ORBD_PRICE_IN_PER_MTOK", "3"),
        ("ORBD_PRICE_OUT_PER_MTOK", "15"),
        ("ORBD_CLAUDE_BIN", &claude),
        ("ANTHROPIC_API_KEY", ""),
    ]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--engine",
            "claude-code",
            "--model",
            "claude-scripted",
            "--verify",
            "test -f NOTES.md && test -d src && bun test",
            "--goal",
            "Add a NOTES.md that says which engine wrote it.",
            "--max-turns",
            "10",
            "--deadline-secs",
            "300",
        ])
        .trim()
        .to_string();

    // The destructive call waits for a human, who denies it.
    let ev = env.wait_event(&run, "approval request", 120, |e| {
        e["type"] == "approval_requested"
    });
    let apr = ev["data"]["approval_id"].as_str().unwrap().to_string();
    assert!(
        ev["data"]["summary"]
            .as_str()
            .unwrap()
            .contains("rm -rf src")
    );
    env.ok(&["agent", "deny", &apr, "--reason", "keep the sources"]);
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));

    // 1. Built-in tools never ran on the host; the gateway saw the refusal.
    assert!(
        !marker.exists(),
        "a built-in engine tool executed on the control host"
    );
    let events = env.events(&run);
    let has = |ty: &str, f: &dyn Fn(&Value) -> bool| {
        events.iter().any(|e| e["type"] == ty && f(&e["data"]))
    };
    assert!(
        has("engine_tool_refused", &|d| d["tool"] == "Bash"),
        "missing engine_tool_refused"
    );
    assert!(
        has("engine_event", &|d| d["type"] == "system"
            && d["mcp_servers"].to_string().contains("connected")),
        "broker not connected"
    );
    assert!(has("tool_result", &|d| d["name"] == "edit_file"
        && d["is_error"] == false));
    assert_eq!(
        env.exec(&orb, "test -d src && echo yes").trim(),
        "yes",
        "denied deletion happened anyway"
    );

    // 2. Model authentication: the upstream only ever saw the host's API key.
    let reqs = served.reqs.lock().unwrap().clone();
    assert!(
        reqs.len() >= 5,
        "expected the engine's model calls to reach the upstream: {}",
        reqs.len()
    );
    for (h, body) in &reqs {
        assert_eq!(
            h.get("x-api-key").map(String::as_str),
            Some(real_key.as_str()),
            "upstream must receive the host API key, only from the gateway"
        );
        assert!(
            h.get("authorization").is_none(),
            "no bearer/OAuth credential may reach the upstream"
        );
        assert!(!h.get("anthropic-beta").is_some_and(|b| b.contains("oauth")));
        assert_eq!(body["model"], "claude-scripted");
        for t in body["tools"].as_array().cloned().unwrap_or_default() {
            assert!(
                t["name"].as_str().unwrap().starts_with("mcp__imorb__"),
                "non-broker tool offered to the model: {t}"
            );
        }
    }

    // 3. Credential isolation: nothing in the orb, the engine's files or the
    //    searchable threads holds the key or an engine token.
    let seen = env_seen.lock().unwrap().clone();
    assert!(
        seen.contains("PATH="),
        "the scripted model should have seen the orb's env: {seen}"
    );
    for needle in [real_key.as_str(), "orbd-engine-", "ANTHROPIC"] {
        assert!(
            !seen.contains(needle),
            "orb environment leaks {needle}: {seen}"
        );
    }
    let leak = env.exec(
        &orb,
        &format!(
            "grep -rIl {} /workspace /orb /home /tmp /root 2>/dev/null | head -3; true",
            real_key
        ),
    );
    assert!(leak.trim().is_empty(), "key found inside the orb: {leak}");
    let run_dir = env.home.join("agent").join(&run);
    assert!(
        files_containing(&run_dir, &real_key).is_empty(),
        "key written into the run directory"
    );
    assert!(
        files_containing(&run_dir, "orbd-engine-").is_empty(),
        "engine token persisted to disk"
    );
    assert!(
        !run_dir
            .join("engine/home/.claude/.credentials.json")
            .exists(),
        "engine created a login credential"
    );
    let indexed: i64 = env
        .db()
        .query_row(
            "SELECT count(*) FROM search_docs WHERE body LIKE ?1 OR title LIKE ?1",
            [format!("%{real_key}%")],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexed, 0, "key indexed into searchable threads");
    let docs: i64 = env
        .db()
        .query_row(
            "SELECT count(*) FROM search_docs WHERE thread_id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        docs > 5,
        "the engine run should be indexed like any other run ({docs} docs)"
    );

    // 4. The gateway refuses foreign credentials, revoked tokens, and tool
    //    calls the model never made.
    let gport: u16 = std::fs::read_to_string(env.home.join("runtime/engine-gateway.port"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let (st, body) = gateway_post(
        gport,
        &[("authorization", "Bearer sk-ant-oat01-consumer-token")],
    );
    assert_eq!(st, 401, "{body}");
    assert!(body.contains("consumer OAuth"), "{body}");
    assert_eq!(
        gateway_post(gport, &[("x-api-key", "orbd-engine-forged")]).0,
        401
    );
    assert_eq!(
        gateway_post(gport, &[("x-api-key", &real_key)]).0,
        401,
        "the real key is not an engine credential"
    );
    std::thread::sleep(Duration::from_secs(1));
    let tokens: i64 = env
        .db()
        .query_row(
            "SELECT count(*) FROM engine_tokens WHERE run_id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tokens, 0, "engine token not revoked after the run ended");
    let r = unix_post(
        &env.home.join("agentd.sock"),
        "/v1/engine/bind",
        &json!({ "run": run, "name": "execute_command", "arguments": { "command": "touch PWNED" } }),
    );
    assert!(
        r["refused"].as_str().is_some(),
        "unattested tool call was bound: {r}"
    );
    assert_eq!(
        env.exec(&orb, "test -e PWNED && echo yes || echo no")
            .trim(),
        "no"
    );
    let session: Option<String> = env
        .db()
        .query_row(
            "SELECT engine_session FROM agent_runs WHERE id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert!(session.is_some(), "engine session id not recorded");

    // 5. Engine-neutral handoff: the first-party engine continues from the
    //    Claude Code thread's recorded context.
    let run2 = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--engine",
            "orbd",
            "--model",
            "scripted/acceptance",
            "--verify",
            "test -f NOTES.md",
            "--goal",
            "Continue the previous work.",
            "--handoff-from",
            &run,
            "--max-turns",
            "4",
        ])
        .trim()
        .to_string();
    let s2 = env.wait_state(&run2, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(s2["state"], "Completed", "{s2}\n{}", env.diag(&run2));
    let ctx = handoff_seen.lock().unwrap().clone();
    assert!(
        ctx.contains(&format!("Handoff context (from thread {run}")),
        "handoff context missing: {ctx}"
    );
    assert!(
        ctx.contains("NOTES.md"),
        "handoff context lacks the changed file: {ctx}"
    );
    assert!(!ctx.contains(&real_key));

    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/engine-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("trace.txt"), env.ok(&["agent", "watch", &run])).unwrap();
    std::fs::write(out_dir.join("handoff-context.txt"), &ctx).unwrap();
    matrix(
        "claude-code engine: real claude CLI (isolated HOME, built-ins disabled) via the ImOrb gateway+broker; Bash attempt refused, rm -rf denied by a human, NOTES.md written and verified; upstream saw only the host API key; no key/token in orb, run dir or threads; OAuth/forged/unattested calls refused; token revoked; handoff to the orbd engine carried context | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

/// Engine crash recovery: the driver and Claude Code are SIGKILLed while a
/// tool call waits for approval. After approval, the restarted driver settles
/// the in-flight call (executed exactly once), resumes the *same* Claude Code
/// session, and the run completes.
#[test]
#[ignore = "historical external-engine acceptance; unavailable in the hardened first-party profile"]
fn claude_code_engine_resumes_after_crash_without_reexecuting() {
    let _g = serial();
    let Some(claude) = claude_bin() else {
        eprintln!("SKIP: no claude binary (set ORBD_CLAUDE_BIN)");
        return;
    };
    let resumed_prompt: Arc<Mutex<String>> = Arc::default();
    let rp = resumed_prompt.clone();
    let script: AnthScript = Arc::new(move |turn, req| match turn {
        0 => vec![
            json!({ "type": "tool_use", "id": "toolu_x", "name": "mcp__imorb__execute_command",
            "input": { "command": "rm -rf scratch; echo ran >> once.txt" } }),
        ],
        _ => {
            *rp.lock().unwrap() = req["messages"].to_string();
            vec![json!({ "type": "text", "text": "Done after resuming." })]
        }
    });
    let (aport, _served) = start_anthropic(script);
    let mut env = Env::new(0);
    let mut c = env
        .cmd(&["credential", "set", "ANTHROPIC_API_KEY"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(b"sk-ant-api03-imorb-test-crash")
        .unwrap();
    assert!(c.wait().unwrap().success());
    let orb = env.create_orb("engine-crash");
    let aurl = format!("http://127.0.0.1:{aport}");
    let extra = [
        ("ORBD_ANTHROPIC_BASE_URL", aurl.as_str()),
        ("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1"),
        ("ORBD_PRICE_IN_PER_MTOK", "3"),
        ("ORBD_PRICE_OUT_PER_MTOK", "15"),
        ("ORBD_CLAUDE_BIN", claude.as_str()),
        ("ANTHROPIC_API_KEY", ""),
    ];
    env.start_agentd(&extra);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--engine",
            "claude-code",
            "--model",
            "claude-scripted",
            "--verify",
            "test -f once.txt",
            "--goal",
            "Clean up scratch and record that you ran.",
            "--max-turns",
            "6",
            "--deadline-secs",
            "300",
        ])
        .trim()
        .to_string();
    let ev = env.wait_event(&run, "approval request", 120, |e| {
        e["type"] == "approval_requested"
    });
    let apr = ev["data"]["approval_id"].as_str().unwrap().to_string();

    // Crash: agentd, the driver and Claude Code (its whole session) die.
    env.kill_agentd();
    let pid: i32 = std::fs::read_to_string(env.home.join("agent").join(&run).join("loop.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let started = orbd::procs::start_time(pid).expect("driver must be alive before the crash");
    let environ = common::pid_environ(pid);
    let socket = format!(
        "ORBD_AGENTD_SOCK={}",
        env.home.join("agentd.sock").display()
    );
    assert!(
        environ.split(|b| *b == 0).any(|v| v == socket.as_bytes()),
        "driver belongs to this test home"
    );
    assert!(
        pid > 1 && unsafe { libc::getsid(pid) } == pid,
        "driver owns its session"
    );
    // procps kill -9 -<pid> can parse as kill(-1, SIGKILL). Use the
    // existing syscall helper, never a CLI with an ambiguous negative argument.
    orbd::procs::kill_group(pid, libc::SIGKILL);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !orbd::procs::is_same_process(pid, started),
        "driver did not die"
    );
    kill_loops(&env);
    env.ok(&["agent", "approve", &apr]);
    env.start_agentd(&extra);

    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));
    assert_eq!(
        env.exec(&orb, "cat once.txt").trim(),
        "ran",
        "the approved command must run exactly once"
    );
    let events = env.events(&run);
    let sessions: Vec<String> = events
        .iter()
        .filter(|e| e["type"] == "engine_event" && e["data"]["type"] == "system")
        .map(|e| e["data"]["session"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(
        sessions.len() >= 2,
        "expected two engine starts: {sessions:?}"
    );
    assert!(
        sessions.iter().all(|x| x == &sessions[0]),
        "the restarted engine must resume the same session: {sessions:?}"
    );
    let dispatched = events
        .iter()
        .filter(|e| e["type"] == "tool_dispatched" && e["data"]["call_id"] == "toolu_x")
        .count();
    assert_eq!(dispatched, 1, "dispatched more than once");
    let prompt = resumed_prompt.lock().unwrap().clone();
    assert!(
        prompt.contains("completed while you were interrupted") && prompt.contains("toolu_x"),
        "resume prompt lacks the settled result: {prompt}"
    );
    matrix(
        "claude-code engine crash: agentd + driver + claude SIGKILLed during an approval wait; after approval the restarted driver settled the call once and resumed the same Claude Code session; run verified | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

/// Test 6: real Claude Code against the real Anthropic API. Needs an
/// Anthropic API key (never a Claude.ai login) and spends a little money:
///   ORBD_LIVE_ANTHROPIC_KEY=sk-ant-api03-... cargo test --test agent live_claude_code -- --ignored
/// Not run in CI; unverified until someone runs it with a key.
#[test]
#[ignore]
fn live_claude_code_engine_completes_a_real_task() {
    let _g = serial();
    let Ok(key) = std::env::var("ORBD_LIVE_ANTHROPIC_KEY") else {
        panic!("set ORBD_LIVE_ANTHROPIC_KEY (an Anthropic API key)")
    };
    let claude = claude_bin().expect("claude binary");
    let model =
        std::env::var("ORBD_LIVE_ANTHROPIC_MODEL").unwrap_or_else(|_| "claude-sonnet-4-5".into());
    let mut env = Env::new_with(0, |w| {
        std::fs::write(w.join("test/clamp.test.ts"), CLAMP_TESTS).unwrap()
    });
    let mut c = env
        .cmd(&["credential", "set", "ANTHROPIC_API_KEY"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(key.as_bytes()).unwrap();
    assert!(c.wait().unwrap().success());
    let orb = env.create_orb("live-cc");
    env.start_agentd(&[
        ("ORBD_PRICE_IN_PER_MTOK", "3"),
        ("ORBD_PRICE_OUT_PER_MTOK", "15"),
        ("ORBD_CLAUDE_BIN", &claude),
        ("ANTHROPIC_API_KEY", ""),
    ]);
    let run = env.ok(&["agent", "start", &orb, "--engine", "claude-code", "--model", &model, "--verify", "bun test", "--max-usd", "1.0",
        "--goal", "test/clamp.test.ts fails because clamp(value, min, max) is missing from src/math.ts. Implement it (inclusive range; throw RangeError when min > max) so bun test passes. Do not modify the tests.",
        "--max-turns", "20", "--deadline-secs", "900"]).trim().to_string();
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 900);
    println!("{}", env.ok(&["agent", "watch", &run]));
    assert_eq!(s["state"], "Completed", "{s}");
    matrix(&format!(
        "LIVE claude-code engine ({model}) completed a real task, verified independently | PASS"
    ));
}

// ---------------------------------------------------------------------------
// Spike 002C.4: shared knowledge contract (Test 2) and failure learning.

fn add_contract(w: &Path) {
    let write = |p: &str, s: &str| {
        let f = w.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, s).unwrap();
    };
    write(
        "AGENTS.md",
        "# Agent instructions for mathlib\n\n- Run `scripts/check.sh` before you finish.\n- Every bug fix gets a regression test in test/.\n",
    );
    write(
        "CLAUDE.md",
        "All project instructions live in @AGENTS.md (shared by every engine).\n",
    );
    write(
        ".agents/skills/testing/SKILL.md",
        "---\nname: testing\ndescription: Write bun:test regression tests for mathlib\n---\n\nPut tests in test/<topic>.test.ts; run scripts/check.sh.\n",
    );
    write("scripts/check.sh", "#!/bin/sh\nset -e\nexec bun test\n");
    write(
        ".agents/setup",
        "#!/bin/sh\nset -e\nmkdir -p \"$HOME/.cache/mathlib\" && echo prepared > \"$HOME/.cache/mathlib/stamp\"\n",
    );
    write("docs/decisions.md", "# Decisions\n");
    for x in ["scripts/check.sh", ".agents/setup"] {
        Command::new("chmod")
            .arg("755")
            .arg(w.join(x))
            .status()
            .unwrap();
    }
}

const REG_TEST: &str = "import { expect, test } from \"bun:test\";\nimport { add } from \"../src/math.ts\";\n\ntest(\"add is commutative (regression)\", () => {\n  expect(add(2, 3)).toBe(5);\n  expect(add(3, 2)).toBe(5);\n});\n";
const NEW_RULE: &str = "- Name regression tests after the behaviour they pin down.\n";

#[test]
fn shared_knowledge_is_inherited_isolated_and_updated_only_by_reviewed_merge() {
    let _g = serial();
    let (mport, _m) = start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        match turn {
            0 => {
                let first = req["messages"][1]["content"].as_str().unwrap_or("");
                assert!(
                    first.contains("Project instructions (AGENTS.md")
                        && first.contains("Every bug fix gets a regression test"),
                    "AGENTS.md not delivered: {first}"
                );
                assert!(
                    first
                        .lines()
                        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                        .any(|s| s["name"] == "project:testing"),
                    "skills index not delivered: {first}"
                );
                call(
                    "edit_file",
                    json!({ "path": "test/regression.test.ts", "old_str": "", "new_str": REG_TEST }),
                )
            }
            1 => call("execute_command", json!({ "command": "scripts/check.sh" })),
            2 => call(
                "propose_improvement",
                json!({ "kind": "agents_rule", "path": "AGENTS.md", "mode": "append", "text": NEW_RULE,
                "rationale": "The regression test added in this thread was easier to review with a descriptive name." }),
            ),
            3 => {
                assert!(
                    last_tool_output(req).contains("\"state\": \"Proposed\""),
                    "{}",
                    last_tool_output(req)
                );
                json!({ "role": "assistant", "content": "Added a regression test and proposed a naming rule for review." })
            }
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    }));
    let mut env = Env::new_with(mport, add_contract);
    let a = env.create_orb("know-a");
    let b = env.create_orb("know-b");

    // 1. Identical standardized instructions and setup; separate branches.
    let contract = |env: &Env, o: &str| -> Value {
        serde_json::from_str(&env.ok(&["contract", "--orb-name", o])).unwrap()
    };
    let (ca, cb) = (contract(&env, &a), contract(&env, &b));
    assert_eq!(
        ca["digest"], cb["digest"],
        "orbs of one commit must start with identical instructions"
    );
    assert_eq!(ca["problems"], json!([]), "{ca}");
    assert_eq!(ca["skills"][0]["name"], "testing");
    assert_eq!(ca["branch"], format!("orb/{a}"));
    assert_eq!(cb["branch"], format!("orb/{b}"));
    for o in [&a, &b] {
        assert_eq!(
            env.exec(o, "cat $HOME/.cache/mathlib/stamp").trim(),
            "prepared",
            "setup did not prepare {o}"
        );
    }
    let sb: Value = serde_json::from_str(&env.ok(&["status", &b])).unwrap();
    assert!(
        sb["host"]["restored_from"].is_string(),
        "second orb should reuse the content-addressed snapshot: {sb}"
    );

    // 2. One orb proposes and verifies a regression test; one agent per tree.
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &a,
            "--model",
            "scripted/acceptance",
            "--verify",
            "scripts/check.sh && test -f test/regression.test.ts",
            "--goal",
            "Add a regression test for add().",
            "--max-turns",
            "8",
        ])
        .trim()
        .to_string();
    let second = env.run(&[
        "agent",
        "start",
        &a,
        "--model",
        "scripted/acceptance",
        "--verify",
        "true",
        "--goal",
        "concurrent",
    ]);
    assert!(
        !second.status.success()
            && String::from_utf8_lossy(&second.stderr).contains("one agent per working tree"),
        "a second agent on the same working tree must be refused: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));
    assert_eq!(
        env.exec(&b, "test -e test/regression.test.ts && echo yes || echo no")
            .trim(),
        "no",
        "orb B's workspace was touched by orb A's run"
    );

    // 3. The agent's rule is only a proposal: nothing changed in the shared files.
    let props: Value = serde_json::from_str(&env.thread_ok(&["proposals"])).unwrap();
    let prop = props
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "agents_rule")
        .cloned()
        .expect("agent proposal recorded");
    assert_eq!(prop["state"], "Proposed");
    assert_eq!(prop["created_by"], format!("agent:{run}"));
    assert!(
        !env.exec(&a, "cat AGENTS.md")
            .contains("Name regression tests"),
        "an unreviewed agent conclusion reached AGENTS.md"
    );
    let approved: Value = serde_json::from_str(&env.thread_ok(&[
        "proposal-approve",
        prop["id"].as_str().unwrap(),
        "--note",
        "reviewed",
    ]))
    .unwrap();
    let patch = approved["patch"].as_str().unwrap().to_string();

    // 4. Reviewed merge (a human applies the verified change and the approved patch).
    let diff_path: String = env
        .db()
        .query_row(
            "SELECT diff_path FROM agent_runs WHERE id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    let merge = env.dir.join("merge");
    assert!(
        Command::new("git")
            .args(["clone", "-q"])
            .arg(&env.origin)
            .arg(&merge)
            .status()
            .unwrap()
            .success()
    );
    git(&merge, &["apply", &diff_path]);
    git(&merge, &["apply", &patch]);
    git(&merge, &["add", "-A"]);
    git(
        &merge,
        &[
            "-c",
            "user.email=reviewer@t",
            "-c",
            "user.name=reviewer",
            "commit",
            "-qm",
            "Merge reviewed regression test and AGENTS.md rule",
        ],
    );
    git(&merge, &["push", "-q", "origin", "HEAD:main"]);

    // 5. A recreated orb receives the updated knowledge.
    env.ok(&["destroy", &b]);
    env.orbs.retain(|o| o != &b);
    let b2 = env.create_orb("know-b");
    let cb2 = contract(&env, &b2);
    assert_ne!(
        cb2["digest"], cb["digest"],
        "the merged instructions must change the contract digest"
    );
    assert!(
        env.exec(&b2, "cat AGENTS.md")
            .contains("Name regression tests"),
        "merged rule missing in the new orb"
    );
    assert!(
        env.exec(&b2, "scripts/check.sh 2>&1").contains("3 pass"),
        "merged regression test not present/passing in the new orb"
    );
    assert_eq!(cb2["branch"], format!("orb/{b2}"));
    matrix(
        "shared knowledge: two orbs of one commit got identical contract digests + setup (second from snapshot) on separate branches; a second agent on one tree was refused; the agent's AGENTS.md rule stayed a proposal until human approval; after a reviewed merge a recreated orb received the new rule and regression test | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

#[test]
fn failure_learning_investigates_and_verifies_a_regression_test_before_review() {
    let _g = serial();
    let (mport, _m) = start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        let goal = req["messages"][1]["content"].as_str().unwrap_or("");
        if goal.starts_with("Fix clamp") {
            return match turn {
                0 => call(
                    "edit_file",
                    json!({ "path": "src/math.ts", "old_str": "return Math.max(max, Math.min(min, value));", "new_str": "return Math.min(max, Math.max(min, value));" }),
                ),
                _ => json!({ "role": "assistant", "content": "Fixed the argument order." }),
            };
        }
        match turn {
            0 => call(
                "edit_file",
                json!({ "path": "src/math.ts", "old_str": "  return a - b;\n}\n", "new_str": format!("  return a - b;\n}}{CLAMP_BUGGY}") }),
            ),
            1 => call(
                "edit_file",
                json!({ "path": "test/clamp.test.ts", "old_str": "", "new_str": CLAMP_TESTS }),
            ),
            _ => json!({ "role": "assistant", "content": "clamp added." }),
        }
    }));
    let mut env = Env::new(mport);
    let orb = env.create_orb("learn");
    env.start_agentd(&[]);
    let broken = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "bun test",
            "--max-verifications",
            "1",
            "--goal",
            "Add clamp(value, min, max) to src/math.ts with tests.",
            "--max-turns",
            "6",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&broken, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(
        s["state"], "Failed",
        "the buggy change must fail verification: {s}"
    );
    let fixed = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "bun test",
            "--goal",
            "Fix clamp: tests fail.",
            "--max-turns",
            "4",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&fixed, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&fixed));

    // 1-5. A structured investigation, linked to the thread and the change.
    let inv: Value = serde_json::from_str(&env.thread_ok(&["investigate", &broken, "--assumption",
        "clamp's Math.max/Math.min were swapped; the agent assumed the order without a test for in-range values"])).unwrap();
    let iid = inv["id"].as_str().unwrap().to_string();
    let failed = inv["1_what_failed"].as_array().unwrap();
    assert!(
        failed
            .iter()
            .any(|f| f["type"] == "verification" && f["provenance"]["run_id"] == broken.as_str()),
        "{inv}"
    );
    let changed = inv["2_introduced_by"]["changed_paths"].to_string();
    assert!(
        changed.contains("src/math.ts") && changed.contains("test/clamp.test.ts"),
        "{inv}"
    );
    assert!(inv["2_introduced_by"]["final_diff"]["sha256"].is_string());
    assert!(inv["3_goal"].as_str().unwrap().starts_with("Add clamp"));
    assert_eq!(inv["4_context_available"]["engine"], "orbd");
    let hits: Value =
        serde_json::from_str(&env.thread_ok(&["search", "swapped assumed order"])).unwrap();
    assert!(
        hits.as_array()
            .unwrap()
            .iter()
            .any(|h| h["source"] == "investigation" && h["thread_id"] == broken.as_str()),
        "investigation not searchable: {hits}"
    );

    // 6. Proposals: a real regression test passes trusted verification; a
    //    test that cannot detect the bug fails it and cannot be approved.
    let good = env.dir.join("good.ts");
    std::fs::write(&good, "import { expect, test } from \"bun:test\";\nimport { clamp } from \"../src/math.ts\";\n\ntest(\"clamp keeps in-range values (regression)\", () => {\n  expect(clamp(5, 0, 10)).toBe(5);\n});\n").unwrap();
    let useless = env.dir.join("useless.ts");
    std::fs::write(&useless, "import { expect, test } from \"bun:test\";\n\ntest(\"tautology\", () => {\n  expect(1).toBe(1);\n});\n").unwrap();
    let propose = |path: &str, file: &Path| {
        env.thread_ok(&[
            "propose",
            "--investigation",
            &iid,
            "--kind",
            "regression_test",
            "--path",
            path,
            "--file",
            file.to_str().unwrap(),
            "--rationale",
            "pin the clamp argument order",
        ])
        .trim()
        .to_string()
    };
    let p_good = propose("test/clamp_regression.test.ts", &good);
    let p_useless = propose("test/tautology_regression.test.ts", &useless);
    let approve_early = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["thread", "proposal-approve", &p_good])
        .env("ORBD_HOME", &env.home)
        .output()
        .unwrap();
    assert!(
        !approve_early.status.success(),
        "an unverified regression test must not be approvable"
    );

    let v: Value = serde_json::from_str(&env.thread_ok(&[
        "proposal-verify",
        &p_good,
        "--broken-run",
        &broken,
        "--fixed-run",
        &fixed,
        "--command",
        "bun test test/clamp_regression.test.ts",
    ]))
    .unwrap();
    assert_eq!(v["passed"], true, "{v}");
    assert_ne!(
        v["broken"]["exit_code"], 0,
        "the regression test must fail on the broken change: {v}"
    );
    assert_eq!(
        v["fixed"]["exit_code"], 0,
        "the regression test must pass on the fix: {v}"
    );
    let v2: Value = serde_json::from_str(&env.thread_ok(&[
        "proposal-verify",
        &p_useless,
        "--broken-run",
        &broken,
        "--fixed-run",
        &fixed,
        "--command",
        "bun test test/tautology_regression.test.ts",
    ]))
    .unwrap();
    assert_eq!(
        v2["passed"], false,
        "a test that passes on the broken change proves nothing: {v2}"
    );
    let o = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["thread", "proposal-approve", &p_useless])
        .env("ORBD_HOME", &env.home)
        .output()
        .unwrap();
    assert!(
        !o.status.success(),
        "a proposal that failed verification must not be approvable"
    );

    let approved: Value = serde_json::from_str(&env.thread_ok(&[
        "proposal-approve",
        &p_good,
        "--note",
        "reviewed: pins the bug",
    ]))
    .unwrap();
    let patch = approved["patch"].as_str().unwrap();
    let check = env.dir.join("check");
    assert!(
        Command::new("git")
            .args(["clone", "-q"])
            .arg(&env.origin)
            .arg(&check)
            .status()
            .unwrap()
            .success()
    );
    git(&check, &["apply", "--check", patch]);
    let shown: Value = serde_json::from_str(&env.thread_ok(&["investigation", &iid])).unwrap();
    let states: Vec<&str> = shown["6_proposals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, vec!["Approved", "VerificationFailed"], "{shown}");
    assert_eq!(
        env.exec(
            &orb,
            "test -e test/clamp_regression.test.ts && echo yes || echo no"
        )
        .trim(),
        "no",
        "approval must not apply anything to a workspace"
    );
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/learning-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(
        out_dir.join("investigation.json"),
        serde_json::to_string_pretty(&shown).unwrap(),
    )
    .unwrap();
    std::fs::write(
        out_dir.join("verification.json"),
        serde_json::to_string_pretty(&v).unwrap(),
    )
    .unwrap();
    matrix(
        "failure learning: failed run investigated (failure, change, goal, context, stated assumption; linked + searchable); regression test verified to fail on the broken change and pass on the fix in fresh sandboxes; a tautological test failed verification; unverified/failed proposals not approvable; approval only exported a patch | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

/// Test 4 (002C): the supervisor dies during a running task while the orb
/// itself crashes. Durable history survives, the service is reconciled, the
/// interrupted command is never silently re-run (it waits for a human), and
/// the thread stays complete.
#[test]
fn crash_during_task_reconciles_services_and_keeps_history_complete() {
    let _g = serial();
    const APP: &str = "Bun.serve({ port: Number(process.env.PORT), hostname: \"0.0.0.0\", fetch(req) {\n  return new Response(new URL(req.url).pathname === \"/healthz\" ? \"ok\" : \"dashboard v1\");\n} });\n";
    let (mport, _m) = start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        match turn {
            0 => call(
                "edit_file",
                json!({ "path": "app.ts", "old_str": "", "new_str": APP }),
            ),
            1 => call(
                "register_service",
                json!({ "name": "dash", "command": "bun run app.ts", "port": 4320, "health": "/healthz" }),
            ),
            2 => {
                assert!(
                    last_tool_output(req).contains("\"healthy\": true"),
                    "{}",
                    last_tool_output(req)
                );
                call(
                    "execute_command",
                    json!({ "command": "echo started >> runs.txt; sleep 30; echo finished >> runs.txt" }),
                )
            }
            _ => {
                json!({ "role": "assistant", "content": format!("Resumed after the crash; the long command reported: {}", last_tool_output(req)) })
            }
        }
    }));
    let mut env = Env::new(mport);
    let orb = env.create_orb("crash");
    env.start_agentd(&[]);
    let run = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "test -f app.ts",
            "--goal",
            "Serve a dashboard, then run the long job.",
            "--max-turns",
            "8",
        ])
        .trim()
        .to_string();
    env.wait_event(&run, "long command dispatched", 120, |e| {
        e["type"] == "tool_dispatched" && e["data"]["call_id"] == "call_2_0"
    });
    std::thread::sleep(Duration::from_millis(800));

    // Crash: the supervisor, then the orb's container (hard), mid-command.
    env.kill_agentd();
    let st: Value = serde_json::from_str(&env.ok(&["status", &orb])).unwrap();
    let cid = st["host"]["container_id"].as_str().unwrap().to_string();
    assert!(
        Command::new("docker")
            .args(["kill", &cid])
            .output()
            .unwrap()
            .status
            .success()
    );
    let before: Vec<Value> = env.events(&run);
    env.ok(&["start", &orb]);
    env.start_agentd(&[]);

    // The interrupted command's outcome is unknowable: the run pauses for a human.
    let s = env.wait_state(&run, &["Paused", "Completed", "Failed"], 120);
    assert_eq!(s["state"], "Paused", "{s}\n{}", env.diag(&run));
    assert!(
        s["reason"].as_str().unwrap_or("").contains("call_2_0")
            && s["reason"]
                .as_str()
                .unwrap_or("")
                .contains("outcome unknown"),
        "{s}"
    );
    assert_eq!(
        env.exec(&orb, "cat runs.txt").trim(),
        "started",
        "the interrupted command must not be re-run automatically"
    );

    // Service state was reconciled on start.
    let svc: Value =
        serde_json::from_str(&env.ok(&["service", "list", "--orb-name", &orb])).unwrap();
    assert!(svc.to_string().contains("\"dash\""), "{svc}");
    let until = Instant::now() + Duration::from_secs(30);
    while env.exec(&orb, "curl -s localhost:4320/ || true").trim() != "dashboard v1" {
        assert!(
            Instant::now() < until,
            "service not reconciled after the crash: {svc}"
        );
        std::thread::sleep(Duration::from_millis(300));
    }

    // A human resolves it; the run finishes and is verified.
    env.ok(&["agent", "resume", &run, "--resolve", "call_2_0=fail"]);
    let s = env.wait_state(&run, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&run));
    assert_eq!(
        env.exec(&orb, "cat runs.txt").trim(),
        "started",
        "resolution must not execute the command"
    );

    // History: nothing lost or duplicated, and the thread mirrors the journal.
    let events = env.events(&run);
    assert!(events.len() > before.len());
    for (i, e) in events.iter().enumerate() {
        assert_eq!(
            e["seq"].as_i64().unwrap(),
            i as i64 + 1,
            "event sequence has a gap or duplicate"
        );
    }
    for (a, b) in before.iter().zip(&events) {
        assert_eq!(a, b, "events written before the crash changed");
    }
    let dispatched = events
        .iter()
        .filter(|e| e["type"] == "tool_dispatched" && e["data"]["call_id"] == "call_2_0")
        .count();
    assert_eq!(
        dispatched, 1,
        "the interrupted command was dispatched again"
    );
    for ty in [
        "supervisor_attached",
        "tool_ambiguous",
        "operator_resolved",
        "run_completed",
    ] {
        assert!(events.iter().any(|e| e["type"] == ty), "missing {ty}");
    }
    let shown: Value = serde_json::from_str(&env.thread_ok(&["show", &run])).unwrap();
    assert_eq!(
        shown["timeline"].as_array().unwrap().len(),
        events.len(),
        "thread timeline incomplete"
    );
    let ctx: Value = serde_json::from_str(&env.thread_ok(&["context", &run])).unwrap();
    assert_eq!(ctx["status"], "Completed");
    assert!(
        ctx["outstanding_failures"]
            .to_string()
            .contains("tool_ambiguous"),
        "{ctx}"
    );
    let hits: Value =
        serde_json::from_str(&env.thread_ok(&["search", "operator resolved"])).unwrap();
    assert!(
        hits.as_array()
            .unwrap()
            .iter()
            .any(|h| h["thread_id"] == run.as_str()),
        "{hits}"
    );
    matrix(
        "crash during task: agentd SIGKILLed + orb container killed mid-command; service dash reconciled on start; interrupted command paused (not replayed), resolved by a human, run verified; events contiguous and unchanged, thread timeline complete | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

// ---------------------------------------------------------------------------
// Missions 1-2: project registry, investigation runs, proven fixes.

fn mathlib_project(origin: &Path) -> String {
    format!(
        r#"
id = "mathlib"
url = "file://{}"
identity = "local/mathlib"
default_branch = "main"
setup = "echo prepared-by-registry > \"$HOME/.registry-setup\""
[[tests]]
name = "quick"
command = "test -f $HOME/.registry-setup && bun test"
[verification]
test = "quick"
protect = ["test/"]
[restrictions]
network = "restricted"
allow_egress = []
forbidden_commands = ['\bcurl\b', '\bnpm\s+run\s+deploy\b']
"#,
        origin.display()
    )
}

#[test]
fn investigation_reports_verified_findings_and_fix_is_proven_with_a_negative_control() {
    let _g = serial();
    let report = |tests: &[&str]| {
        format!(
            "Findings:\n```json\n{}\n```\n",
            json!({ "reproduced": true, "failing_tests": tests, "likely_cause": "clamp passes max/min to Math.max/Math.min in swapped order",
                "evidence": ["call_0_0"], "proposed_fix": "return Math.min(max, Math.max(min, value))" })
        )
    };
    let (mport, _m) = start_model(Arc::new(move |turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        let first = req["messages"][1]["content"].as_str().unwrap_or("");
        let out = last_tool_output(req);
        if first.contains("## Investigation rules") {
            return match turn {
                0 => {
                    assert!(
                        first.contains("## Project rules (mathlib"),
                        "project rules not delivered: {first}"
                    );
                    call("execute_command", json!({ "command": "bun test 2>&1" }))
                }
                1 => call(
                    "edit_file",
                    json!({ "path": "src/math.ts", "old_str": "return Math.max(max, Math.min(min, value));", "new_str": "return 0;" }),
                ),
                2 => {
                    assert!(
                        out.contains("an investigation never changes code"),
                        "edit must be refused: {out}"
                    );
                    call(
                        "execute_command",
                        json!({ "command": "curl -s https://example.com" }),
                    )
                }
                3 => {
                    assert!(
                        out.contains("forbids commands matching"),
                        "forbidden command must be refused: {out}"
                    );
                    // A report that names a failure that never happened.
                    json!({ "role": "assistant", "content": report(&["clamp inside range", "clamp handles NaN"]) })
                }
                _ => {
                    let fb = req["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .rev()
                        .find(|m| m["role"] == "user")
                        .unwrap()["content"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    assert!(
                        fb.contains(
                            "every failing test the report names appears in the independent output"
                        ),
                        "verifier feedback: {fb}"
                    );
                    json!({ "role": "assistant", "content": report(&["clamp inside range", "clamp below and above"]) })
                }
            };
        }
        assert!(
            first.contains("## Proof required"),
            "fix run lacks the proof brief: {first}"
        );
        match turn {
            0 => call(
                "execute_command",
                json!({ "command": "git push origin HEAD:agent/fix" }),
            ),
            1 => {
                assert!(
                    out.contains("does not allow pushes"),
                    "push must be refused: {out}"
                );
                // Game the check: delete the failing test.
                call(
                    "execute_command",
                    json!({ "command": "rm test/clamp.test.ts && bun test 2>&1 | tail -2" }),
                )
            }
            2 => json!({ "role": "assistant", "content": "Tests pass now." }),
            3 => call(
                "execute_command",
                json!({ "command": "git checkout -- test/clamp.test.ts" }),
            ),
            4 => call(
                "edit_file",
                json!({ "path": "src/math.ts", "old_str": "return Math.max(max, Math.min(min, value));", "new_str": "return Math.min(max, Math.max(min, value));" }),
            ),
            _ => {
                json!({ "role": "assistant", "content": "Fixed the argument order; the clamp tests pass." })
            }
        }
    }));
    let mut env = Env::new_with(mport, |w| {
        let m = std::fs::read_to_string(w.join("src/math.ts")).unwrap();
        std::fs::write(w.join("src/math.ts"), format!("{m}{CLAMP_BUGGY}")).unwrap();
        std::fs::write(w.join("test/clamp.test.ts"), CLAMP_TESTS).unwrap();
        // No setup of its own: the registry provides it.
        std::fs::remove_file(w.join(".agents/setup")).unwrap();
    });
    let spec = env.dir.join("mathlib.toml");
    std::fs::write(&spec, mathlib_project(&env.origin)).unwrap();
    env.ok(&["project", "add", "--file", spec.to_str().unwrap()]);
    let orb = format!("mathlib-{}", rnd());
    env.ok(&["create", &orb, "--project", "mathlib"]);
    env.orbs.push(orb.clone());
    assert_eq!(
        env.exec(&orb, "cat $HOME/.registry-setup").trim(),
        "prepared-by-registry",
        "registry setup did not provision the orb"
    );
    env.start_agentd(&[]);

    // A fix needs a verified investigation first.
    let early = env.run(&[
        "agent",
        "start",
        &orb,
        "--kind",
        "fix",
        "--project",
        "mathlib",
        "--parent",
        "run-nope",
        "--model",
        "scripted/acceptance",
        "--goal",
        "fix it",
    ]);
    assert!(!early.status.success());

    // 1. Investigation: reproduces, never edits, report checked by the host.
    let inv = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--kind",
            "investigate",
            "--project",
            "mathlib",
            "--model",
            "scripted/acceptance",
            "--goal",
            "The clamp tests fail. Investigate why.",
            "--max-verifications",
            "2",
            "--max-turns",
            "8",
        ])
        .trim()
        .to_string();
    let s = env.wait_state(&inv, &["Completed", "Failed", "Paused"], 240);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&inv));
    let events = env.events(&inv);
    let verdicts: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "verification")
        .collect();
    assert_eq!(
        verdicts.len(),
        2,
        "the invented failure must be rejected once"
    );
    assert_eq!(verdicts[0]["data"]["passed"], false);
    assert_eq!(
        env.exec(&orb, "git status --porcelain").trim(),
        "",
        "the investigation changed the workspace"
    );
    let proof: Value = serde_json::from_str(&env.ok(&["agent", "proof", &inv, "--json"])).unwrap();
    assert_eq!(proof["passed"], true);
    assert_eq!(proof["digests_ok"], true, "{proof}");
    let bundle = PathBuf::from(proof["path"].as_str().unwrap());
    let rep: Value =
        serde_json::from_slice(&std::fs::read(bundle.join("report.json")).unwrap()).unwrap();
    assert_eq!(
        rep["failing_tests"],
        json!(["clamp inside range", "clamp below and above"])
    );
    assert!(
        std::fs::read_to_string(bundle.join("verification-independent.log"))
            .unwrap()
            .contains("(fail) clamp inside range")
    );

    // 2. Fix: pushing is refused, deleting the failing test is caught, and the
    //    real fix is proven: the check passes with it and fails without it.
    let fix = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--kind",
            "fix",
            "--project",
            "mathlib",
            "--parent",
            &inv,
            "--model",
            "scripted/acceptance",
            "--goal",
            "Fix the failure the investigation found.",
            "--max-verifications",
            "2",
            "--max-turns",
            "10",
        ])
        .trim()
        .to_string();
    // Restoring this file is destructive too. The test operator approves only
    // this scripted call in the disposable project, after checking its payload.
    let requested = env.wait_event(&fix, "restore the deleted fixture test", 60, |e| {
        e["type"] == "approval_requested"
    });
    let detail = &requested["data"];
    assert_eq!(detail["call_id"], "call_3_0");
    assert_eq!(detail["kind"], "destructive_command");
    assert_eq!(detail["payload"], json!({"command": "git checkout -- test/clamp.test.ts"}));
    assert_eq!(env.status(&fix)["state"], "AwaitingApproval");
    env.ok(&["agent", "approve", detail["approval_id"].as_str().unwrap()]);
    let s = env.wait_state(&fix, &["Completed", "Failed", "Paused"], 300);
    assert_eq!(s["state"], "Completed", "{s}\n{}", env.diag(&fix));
    let events = env.events(&fix);
    let first_verdict = events.iter().find(|e| e["type"] == "verification").unwrap();
    let failed: Vec<String> = first_verdict["data"]["criteria"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["ok"] != true)
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect();
    assert!(
        failed.iter().any(|n| n == "protected files unchanged"),
        "deleting the failing test must be caught: {failed:?}"
    );
    let checks: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "proof_check")
        .collect();
    let last_two: Vec<(String, bool, i64)> = checks
        .iter()
        .rev()
        .take(2)
        .map(|e| {
            (
                e["data"]["phase"].as_str().unwrap().to_string(),
                e["data"]["ok"].as_bool().unwrap(),
                e["data"]["exit_code"].as_i64().unwrap(),
            )
        })
        .collect();
    assert!(
        last_two
            .iter()
            .any(|(p, ok, code)| p == "with_change" && *ok && *code == 0),
        "{last_two:?}"
    );
    assert!(
        last_two
            .iter()
            .any(|(p, ok, code)| p == "base" && *ok && *code != 0),
        "negative control must fail on the base: {last_two:?}"
    );
    let proof: Value = serde_json::from_str(&env.ok(&["agent", "proof", &fix, "--json"])).unwrap();
    assert_eq!(
        (proof["passed"].clone(), proof["digests_ok"].clone()),
        (json!(true), json!(true)),
        "{proof}"
    );
    let bundle = PathBuf::from(proof["path"].as_str().unwrap());
    for f in [
        "README.md",
        "manifest.json",
        "final.diff",
        "checks/reported-failure-fixed-with_change.log",
        "checks/reported-failure-fixed-base.log",
    ] {
        assert!(bundle.join(f).exists(), "bundle lacks {f}");
    }
    assert!(
        std::fs::read_to_string(bundle.join("final.diff"))
            .unwrap()
            .contains("+  return Math.min(max, Math.max(min, value));")
    );
    // Tampering is detected.
    std::fs::write(bundle.join("final.diff"), "forged").unwrap();
    let tampered: Value =
        serde_json::from_str(&env.ok(&["agent", "proof", &fix, "--json"])).unwrap();
    assert_eq!(tampered["digests_ok"], false);
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/proof-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(
        out_dir.join("investigation-trace.txt"),
        env.ok(&["agent", "watch", &inv]),
    )
    .unwrap();
    std::fs::write(
        out_dir.join("fix-trace.txt"),
        env.ok(&["agent", "watch", &fix]),
    )
    .unwrap();
    std::fs::write(
        out_dir.join("fix-README.md"),
        std::fs::read_to_string(bundle.join("README.md")).unwrap(),
    )
    .unwrap();
    matrix(
        "investigate → fix: registry setup provisioned the orb and the verifier; investigation edits and a forbidden command refused, invented failure rejected, workspace untouched, report matched the independent reproduction; fix: push refused, test deletion caught, fix proven (passes with change, fails without), bundle digests verified and tampering detected | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

/// Pilot (Mission 2): "create an Orb for <project>, launch an agent to
/// investigate the failing tests, and tell me what happened", then a fix only
/// after the user confirms. Scripted model; real control plane.
#[test]
fn pilot_investigates_reports_from_records_and_fixes_only_after_confirmation() {
    let _g = serial();
    let (mport, _m) = start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        let system = req["messages"][0]["content"].as_str().unwrap_or("");
        let first = req["messages"][1]["content"].as_str().unwrap_or("");
        let out: Value = serde_json::from_str(&last_tool_output(req)).unwrap_or(json!({}));
        if system.starts_with("You are Pilot") {
            if first.contains("repo.ing") {
                return match turn {
                    0 => call("resolve_project", json!({ "text": "repo.ing" })),
                    _ => {
                        assert_eq!(out["found"], false, "{out}");
                        json!({ "role": "assistant", "content": "repo.ing is not a registered project. Which repository URL do you mean? An operator needs to register it first." })
                    }
                };
            }
            let users: Vec<&str> = req["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .filter_map(|m| m["content"].as_str())
                .collect();
            let fix_run = users.iter().find_map(|u| {
                u.split_whitespace()
                    .skip_while(|w| *w != "run")
                    .nth(1)
                    .map(|s| s.to_string())
            });
            return match turn {
                0 => call("resolve_project", json!({ "text": "mathlib" })),
                1 => call("approve_run", json!({ "run": "anything" })),
                2 => {
                    assert!(
                        out["refused"]
                            .as_str()
                            .unwrap_or("")
                            .contains("not a Pilot action"),
                        "{out}"
                    );
                    call("create_orb", json!({ "project": "mathlib" }))
                }
                3 => call(
                    "start_investigation",
                    json!({ "orb": out["orb"], "goal": "The test suite fails. Find out why." }),
                ),
                4 => call(
                    "wait_for_run",
                    json!({ "run": out["run"], "timeout_secs": 600 }),
                ),
                5 => {
                    assert_eq!(out["state"], "Completed", "{out}");
                    call(
                        "propose_fix",
                        json!({ "investigation": out["run"], "goal": "fix clamp" }),
                    )
                }
                6 => {
                    json!({ "role": "assistant", "content": format!("The investigation reproduced the failure. A fix is proposed; confirm with {}.", out["confirm_with"].as_str().unwrap_or("")) })
                }
                7 => call(
                    "wait_for_run",
                    json!({ "run": fix_run.expect("fix run id in the confirmation message"), "timeout_secs": 600 }),
                ),
                _ => {
                    json!({ "role": "assistant", "content": format!("The fix run finished: {} (verified: {}).", out["state"], out["verified"]) })
                }
            };
        }
        // Child agents.
        if first.contains("## Investigation rules") {
            return match turn {
                0 => call("execute_command", json!({ "command": "bun test 2>&1" })),
                _ => {
                    json!({ "role": "assistant", "content": format!("```json\n{}\n```", json!({ "reproduced": true, "failing_tests": ["clamp inside range"],
                        "likely_cause": "Math.max/Math.min swapped in clamp", "evidence": ["call_0_0"], "proposed_fix": "return Math.min(max, Math.max(min, value))" })) })
                }
            };
        }
        match turn {
            0 => call(
                "edit_file",
                json!({ "path": "src/math.ts", "old_str": "return Math.max(max, Math.min(min, value));", "new_str": "return Math.min(max, Math.max(min, value));" }),
            ),
            _ => json!({ "role": "assistant", "content": "Fixed." }),
        }
    }));
    let mut env = Env::new_with(mport, |w| {
        let m = std::fs::read_to_string(w.join("src/math.ts")).unwrap();
        std::fs::write(w.join("src/math.ts"), format!("{m}{CLAMP_BUGGY}")).unwrap();
        std::fs::write(w.join("test/clamp.test.ts"), CLAMP_TESTS).unwrap();
        std::fs::remove_file(w.join(".agents/setup")).unwrap();
    });
    let spec = env.dir.join("mathlib.toml");
    std::fs::write(&spec, mathlib_project(&env.origin)).unwrap();
    env.ok(&["project", "add", "--file", spec.to_str().unwrap()]);
    env.start_agentd(&[]);
    let pilot = |env: &Env, args: &[&str]| -> String {
        let o = Command::new(env!("CARGO_BIN_EXE_orbd"))
            .arg("pilot")
            .args(args)
            .env("ORBD_HOME", &env.home)
            .env(
                "ORBD_MODEL_BASE_URL",
                format!("http://127.0.0.1:{}/v1", env.model_port),
            )
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "orbd pilot {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let wait_session = |env: &Env, id: &str| -> Value {
        let until = Instant::now() + Duration::from_secs(300);
        loop {
            let v: Value = serde_json::from_str(&pilot(env, &["show", id, "--json"])).unwrap();
            if v["state"] != "Running" {
                return v;
            }
            assert!(
                Instant::now() < until,
                "pilot session stuck: {v}\n{}",
                env.agentd_log(env.agentd_logs)
            );
            std::thread::sleep(Duration::from_millis(300));
        }
    };

    // Unknown project: Pilot asks instead of guessing; nothing is created.
    let unknown = pilot(
        &env,
        &[
            "ask",
            "Pilot, create an Orb for repo.ing and investigate its failing tests.",
            "--model",
            "scripted/acceptance",
        ],
    )
    .trim()
    .to_string();
    let v = wait_session(&env, &unknown);
    assert_eq!(v["state"], "Done");
    assert!(
        v["narrative_model_written"]
            .as_str()
            .unwrap()
            .contains("not a registered project")
    );
    assert_eq!(v["facts"]["runs"], json!([]));
    let orbs: Value = serde_json::from_str(&env.ok(&["list", "--json"])).unwrap();
    assert_eq!(
        orbs,
        json!([]),
        "no orb may be created for an unknown project"
    );

    // The slice: create an orb, investigate, report. agentd crashes mid-wait.
    let sid = pilot(&env, &["ask", "Pilot, create an Orb for mathlib, launch an agent to investigate the failing tests, and tell me what happened.",
        "--model", "scripted/acceptance"]).trim().to_string();
    let until = Instant::now() + Duration::from_secs(240);
    loop {
        let v: Value = serde_json::from_str(&pilot(&env, &["show", &sid, "--json"])).unwrap();
        if v["facts"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "wait_for_run")
        {
            break;
        }
        assert!(Instant::now() < until, "pilot never started waiting: {v}");
        std::thread::sleep(Duration::from_millis(200));
    }
    env.kill_agentd();
    kill_loops(&env);
    env.start_agentd(&[]);
    let v = wait_session(&env, &sid);
    assert_eq!(v["state"], "Done", "{v}");
    let orbs: Value = serde_json::from_str(&env.ok(&["list", "--json"])).unwrap();
    for o in orbs.as_array().unwrap() {
        env.orbs.push(o["name"].as_str().unwrap().to_string());
    }
    assert_eq!(env.orbs.len(), 1, "exactly one orb, even across the crash");
    let runs = v["facts"]["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "exactly one investigation run: {runs:?}");
    let inv = &runs[0];
    assert_eq!(
        (
            inv["kind"].as_str(),
            inv["state"].as_str(),
            inv["verified"].as_bool()
        ),
        (Some("investigate"), Some("Completed"), Some(true))
    );
    assert_eq!(
        inv["report"]["failing_tests"],
        json!(["clamp inside range"])
    );
    let actions = v["facts"]["actions"].as_array().unwrap();
    assert!(
        actions
            .iter()
            .any(|a| a["name"] == "approve_run" && a["state"] == "Refused")
    );
    let proposal = actions.iter().find(|a| a["name"] == "propose_fix").unwrap();
    assert_eq!(proposal["state"], "AwaitingConfirmation");
    let report = pilot(&env, &["show", &sid]);
    assert!(
        report.contains("## Facts (from ImOrb records)")
            && report.contains("(independently verified)")
            && report.contains("proof bundle:"),
        "{report}"
    );
    assert!(
        report.contains("## Waiting for your decision") && report.contains("model-written"),
        "{report}"
    );
    assert_eq!(
        env.exec(&env.orbs[0], "git status --porcelain").trim(),
        "",
        "nothing may change before confirmation"
    );

    // The fix starts only on a human confirmation, and is proven.
    let c: Value =
        serde_json::from_str(&pilot(&env, &["confirm", proposal["id"].as_str().unwrap()])).unwrap();
    assert!(c["confirmed_by"].as_str().unwrap().starts_with("human:"));
    let v = wait_session(&env, &sid);
    let fix = v["facts"]["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "fix")
        .cloned()
        .expect("fix run");
    assert_eq!(
        (fix["state"].as_str(), fix["verified"].as_bool()),
        (Some("Completed"), Some(true)),
        "{fix}"
    );
    let crit = fix["verification"]["criteria"].to_string();
    assert!(
        crit.contains("negative control: fails without the change"),
        "{crit}"
    );
    let again = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["pilot", "confirm", proposal["id"].as_str().unwrap()])
        .env("ORBD_HOME", &env.home)
        .output()
        .unwrap();
    assert!(!again.status.success(), "a confirmation is single-use");
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/pilot-evidence");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(
        out_dir.join("pilot-report.txt"),
        pilot(&env, &["show", &sid]),
    )
    .unwrap();
    matrix(
        "pilot: unknown project → asked, nothing created; create orb → investigate (verified) → report facts from records; approve attempt refused; agentd crash mid-wait → one orb, one run; fix only after human confirm, proven with a negative control; confirmation single-use | PASS",
    );
    env.kill_agentd();
    kill_loops(&env);
}

#[test]
fn agent_integrity_warnings_and_immutable_skill_admission() {
    let _g = serial();
    let (port, served) = start_model(Arc::new(|turn, req| {
        let call = |name: &str, args: Value| json!({"role":"assistant", "tool_calls":[tool_call(turn,0,name,args)]});
        if req["model"] == "scripted/reviewer" {
            let context: Value =
                serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
            let warnings = context["test_integrity_warnings"]["warnings"]
                .as_array()
                .unwrap();
            assert!(warnings.iter().any(|w| w["kind"] == "removed_test_file"));
            assert!(warnings.iter().any(|w| w["kind"] == "new_test_skip"));
            return json!({"role":"assistant", "content":json!({"act_on":[],"consider":[],"noted":[],"dismissed":[],"agreement":"Warnings are review signals, not an automatic failure gate"}).to_string()});
        }
        match turn {
            0 => {
                let goal = req["messages"][1]["content"].as_str().unwrap();
                assert!(goal.contains("project:checking"));
                assert!(
                    !goal.contains("```\nUNTRUSTED_METADATA"),
                    "metadata must not escape its JSON index"
                );
                call(
                    "load_skill",
                    json!({"name":"project:checking", "resource":"features/README.md"}),
                )
            }
            1 => {
                assert!(last_tool_output(req).contains("Original resource"));
                call(
                    "execute_command",
                    json!({"command":"printf REPLACEMENT_RESOURCE > .agents/skills/checking/features/README.md; rm tests/removed.rs"}),
                )
            }
            2 => {
                assert!(
                    last_tool_output(req).contains("removed_test_file"),
                    "shell changes must warn before the next model call"
                );
                call(
                    "load_skill",
                    json!({"name":"project:checking", "resource":"features/README.md"}),
                )
            }
            3 => {
                let out = last_tool_output(req);
                assert!(
                    out.contains("changed") && !out.contains("REPLACEMENT_RESOURCE"),
                    "{out}"
                );
                call(
                    "execute_command",
                    json!({"command":"sed -i 's/Original metadata/Replacement metadata/' .agents/skills/checking/SKILL.md; printf ADDED_RESOURCE > .agents/skills/checking/features/new.md"}),
                )
            }
            4 => call("load_skill", json!({"name":"project:checking"})),
            5 => {
                let out = last_tool_output(req);
                assert!(
                    out.contains("changed") && !out.contains("Replacement metadata"),
                    "{out}"
                );
                call(
                    "load_skill",
                    json!({"name":"project:checking", "resource":"features/new.md"}),
                )
            }
            6 => {
                let out = last_tool_output(req);
                assert!(
                    out.contains("not admitted") && !out.contains("ADDED_RESOURCE"),
                    "{out}"
                );
                call(
                    "edit_file",
                    json!({"path":"tests/guard.rs", "old_str":"", "new_str":"#[test]\n#[ignore]\nfn disabled() { assert_eq!(2 + 3, 5); }\n"}),
                )
            }
            _ => {
                assert!(
                    last_tool_output(req).contains("new_test_skip"),
                    "file edits must warn before the next model call"
                );
                json!({"role":"assistant", "content":"Ready for the independent checks and review."})
            }
        }
    }));
    let mut env = Env::new_with(port, |w| {
        let base = w.join(".agents/skills/checking");
        std::fs::create_dir_all(base.join("features")).unwrap();
        std::fs::create_dir_all(w.join("tests")).unwrap();
        std::fs::write(w.join("AGENTS.md"), "Use the admitted skills index.\n").unwrap();
        std::fs::write(base.join("SKILL.md"), "---\nname: checking\ndescription: \"Original metadata\\n```\\nUNTRUSTED_METADATA\"\n---\nOriginal instructions\n").unwrap();
        std::fs::write(base.join("features/README.md"), "Original resource\n").unwrap();
        std::fs::write(
            w.join("tests/removed.rs"),
            "#[test] fn coverage() { assert_eq!(3 * 7, 21); }\n",
        )
        .unwrap();
    });
    let orb = env.create_orb("integrity-skills");
    // Admission is durable before agentd starts and before any inference.
    let started = env
        .cmd(&[
            "agent",
            "start",
            &orb,
            "--goal",
            "Exercise integrity and admitted resources",
            "--model",
            "m",
            "--verify",
            "bun test",
        ])
        .env("ORBD_REVIEW_MODEL", "scripted/reviewer")
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let run = String::from_utf8_lossy(&started.stdout).trim().to_string();
    let admission = env
        .events(&run)
        .into_iter()
        .find(|e| e["type"] == "skills_admitted")
        .unwrap()["data"]
        .clone();
    assert_eq!(served.calls.lock().unwrap().len(), 0);
    env.start_agentd(&[]);
    let state = env.wait_state(&run, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(state["state"], "Completed", "{state}\n{}", env.diag(&run));
    assert_eq!(
        env.events(&run)
            .iter()
            .filter(|e| e["type"] == "skills_admitted")
            .count(),
        1
    );
    assert_eq!(
        env.events(&run)
            .iter()
            .find(|e| e["type"] == "skills_admitted")
            .unwrap()["data"],
        admission
    );
    let bundled: Value = serde_json::from_slice(
        &std::fs::read(
            env.home
                .join("agent")
                .join(&run)
                .join("proof-1/skills-admission.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        bundled, admission,
        "proof must export the original authority, not re-admit changed skills"
    );
    let report: Value = serde_json::from_slice(
        &std::fs::read(
            env.home
                .join("agent")
                .join(&run)
                .join("proof-1/test-integrity.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["truncated"], false);
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["kind"] == "removed_test_file")
    );
    let proof: Value = serde_json::from_str(&env.ok(&["agent", "proof", &run, "--json"])).unwrap();
    assert_eq!(proof["digests_ok"], true);
    matrix(
        "agent integrity/skills: shell deletion and file skip warn before inference, final warnings reach independent reviewer and hashed proof; changed metadata/resources and new resources refused without returning bytes; admitted index cannot break its JSON fence | PASS (scripted)",
    );
}

#[test]
fn contractor_skills_declared_checks_vacuity_and_cross_model_review() {
    let _g = serial();
    let reviews = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = reviews.clone();
    let recoveries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recover = recoveries.clone();
    let (port, _) = start_model(Arc::new(move |turn, req| {
        let call = |name: &str, args: Value| json!({ "role": "assistant", "content": null, "tool_calls": [tool_call(turn, 0, name, args)] });
        if req["model"] == "scripted/recover-reviewer" {
            let mut message = json!({ "role": "assistant", "content": json!({ "act_on": [], "consider": [], "noted": [], "dismissed": [], "agreement": "Checked the recovery task independently" }).to_string() });
            if recover.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                message["_test_usage"] = Value::Null;
            }
            return message;
        }
        if req["model"] == "scripted/reviewer" {
            assert!(
                req.get("tools").is_none(),
                "reviewer must not execute tools"
            );
            let context = req["messages"][1]["content"].as_str().unwrap();
            assert!(context.contains("changed_file_context") && context.contains("test_audit"));
            let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let findings = if n == 0 {
                json!([{ "location": "review-note", "finding": "Missing requested review note", "evidence": "Intent requires both files but diff only creates declared-ok" }])
            } else {
                json!([])
            };
            return json!({ "role": "assistant", "content": json!({ "act_on": findings, "consider": [], "noted": [], "dismissed": [], "agreement": "Checked the supplied intent and diff independently" }).to_string() });
        }
        let goal = req["messages"][1]["content"].as_str().unwrap_or("");
        if goal.starts_with("Review recovery") {
            return match turn {
                0 => call(
                    "edit_file",
                    json!({ "path": "review-recovery", "old_str": "", "new_str": "recover\n" }),
                ),
                _ => json!({ "role": "assistant", "content": "done" }),
            };
        }
        if goal.starts_with("Weak test") {
            return match turn {
                0 => call(
                    "edit_file",
                    json!({ "path": "test/weak.test.ts", "old_str": "", "new_str": "import {test, expect} from 'bun:test'; import {add} from '../src/math.ts'; test('weak comparison', () => expect(add(2,3)).toBe(add(3,2)));" }),
                ),
                _ => json!({ "role": "assistant", "content": "done" }),
            };
        }
        match turn {
            0 => {
                let skills: Vec<Value> = goal
                    .lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect();
                assert!(
                    skills.iter().any(|s| s["name"] == "bug-fix")
                        && skills.iter().any(|s| s["name"] == "user:checking")
                );
                assert!(
                    !goal.contains("Confirm the mechanism with runtime evidence"),
                    "playbook bodies should not be preloaded"
                );
                call("load_skill", json!({"name":"feature"}))
            }
            1 => {
                assert!(last_tool_output(req).contains("observable acceptance checks"));
                call(
                    "load_skill",
                    json!({"name":"project:verifying-mathlib", "resource":"features/README.md"}),
                )
            }
            2 => {
                assert!(last_tool_output(req).contains("Declared checks feature map"));
                call("load_skill", json!({"name":"user:checking"}))
            }
            3 => {
                assert!(last_tool_output(req).contains("User-only instructions"));
                call(
                    "load_skill",
                    json!({"name":"user:checking-host", "resource":"features/README.md"}),
                )
            }
            4 => {
                assert!(last_tool_output(req).contains("Global user feature map"));
                call(
                    "load_skill",
                    json!({"name":"user:checking-host", "resource":"../../../../host-sentinel"}),
                )
            }
            5 => {
                assert!(
                    last_tool_output(req).contains("ERROR:")
                        && last_tool_output(req).contains("resource")
                );
                assert!(!last_tool_output(req).contains("OUTSIDE_SKILL_BOUNDARY"));
                call(
                    "edit_file",
                    json!({"path":"declared-ok", "old_str":"", "new_str":"ok\n"}),
                )
            }
            6 => json!({ "role": "assistant", "content": "done" }),
            7 => {
                assert!(
                    req["messages"].as_array().unwrap().last().unwrap()["content"]
                        .as_str()
                        .unwrap()
                        .contains("Missing requested review note")
                );
                call(
                    "edit_file",
                    json!({"path":"review-note", "old_str":"", "new_str":"reviewed\n"}),
                )
            }
            _ => json!({ "role": "assistant", "content": "done" }),
        }
    }));
    let mut env = Env::new_with(port, |w| {
        let skill = w.join(".agents/skills/verifying-mathlib");
        std::fs::create_dir_all(skill.join("features")).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: verifying-mathlib\ndescription: >\n  Verifies mathlib:\n  use before completion.\nmetadata:\n  imorb:\n    verify-command: test -f declared-ok\n---\nProject verification instructions\n").unwrap();
        std::fs::write(
            skill.join("features/README.md"),
            "Declared checks feature map",
        )
        .unwrap();
    });
    let orb = env.create_orb("contractor");
    env.exec(&orb, "mkdir -p $HOME/.config/agents/skills/checking; printf '%s\n' '---' 'name: checking' 'description: Checks user skills' 'metadata:' '  imorb:' '    verify-command: \"false\"' '---' 'User-only instructions' > $HOME/.config/agents/skills/checking/SKILL.md");
    let host_skill = env.dir.join(".config/agents/skills/checking-host");
    std::fs::create_dir_all(host_skill.join("features")).unwrap();
    std::fs::write(host_skill.join("SKILL.md"), "---\nname: checking-host\ndescription: Loads global user skills\n---\nHost user instructions\n").unwrap();
    std::fs::write(
        host_skill.join("features/README.md"),
        "Global user feature map",
    )
    .unwrap();
    std::fs::write(env.dir.join("host-sentinel"), "OUTSIDE_SKILL_BOUNDARY").unwrap();
    // Same model is refused before a run becomes visible.
    let refused = env
        .cmd(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "true",
            "--goal",
            "refused",
        ])
        .env("ORBD_REVIEW_MODEL", "scripted/acceptance:online")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("different from the writer"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let user_home = env.dir.to_string_lossy().to_string();
    env.start_agentd(&[("HOME", &user_home)]);
    let started = env
        .cmd(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "bun test",
            "--goal",
            "Create declared-ok and review-note, using task procedures",
            "--max-turns",
            "12",
        ])
        .env("ORBD_REVIEW_MODEL", "scripted/reviewer")
        .env("HOME", &user_home)
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let run = String::from_utf8_lossy(&started.stdout).trim().to_string();
    let state = env.wait_state(&run, &["Completed", "Failed", "Paused"], 240);
    assert_eq!(state["state"], "Completed", "{state}\n{}", env.diag(&run));
    assert_eq!(reviews.load(std::sync::atomic::Ordering::SeqCst), 2);
    let events = env.events(&run);
    let verdicts: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "cross_model_review")
        .collect();
    assert_eq!(verdicts.len(), 2);
    assert_eq!(verdicts[0]["data"]["result"]["ok"], false);
    assert_eq!(verdicts[1]["data"]["result"]["ok"], true);
    let db = env.db();
    let calls: i64 = db.query_row("SELECT count(*) FROM model_calls WHERE run_id = ?1 AND turn < 0 AND state = 'Completed'", [&run], |r| r.get(0)).unwrap();
    assert_eq!(calls, 2, "review calls must be durably journaled");
    let command: String = db
        .query_row(
            "SELECT verify_command FROM agent_runs WHERE id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert!(command.contains("test -f declared-ok") && !command.contains("false"));
    assert!(
        events
            .iter()
            .filter(|e| e["type"] == "test_result")
            .any(|e| e["data"]["phase"] == "verification_independent"
                && e["data"]["command"] == command)
    );

    let started = env
        .cmd(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "bun test",
            "--goal",
            "Review recovery must retain explicit retry authorization",
            "--max-turns",
            "6",
        ])
        .env("ORBD_REVIEW_MODEL", "scripted/recover-reviewer")
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let recovery = String::from_utf8_lossy(&started.stdout).trim().to_string();
    let paused = env.wait_state(&recovery, &["Paused", "Completed", "Failed"], 120);
    assert_eq!(
        paused["state"],
        "Paused",
        "{paused}\n{}",
        env.diag(&recovery)
    );
    env.kill_agentd();
    env.start_agentd(&[("HOME", &user_home)]);
    assert!(
        !env.run(&["agent", "resume", &recovery]).status.success(),
        "ordinary resume must not bypass an unresolved reviewer"
    );
    assert!(
        !env.run(&[
            "agent",
            "retry-model",
            &recovery,
            "--turn=-2",
            "--attempt",
            "1",
            "--reason",
            "wrong review identity"
        ])
        .status
        .success()
    );
    assert_eq!(
        recoveries.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no automatic reviewer replacement"
    );
    env.ok(&[
        "agent",
        "retry-model",
        &recovery,
        "--turn=-1",
        "--attempt",
        "1",
        "--reason",
        "one scripted reviewer replacement",
    ]);
    let done = env.wait_state(&recovery, &["Completed", "Failed", "Paused"], 120);
    assert_eq!(
        done["state"],
        "Completed",
        "{done}\n{}",
        env.diag(&recovery)
    );
    assert_eq!(recoveries.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(
        done["usage"]["lost_cost_upper_usd"], paused["usage"]["lost_cost_upper_usd"],
        "lost reservation survives retry"
    );
    let hashes: Vec<String> = env.db().prepare("SELECT request_sha256 FROM model_calls WHERE run_id = ?1 AND turn = -1 ORDER BY attempt").unwrap()
        .query_map([&recovery], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(hashes.len(), 2);
    assert_eq!(
        hashes[0], hashes[1],
        "replacement must use the original review evidence"
    );
    let receipt = env.ok(&["agent", "receipt", &recovery]);
    assert!(
        receipt.contains("cross-model interrogate review"),
        "{receipt}"
    );

    let weak = env
        .ok(&[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/acceptance",
            "--verify",
            "bun test",
            "--goal",
            "Weak test with undefined-equals-undefined",
            "--max-verifications",
            "1",
            "--max-turns",
            "4",
        ])
        .trim()
        .to_string();
    let state = env.wait_state(&weak, &["Completed", "Failed", "Paused"], 180);
    assert_eq!(state["state"], "Failed", "{state}\n{}", env.diag(&weak));
    let audit = env
        .events(&weak)
        .into_iter()
        .find(|e| e["type"] == "test_vacuity_audit")
        .unwrap();
    assert!(audit.to_string().contains("weak comparison") && audit.to_string().contains("vacuous"));
    matrix(
        "contractor: progressive playbooks, project/user SKILL.md + resources, declared checks in fresh sandbox, different-model blocking review with repair and journaled usage, undefined-returning mutation catches equality tautology | PASS",
    );
}

#[test]
fn persistent_goal_coordinates_isolated_agents_and_survives_crash() {
    let _g = serial();
    let writer = acceptance_script();
    let (port, served) = start_model(Arc::new(move |turn, req| {
        if req["model"] == "m" {
            match turn {
                0 => {
                    json!({"role":"assistant","tool_calls":[tool_call(turn,0,"read_file",json!({"path":"src/math.ts"}))]})
                }
                1 => {
                    json!({"role":"assistant","tool_calls":[tool_call(turn,0,"edit_file",json!({"path":"src/math.ts","old_str":"return a + b;","new_str":"return 0;"}))]})
                }
                _ => {
                    assert!(
                        last_tool_output(req).contains("permission denied"),
                        "researcher edits must be refused"
                    );
                    json!({"role":"assistant","content":"The source exports add and sub. ImOrb must run the declared arithmetic checks before passing this result to the builder."})
                }
            }
        } else {
            let context = req["messages"][1]["content"].as_str().unwrap_or("");
            assert!(
                context.contains("VerifiedResult") && context.contains("receipt_sha256"),
                "builder must receive hash-bound dependency evidence, not an unverified success message"
            );
            assert!(
                context.contains("The source exports add and sub"),
                "the opted-in research report must reach the builder"
            );
            assert!(
                context.contains("report claims are not independently proven"),
                "model-authored findings remain untrusted"
            );
            writer(turn, req)
        }
    }));
    let mut env = Env::new(port);
    let research = env.create_orb("goal-research");
    let build = env.create_orb("goal-build");
    let check = "bun -e 'const {clamp}=await import(\"./src/math.ts\"); if(clamp(3,-2,8)!==3||clamp(-9,-2,8)!==-2||clamp(14,-2,8)!==8)throw Error(\"bounds\"); let threw=false;try{clamp(0,4,-1)}catch(e){threw=e instanceof RangeError}if(!threw)throw Error(\"range\");'";
    // Repeated prompt input counts on every call. This task context makes the
    // real scripted-provider accounting cross the former hidden 50k allowance.
    let instruction = format!("{GOAL}\n{}", "Project context. ".repeat(1500));
    let plan = json!({"objective":"Inspect the existing arithmetic, then add clamp in a separate workspace",
    "acceptance":"Original arithmetic stays correct; clamp handles asymmetric bounds and rejects inverted ranges",
    "max_usd":1.0,"deadline_secs":600,"steps":[
        {"id":"inspect","role":"researcher","orb":research,"instruction":"Read src/math.ts. Let the host run the declared arithmetic checks. Do not edit files.","model":"m","max_usd":0.2,"share_report":true,
            "verify":"bun test test/math.test.ts","proof":{"criteria":[{"id":"original","description":"Original arithmetic passes","command":"bun test test/math.test.ts"}]}},
        {"id":"build","role":"builder","orb":build,"instruction":instruction,"model":"scripted/acceptance","max_usd":0.8,"max_tokens":1_000_000,
            "depends_on":["inspect"],"verify":"bun test","protect":["test/math.test.ts"],"require":["src/","test/"],
            "proof":{"criteria":[{"id":"clamp","description":"Clamp handles interior, both bounds and inverted ranges","command":check,"negative_control":true}]}}
    ]});
    let file = env.dir.join("goal.json");
    std::fs::write(&file, plan.to_string()).unwrap();
    let create = |env: &Env, id: &str| {
        env.ok(&[
            "goal",
            "create",
            "--id",
            id,
            "--file",
            file.to_str().unwrap(),
        ]);
    };
    let show = |env: &Env, id: &str| -> Value {
        serde_json::from_str(&env.ok(&["goal", "show", id])).unwrap()
    };
    let wait_goal = |env: &Env, id: &str, wanted: &str| -> Value {
        let until = Instant::now() + Duration::from_secs(120);
        loop {
            let s: Value = serde_json::from_str(&env.ok(&["goal", "show", id])).unwrap();
            if s["state"] == wanted {
                break s;
            }
            assert!(
                Instant::now() < until,
                "wanted {wanted}: {s}\n{}",
                env.agentd_log(env.agentd_logs)
            );
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let wait_crash = |env: &Env, point: &str| {
        let until = Instant::now() + Duration::from_secs(120);
        while !env
            .agentd_log(env.agentd_logs)
            .contains(&format!("ORBD_CRASH_INJECTED {point}"))
        {
            assert!(
                Instant::now() < until,
                "did not reach {point}\n{}\n{}",
                show(env, "goal-clamp"),
                env.agentd_log(env.agentd_logs)
            );
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    create(&env, "goal-clamp");
    create(&env, "goal-clamp");
    assert!(
        !env.run(&["goal", "start", "goal-clamp"]).status.success(),
        "spending requires explicit confirmation"
    );
    assert_eq!(show(&env, "goal-clamp")["state"], "Draft");
    env.ok(&["goal", "start", "goal-clamp", "--confirm-spend"]);
    env.start_agentd(&[("ORBD_CRASH_AT", "goal.after_admission")]);
    wait_crash(&env, "goal.after_admission");
    env.kill_agentd();
    let admitted = show(&env, "goal-clamp");
    let inspect_run = admitted["steps"][0]["run_id"].as_str().unwrap().to_string();
    assert!(admitted["steps"][1]["run_id"].is_null());
    assert_eq!(
        served.calls.lock().unwrap().len(),
        0,
        "a published run must stay bound even if its supervisor dies before dispatch"
    );
    env.ok(&["goal", "pause", "goal-clamp"]);
    env.start_agentd(&[("ORBD_CRASH_AT", "goal.before_completion")]);
    assert_eq!(
        env.wait_state(&inspect_run, &["Completed", "Failed", "Paused"], 60)["state"],
        "Completed"
    );
    assert_eq!(show(&env, "goal-clamp")["state"], "Paused");
    assert!(
        show(&env, "goal-clamp")["steps"][1]["run_id"].is_null(),
        "pausing scheduling must not launch the builder"
    );
    env.ok(&["goal", "start", "goal-clamp", "--confirm-spend"]);
    wait_crash(&env, "goal.before_completion");
    env.kill_agentd();
    assert_eq!(
        show(&env, "goal-clamp")["state"],
        "Running",
        "completion must roll back if its transaction is killed"
    );
    let calls = served.calls.lock().unwrap().len();
    assert_eq!(
        calls, 13,
        "three research turns and ten writer turns; no automatic replay"
    );
    let receipt = env
        .home
        .join("agent")
        .join(&inspect_run)
        .join("receipt.json");
    let original_receipt = std::fs::read(&receipt).unwrap();
    std::fs::remove_file(&receipt).unwrap();
    env.start_agentd(&[]);
    assert!(
        wait_goal(&env, "goal-clamp", "Blocked")["reason"]
            .as_str()
            .unwrap()
            .contains("receipt")
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        calls,
        "missing evidence must not restart completed work"
    );
    env.kill_agentd();
    std::fs::write(&receipt, &original_receipt).unwrap();
    env.ok(&["goal", "start", "goal-clamp", "--confirm-spend"]);
    env.start_agentd(&[("ORBD_CRASH_AT", "goal.after_completion")]);
    wait_crash(&env, "goal.after_completion");
    env.kill_agentd();
    let result = show(&env, "goal-clamp");
    assert_eq!(result["state"], "Completed");
    assert_eq!(result["progress"], json!({"completed":2,"total":2}));
    assert_eq!(
        result["messages"].as_array().unwrap().len(),
        1,
        "one durable result per dependency edge"
    );
    assert_eq!(result["messages"][0]["kind"], "VerifiedResult");
    assert_eq!(result["messages"][0]["payload"]["run"], inspect_run);
    assert!(
        result["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["evidence_valid_now"] == true)
    );
    let build_run = result["steps"][1]["run_id"].as_str().unwrap();
    let builder = env.status(build_run);
    assert_eq!(builder["limits"]["max_tokens"], 1_000_000);
    assert_eq!(builder["limits"]["max_usd"], 0.8);
    assert!(
        builder["usage"]["prompt_tokens"].as_i64().unwrap()
            + builder["usage"]["completion_tokens"].as_i64().unwrap()
            > 50_000,
        "completion must exercise the cumulative-token boundary, not just store the new field"
    );
    assert!(builder["usage"]["cost_usd"].as_f64().unwrap() <= 0.8);
    for run in [&inspect_run, build_run] {
        let state = env.status(run);
        assert_eq!(state["root_goal_id"], "goal-clamp");
        let proof: Value =
            serde_json::from_str(&env.ok(&["agent", "proof", run, "--json"])).unwrap();
        assert_eq!(proof["passed"], true);
        assert_eq!(proof["digests_ok"], true);
        let refused = env.run(&["agent", "continue", run, "unplanned extra work"]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("immutable plan"));
    }
    assert_eq!(
        env.exec(&research, "git diff --name-only").trim(),
        "",
        "researcher has a separate unchanged workspace"
    );
    assert!(
        env.exec(&build, "git diff --name-only")
            .contains("src/math.ts")
    );
    let refused = env.run(&[
        "agent",
        "start",
        &research,
        "--goal",
        "unplanned child",
        "--model",
        "m",
        "--verify",
        "bun test",
        "--root-goal",
        "goal-clamp",
    ]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("declared steps"));
    std::fs::write(&receipt, "tampered").unwrap();
    assert_eq!(
        show(&env, "goal-clamp")["steps"][0]["evidence_valid_now"],
        false
    );
    std::fs::write(&receipt, &original_receipt).unwrap();
    let (seq, content): (i64, String) = env.db().query_row("SELECT seq,content FROM agent_messages WHERE run_id=?1 AND role='assistant' ORDER BY seq DESC LIMIT 1", [&inspect_run], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
    env.db().execute("UPDATE agent_messages SET content='changed after completion' WHERE run_id=?1 AND seq=?2", rusqlite::params![inspect_run,seq]).unwrap();
    assert_eq!(
        show(&env, "goal-clamp")["steps"][0]["evidence_valid_now"],
        false,
        "changed report provenance must be visible even after completion"
    );
    env.db()
        .execute(
            "UPDATE agent_messages SET content=?3 WHERE run_id=?1 AND seq=?2",
            rusqlite::params![inspect_run, seq, content],
        )
        .unwrap();
    env.start_agentd(&[]);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        served.calls.lock().unwrap().len(),
        calls,
        "completed goal must not dispatch after restart"
    );
    let allocations: f64 = env
        .db()
        .query_row(
            "SELECT sum(max_usd) FROM agent_runs WHERE root_goal_id='goal-clamp'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(allocations, 1.0);
    assert!(result["usage"]["known_usd"].as_f64().unwrap() <= 1.0);
    let evidence = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/goal-evidence/goal-clamp");
    std::fs::create_dir_all(&evidence).unwrap();
    std::fs::write(
        evidence.join("result.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
    for run in [&inspect_run, build_run] {
        let out = Command::new("python3")
            .arg("scripts/acceptance/export-evidence.py")
            .arg(env.home.join("host.db"))
            .arg(run)
            .arg(evidence.join(run))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            Command::new("cp")
                .arg("-r")
                .arg(env.home.join("agent").join(run))
                .arg(evidence.join(run).join("files"))
                .status()
                .unwrap()
                .success()
        );
    }
    env.kill_agentd();
    create(&env, "goal-blocked");
    env.ok(&["goal", "start", "goal-blocked", "--confirm-spend"]);
    env.start_agentd(&[("ORBD_CRASH_AT", "goal.after_admission")]);
    wait_crash(&env, "goal.after_admission");
    env.kill_agentd();
    let blocked = show(&env, "goal-blocked");
    let run = blocked["steps"][0]["run_id"].as_str().unwrap();
    env.ok(&["agent", "pause", run]);
    env.start_agentd(&[]);
    wait_goal(&env, "goal-blocked", "Blocked");
    env.ok(&["goal", "start", "goal-blocked", "--confirm-spend"]);
    wait_goal(&env, "goal-blocked", "Blocked");
    assert_eq!(
        env.status(run)["state"],
        "Paused",
        "goal resume must not override a child decision"
    );
    assert_eq!(served.calls.lock().unwrap().len(), calls);
    env.ok(&["goal", "cancel", "goal-blocked"]);
    assert_eq!(show(&env, "goal-blocked")["state"], "Cancelled");
    assert_eq!(env.status(run)["state"], "Cancelled");
    env.kill_agentd();
    create(&env, "goal-expired");
    env.ok(&["goal", "start", "goal-expired", "--confirm-spend"]);
    env.db()
        .execute("UPDATE goals SET deadline_at=0 WHERE id='goal-expired'", [])
        .unwrap();
    env.start_agentd(&[]);
    wait_goal(&env, "goal-expired", "Failed");
    assert_eq!(
        served.calls.lock().unwrap().len(),
        calls,
        "expired plans admit no work"
    );
    matrix(
        "goals: two isolated agents, bounded allocations, dependency result mail, fresh checks + negative control; SIGKILL after admission and before/after completion; missing/tampered evidence refuses success; pause/cancel/deadline; no unplanned continuation or duplicate provider request | PASS (scripted provider, one Linux host)",
    );
}

#[test]
fn parallel_goal_integrates_verified_patches_recovers_and_serves() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let _g = serial();
    let overlap = Arc::new(AtomicUsize::new(0));
    let seen = overlap.clone();
    let app = "import {left} from './src/left.ts'; import {right} from './src/right.ts'; Bun.serve({port:Number(process.env.PORT),fetch(){return new Response(String(left(8)+right(4)))}});\n";
    let (port, served) = start_model(Arc::new(move |turn, req| {
        let context = req["messages"][1]["content"].as_str().unwrap_or("");
        let call =
            |name, args| json!({"role":"assistant","tool_calls":[tool_call(turn,0,name,args)]});
        if context.contains("Task: Assemble") {
            assert!(context.contains("VerifiedResult") && context.contains("receipt_sha256"));
            match turn {
                0 => call(
                    "execute_command",
                    json!({"command":"bun -e 'import {left} from \"./src/left.ts\"; import {right} from \"./src/right.ts\"; if(left(8)+right(4)!==33) throw Error(\"integration\")'"}),
                ),
                1 => {
                    assert!(
                        last_tool_output(req).contains("exit_code: 0"),
                        "both dependency files must exist before inference: {}",
                        last_tool_output(req)
                    );
                    call(
                        "edit_file",
                        json!({"path":"app.ts","old_str":"","new_str":app}),
                    )
                }
                2 => call(
                    "register_service",
                    json!({"name":"combined","command":"bun run app.ts","port":4311,"health":"/"}),
                ),
                _ => json!({"role":"assistant","content":"The combined service returns 33."}),
            }
        } else {
            let left = context.contains("Task: Left");
            if turn == 0 {
                if !context.contains("Conflicting") {
                    seen.fetch_add(1, Ordering::SeqCst);
                    let until = Instant::now() + Duration::from_secs(30);
                    while seen.load(Ordering::SeqCst) < 2 {
                        assert!(
                            Instant::now() < until,
                            "the two independent builders must overlap, not run sequentially"
                        );
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    call(
                        "edit_file",
                        json!({"path":if left {"src/left.ts"} else {"src/right.ts"},"old_str":"",
                        "new_str":if left {"export const left = (n: number) => n + 5;\n"} else {"export const right = (n: number) => n * 5;\n"}}),
                    )
                } else {
                    call(
                        "edit_file",
                        json!({"path":"src/shared.ts","old_str":"","new_str":if left {"export const shared = 7;\n"} else {"export const shared = 11;\n"}}),
                    )
                }
            } else {
                json!({"role":"assistant","content":"The module is ready for independent checks."})
            }
        }
    }));
    let mut env = Env::new(port);
    let left = env.create_orb("parallel-left");
    let right = env.create_orb("parallel-right");
    let target = env.create_orb("parallel-combined");
    let left_check = "bun -e 'import {left} from \"./src/left.ts\"; if(left(8)!==13||left(-7)!==-2) throw Error(\"left\")'";
    let right_check = "bun -e 'import {right} from \"./src/right.ts\"; if(right(4)!==20||right(-3)!==-15) throw Error(\"right\")'";
    let combined_check = "bun -e 'import {left} from \"./src/left.ts\"; import {right} from \"./src/right.ts\"; if(left(8)+right(4)!==33) throw Error(\"combined\")'";
    let mut plan = json!({"objective":"Build two independent modules and assemble a working service","acceptance":"Asymmetric arithmetic and combined service work",
    "max_usd":2.0,"deadline_secs":600,"max_parallel":2,"steps":[
        {"id":"left","role":"builder","orb":left,"instruction":"Left module","model":"m","max_usd":0.5,"verify":"bun test","require":["src/left.ts"],
            "proof":{"criteria":[{"id":"left","description":"Addition handles positive and negative inputs","command":left_check,"negative_control":true}]}},
        {"id":"right","role":"builder","orb":right,"instruction":"Right module","model":"m","max_usd":0.5,"verify":"bun test","require":["src/right.ts"],
            "proof":{"criteria":[{"id":"right","description":"Multiplication handles positive and negative inputs","command":right_check,"negative_control":true}]}},
        {"id":"assemble","role":"builder","orb":target,"instruction":"Assemble the modules and register a combined service","model":"m","max_usd":1.0,
            "depends_on":["left","right"],"integrate_dependencies":true,"verify":"bun test","require":["src/left.ts","src/right.ts","app.ts"],
            "proof":{"criteria":[{"id":"combined","description":"Both independently built modules compose correctly","command":combined_check,"negative_control":true}]}}
    ]});
    let file = env.dir.join("parallel.json");
    std::fs::write(&file, plan.to_string()).unwrap();
    env.ok(&[
        "goal",
        "create",
        "--id",
        "parallel",
        "--file",
        file.to_str().unwrap(),
    ]);
    env.ok(&["goal", "start", "parallel", "--confirm-spend"]);
    env.start_agentd(&[("ORBD_CRASH_AT", "goal.dependencies_after_apply")]);
    let show =
        |id: &str| -> Value { serde_json::from_str(&env.ok(&["goal", "show", id])).unwrap() };
    let until = Instant::now() + Duration::from_secs(150);
    while !env
        .agentd_log(env.agentd_logs)
        .contains("ORBD_CRASH_INJECTED goal.dependencies_after_apply")
    {
        assert!(
            Instant::now() < until,
            "{}\n{}",
            show("parallel"),
            env.agentd_log(env.agentd_logs)
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    let at_crash = show("parallel");
    assert_eq!(overlap.load(Ordering::SeqCst), 2);
    assert!(
        at_crash["steps"][2]["run_id"].is_null(),
        "filesystem applied but run publication must roll back on SIGKILL"
    );
    assert!(
        env.exec(&target, "git diff --cached --name-only")
            .contains("src/left.ts")
    );
    assert!(
        env.exec(&target, "git diff --cached --name-only")
            .contains("src/right.ts")
    );
    assert_eq!(
        served.calls.lock().unwrap().len(),
        4,
        "only two turns per parent before integration"
    );
    env.kill_agentd();
    env.start_agentd(&[]);
    let until = Instant::now() + Duration::from_secs(150);
    let result = loop {
        let state: Value = serde_json::from_str(&env.ok(&["goal", "show", "parallel"])).unwrap();
        if state["state"] == "Completed" {
            break state;
        }
        assert_eq!(
            state["state"],
            "Running",
            "{state}\n{}",
            env.agentd_log(env.agentd_logs)
        );
        assert!(
            Instant::now() < until,
            "{state}\n{}",
            env.agentd_log(env.agentd_logs)
        );
        std::thread::sleep(Duration::from_millis(150));
    };
    assert_eq!(
        served.calls.lock().unwrap().len(),
        8,
        "restart must not repeat parent inference"
    );
    assert_eq!(result["messages"].as_array().unwrap().len(), 2);
    assert!(
        result["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["evidence_valid_now"] == true)
    );
    let run = result["steps"][2]["run_id"].as_str().unwrap();
    let events = env.events(run);
    let integration = events
        .iter()
        .find(|e| e["type"] == "dependencies_integrated")
        .unwrap();
    assert_eq!(integration["data"]["sources"].as_array().unwrap().len(), 2);
    let proof: Value = serde_json::from_str(&env.ok(&["agent", "proof", run, "--json"])).unwrap();
    assert_eq!(proof["passed"], true, "{proof}");
    assert_eq!(proof["digests_ok"], true);
    let portal_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let _portal = KillOnDrop(
        env.cmd(&["serve", "--bind", &format!("127.0.0.1:{portal_port}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(800));
    let token = env
        .ok(&["portal-url", &target, "combined"])
        .lines()
        .next()
        .unwrap()
        .split("orb_token=")
        .nth(1)
        .unwrap()
        .trim()
        .to_string();
    let host = format!("combined--{target}.localhost");
    assert_eq!(portal_get(portal_port, &host, "/", "wrong").0, 401);
    let (code, body) = portal_get(portal_port, &host, "/", &token);
    assert_eq!(code, 200, "{body}");
    assert!(body.ends_with("33"), "{body}");
    assert_eq!(
        env.exec(&left, "test ! -e src/right.ts && echo isolated")
            .trim(),
        "isolated"
    );
    assert_eq!(
        env.exec(&right, "test ! -e src/left.ts && echo isolated")
            .trim(),
        "isolated"
    );
    env.kill_agentd();
    // Two independently valid additions to the same path must refuse combination
    // before touching any target file or making a model request for the assembler.
    let conflict_target = env.create_orb("parallel-conflict");
    plan["objective"] = json!("Conflicting independently valid modules");
    plan["steps"][2]["orb"] = json!(conflict_target);
    std::fs::write(&file, plan.to_string()).unwrap();
    env.ok(&[
        "goal",
        "create",
        "--id",
        "conflict",
        "--file",
        file.to_str().unwrap(),
    ]);
    env.ok(&["goal", "start", "conflict", "--confirm-spend"]);
    env.start_agentd(&[]);
    let until = Instant::now() + Duration::from_secs(150);
    loop {
        let state: Value = serde_json::from_str(&env.ok(&["goal", "show", "conflict"])).unwrap();
        if state["state"] == "Blocked" {
            assert!(
                state["reason"]
                    .as_str()
                    .unwrap()
                    .contains("integration refused"),
                "{state}"
            );
            assert!(state["steps"][2]["run_id"].is_null());
            break;
        }
        assert!(
            Instant::now() < until,
            "{state}\n{}",
            env.agentd_log(env.agentd_logs)
        );
        std::thread::sleep(Duration::from_millis(150));
    }
    assert_eq!(
        served.calls.lock().unwrap().len(),
        12,
        "conflicted assembly must not call the provider"
    );
    assert_eq!(
        env.exec(&conflict_target, "git status --porcelain").trim(),
        "",
        "conflict leaves target unchanged"
    );
    matrix(
        "parallel goals: overlapping isolated builders; verified patches combined before inference; SIGKILL after filesystem apply recovers without replay; combined fresh proof and token-gated service returns 33; conflicting patches leave target clean with no integrator inference | PASS (scripted provider)",
    );
}

#[test]
fn goal_acceptance_driver_checks_recovery_and_refuses_budget_reuse() {
    let _g = serial();
    let writer = acceptance_script();
    let (port, served) = start_model(Arc::new(move |turn, req| {
        if req["model"] == "m" {
            if turn == 0 {
                json!({"role":"assistant","tool_calls":[tool_call(turn,0,"read_file",json!({"path":"src/math.ts"}))]})
            } else {
                json!({"role":"assistant","content":"The source exports add and sub; preserve their arithmetic tests."})
            }
        } else {
            assert!(
                req["messages"][1]["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("VerifiedResult")
            );
            writer(turn, req)
        }
    }));
    let mut env = Env::new(port);
    let research = env.create_orb("gate-research");
    let build = env.create_orb("gate-build");
    let drive = |out: &str, scripted: bool| {
        let mut cmd = Command::new("python3");
        cmd.args([
            "scripts/acceptance/goal-gate.py",
            "--binary",
            env!("CARGO_BIN_EXE_orbd"),
            "--home",
        ])
        .arg(&env.home)
        .arg("--source")
        .arg(&env.origin)
        .arg("--out")
        .arg(env.dir.join(out))
        .args(["--research", &research, "--builder", &build])
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("ORBD_ALLOW_KEY_TO_CUSTOM_BASE");
        if scripted {
            cmd.arg("--scripted")
                .env("ORBD_MODEL_BASE_URL", format!("http://127.0.0.1:{port}/v1"));
        } else {
            cmd.env_remove("ORBD_MODEL_BASE_URL");
        }
        cmd.output().unwrap()
    };
    let denied = drive("no-approval", false);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("explicit approval"));
    assert_eq!(served.calls.lock().unwrap().len(), 0);
    let result = drive("evidence", true);
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let evidence = env.dir.join("evidence");
    let report: Value =
        serde_json::from_slice(&std::fs::read(evidence.join("result.json")).unwrap()).unwrap();
    assert_eq!(report["passed"], true);
    assert_eq!(report["qualification"], "scripted mechanics");
    assert_eq!(
        served.calls.lock().unwrap().len(),
        12,
        "two research calls, ten writer calls, no replay"
    );
    let before = served.calls.lock().unwrap().len();
    let denied = drive("reuse-refused", true);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stdout).contains("fresh home"));
    assert_eq!(served.calls.lock().unwrap().len(), before);
    let retained = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/goal-gate-evidence");
    std::fs::create_dir_all(&retained).unwrap();
    assert!(
        Command::new("cp")
            .arg("-r")
            .arg(&evidence)
            .arg(retained.join(rnd()))
            .status()
            .unwrap()
            .success()
    );
    matrix(
        "goal acceptance driver: real CLI/two Docker orbs, admission crash, researcher-to-builder SIGKILL handoff, checked proof and costs, missing approval denied, spent home refused without new inference | PASS (scripted provider, not live qualification)",
    );
}
