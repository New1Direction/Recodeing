//! The runner process: enroll once, then connect outbound to the control
//! host, advertise capabilities, lease jobs, execute them in throwaway
//! workspaces, and deliver results that survive disconnects and restarts.
//!
//! Local journal per job (`<state>/jobs/<job>-<fence>/`), written before
//! each transition, so a restarted runner never re-executes:
//!   job.json      lease offered (journaled before accepting)
//!   accepted      the host recorded our acceptance: only now may it run
//!   started.json  execution began (pid/pgid for orphan cleanup)
//!   result.json   execution finished (atomic); deliver until acknowledged
//!   acked         host accepted (or rejected as stale) the result
use crate::http;
use crate::ops;
use crate::proto::*;
use anyhow::{bail, Context, Result};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn log(msg: &str) {
    eprintln!("{} orbd-runner: {msg}", now_ms());
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", hex::encode(random_bytes::<4>())));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub runner_id: String,
    pub name: String,
    pub control: String,
    pub key_hex: String,
    pub host_public_key: String,
}

impl Identity {
    pub fn path(state: &Path) -> PathBuf {
        state.join("identity.json")
    }

    pub fn load(state: &Path) -> Result<Self> {
        let p = Self::path(state);
        let id: Identity = serde_json::from_slice(&std::fs::read(&p).with_context(|| format!("no identity at {} (run `orbd-runner enroll`)", p.display()))?)?;
        Ok(id)
    }

    fn save(&self, state: &Path) -> Result<()> {
        std::fs::create_dir_all(state)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(state, std::fs::Permissions::from_mode(0o700))?;
        atomic_write(&Self::path(state), &serde_json::to_vec_pretty(self)?)?;
        std::fs::set_permissions(Self::path(state), std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Capability discovery

/// How long one version command (`swift --version`, …) may run before it is killed.
const PROBE_DEADLINE: Duration = Duration::from_secs(20);

/// The toolchains `probe` reports, by name, and the command that prints each one's version.
const TOOLCHAIN_CHECKS: &[(&str, &[&str])] = &[
    ("swift", &["swift", "--version"]),
    ("xcodebuild", &["xcodebuild", "-version"]),
    ("xcrun", &["xcrun", "--version"]),
    ("clang", &["clang", "--version"]),
    ("git", &["git", "--version"]),
    ("bun", &["bun", "--version"]),
    ("cargo", &["cargo", "--version"]),
];

fn first_line(argv: &[&str], deadline: Duration) -> Option<String> {
    let mut child = Command::new(argv[0]).args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    let deadline = std::time::Instant::now() + deadline;
    loop {
        if child.try_wait().ok()?.is_some() {
            break;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait(); // reap it, so no zombie is left
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    text.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)
}

/// The first output line of each check, by name. A check that fails or runs past `deadline` is absent.
/// Each check runs on its own thread, so this takes as long as the slowest check, not their sum.
fn version_lines(checks: &[(&str, &[&str])], deadline: Duration) -> std::collections::BTreeMap<String, String> {
    std::thread::scope(|s| {
        let running: Vec<_> = checks.iter().map(|&(name, argv)| (name, s.spawn(move || first_line(argv, deadline)))).collect();
        running.into_iter().filter_map(|(name, check)| Some((name.to_string(), check.join().ok().flatten()?))).collect()
    })
}

pub fn probe(max_concurrent: usize) -> Capabilities {
    let os_version = if cfg!(target_os = "macos") {
        first_line(&["sw_vers", "-productVersion"], PROBE_DEADLINE).map(|v| format!("macOS {v}"))
    } else {
        std::fs::read_to_string("/etc/os-release").ok().and_then(|s| {
            s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string()))
        })
    };
    let toolchains = version_lines(TOOLCHAIN_CHECKS, PROBE_DEADLINE);
    let operations = ops::OPERATIONS
        .iter()
        .filter(|op| ops::required_tool(op).is_some_and(|t| toolchains.contains_key(t)))
        .filter(|op| !op.starts_with("xcodebuild") || cfg!(target_os = "macos"))
        .map(|s| s.to_string())
        .collect();
    Capabilities {
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        os_version,
        cpus: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        max_concurrent,
        toolchains,
        operations,
        runner_version: VERSION.into(),
    }
}

// ---------------------------------------------------------------------------
// Authenticated client

#[derive(Clone)]
pub struct Client {
    pub id: Identity,
    key: SigningKey,
}

impl Client {
    pub fn new(id: Identity) -> Result<Self> {
        let key = signing_key_from_hex(&id.key_hex)?;
        Ok(Self { id, key })
    }

    pub fn call(&self, method: &str, path: &str, body: &[u8], timeout: Duration) -> Result<http::Response> {
        let ts = now_ms();
        let nonce = hex::encode(random_bytes::<16>());
        let sig = sign_hex(&self.key, &request_message(method, path, ts, &nonce, body));
        let headers = vec![
            ("X-Orbd-Runner".to_string(), self.id.runner_id.clone()),
            ("X-Orbd-Timestamp".to_string(), ts.to_string()),
            ("X-Orbd-Nonce".to_string(), nonce.clone()),
            ("X-Orbd-Signature".to_string(), sig),
            ("Content-Type".to_string(), "application/json".to_string()),
        ];
        let resp = http::request(&self.id.control, method, path, &headers, body, timeout)?;
        let hs = resp.header("X-Orbd-Host-Signature").unwrap_or("");
        if !verify_hex(&self.id.host_public_key, &response_message(&nonce, resp.status, &resp.body), hs) {
            bail!("response from {} is not signed by the enrolled control host", self.id.control);
        }
        Ok(resp)
    }

    pub fn json(&self, path: &str, body: &Value, timeout: Duration) -> Result<(u16, Value)> {
        let r = self.call("POST", path, &serde_json::to_vec(body)?, timeout)?;
        let v = if r.body.is_empty() { Value::Null } else { serde_json::from_slice(&r.body).unwrap_or(Value::Null) };
        Ok((r.status, v))
    }
}

pub fn enroll(control: &str, token: &str, name: &str, state: &Path, max_concurrent: usize) -> Result<Identity> {
    if Identity::path(state).exists() {
        bail!("{} is already enrolled; remove it to re-enroll", state.display());
    }
    let t = EnrollToken::parse(token)?;
    let key = new_signing_key();
    let body = serde_json::to_vec(&json!({
        "token_secret": t.secret, "name": name, "public_key": public_hex(&key), "capabilities": probe(max_concurrent),
    }))?;
    let (ts, nonce) = (now_ms(), hex::encode(random_bytes::<16>()));
    let sig = sign_hex(&key, &request_message("POST", "/v1/enroll", ts, &nonce, &body));
    let headers = vec![
        ("X-Orbd-Timestamp".to_string(), ts.to_string()),
        ("X-Orbd-Nonce".to_string(), nonce.clone()),
        ("X-Orbd-Signature".to_string(), sig),
    ];
    let r = http::request(control, "POST", "/v1/enroll", &headers, &body, Duration::from_secs(30))?;
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if r.status != 200 {
        bail!("enrollment refused ({}): {}", r.status, v["error"].as_str().unwrap_or(""));
    }
    let host_pk = v["host_public_key"].as_str().context("no host key")?.to_string();
    if fingerprint(&host_pk) != t.host_fingerprint {
        bail!("control host key does not match the token's fingerprint: refusing (possible interception)");
    }
    if !verify_hex(&host_pk, &response_message(&nonce, r.status, &r.body), r.header("X-Orbd-Host-Signature").unwrap_or("")) {
        bail!("enrollment response is not signed by the control host");
    }
    let id = Identity {
        runner_id: v["runner_id"].as_str().context("runner_id")?.to_string(),
        name: name.into(),
        control: control.into(),
        key_hex: hex::encode(key.to_bytes()),
        host_public_key: host_pk,
    };
    id.save(state)?;
    Ok(id)
}

// ---------------------------------------------------------------------------
// The daemon

struct Active {
    fence: i64,
    pgid: Arc<Mutex<Option<i32>>>,
    cancel: Arc<AtomicBool>,
}

pub struct Daemon {
    client: Client,
    state: PathBuf,
    caps: Capabilities,
    max: usize,
    active: Mutex<HashMap<String, Active>>,
    path_env: String,
    pub heartbeat_secs: u64,
}

fn job_dir(state: &Path, job: &str, fence: i64) -> PathBuf {
    state.join("jobs").join(format!("{job}-{fence}"))
}

fn pgroup_alive(pgid: i32) -> bool {
    pgid > 1 && unsafe { libc::kill(-pgid, 0) == 0 }
}

fn kill_group(pgid: i32) {
    if pgid > 1 {
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

impl Daemon {
    pub fn new(state: PathBuf, max: usize) -> Result<Arc<Self>> {
        let id = Identity::load(&state)?;
        Ok(Arc::new(Self {
            client: Client::new(id)?,
            caps: probe(max),
            state,
            max,
            active: Mutex::new(HashMap::new()),
            path_env: std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
            heartbeat_secs: std::env::var("ORBD_RUNNER_HEARTBEAT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(5),
        }))
    }

    /// Jobs this runner knows about, for host reconciliation.
    fn local_jobs(&self) -> Vec<LocalJob> {
        let mut out = vec![];
        let Ok(rd) = std::fs::read_dir(self.state.join("jobs")) else { return out };
        for e in rd.flatten() {
            let d = e.path();
            if d.join("acked").exists() || !d.join("accepted").exists() {
                continue;
            }
            let Ok(spec) = std::fs::read(d.join("job.json")).map_err(anyhow::Error::from).and_then(|b| parse_json::<JobSpec>(&b)) else { continue };
            let status = if d.join("result.json").exists() {
                "finished"
            } else if self.active.lock().unwrap().get(&spec.job_id).is_some_and(|a| a.fence == spec.fence_token) {
                "running"
            } else {
                "interrupted"
            };
            out.push(LocalJob { job_id: spec.job_id, fence_token: spec.fence_token, status: status.into() });
        }
        out
    }

    /// After a runner restart: deliver finished results, kill orphaned
    /// executions, never re-run anything.
    fn recover(self: &Arc<Self>) -> Result<()> {
        let Ok(rd) = std::fs::read_dir(self.state.join("jobs")) else { return Ok(()) };
        for e in rd.flatten() {
            let d = e.path();
            if d.join("acked").exists() {
                continue;
            }
            let Ok(spec) = parse_json::<JobSpec>(&std::fs::read(d.join("job.json")).unwrap_or_default()) else { continue };
            if !d.join("accepted").exists() {
                let _ = std::fs::write(d.join("acked"), "offer never accepted; discarded (host requeues it)");
                continue;
            }
            if d.join("result.json").exists() {
                log(&format!("recovered finished job {} (fence {}); delivering its result", spec.job_id, spec.fence_token));
                let me = self.clone();
                std::thread::spawn(move || me.deliver(&spec));
            } else if let Ok(st) = std::fs::read(d.join("started.json")) {
                if let Some(pgid) = serde_json::from_slice::<Value>(&st).ok().and_then(|v| v["pgid"].as_i64())
                    && pgroup_alive(pgid as i32)
                {
                    log(&format!("killing orphaned execution of {} (pgid {pgid})", spec.job_id));
                    kill_group(pgid as i32);
                }
                log(&format!("job {} was interrupted by a runner restart; reporting, not re-running", spec.job_id));
            }
        }
        Ok(())
    }

    pub fn run(self: Arc<Self>) -> Result<()> {
        std::fs::create_dir_all(self.state.join("jobs"))?;
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.state.join("runner.lock"))?;
        if lock.try_lock().is_err() {
            bail!("another orbd-runner is using {}", self.state.display());
        }
        log(&format!("runner {} ({}) {} {} ops={:?}", self.client.id.runner_id, self.client.id.name, self.caps.os, self.caps.arch, self.caps.operations));
        self.recover()?;
        let hb = self.clone();
        std::thread::spawn(move || hb.heartbeat_loop());
        let mut backoff = 500u64;
        loop {
            let free = self.max.saturating_sub(self.active.lock().unwrap().len());
            if free == 0 {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            match self.client.json("/v1/poll", &json!({ "slots": free, "wait_ms": 15000 }), Duration::from_secs(40)) {
                Ok((200, v)) => {
                    backoff = 500;
                    if v["job"].is_object() {
                        match serde_json::from_value::<JobSpec>(v["job"].clone()) {
                            Ok(spec) => self.clone().start(spec),
                            Err(e) => log(&format!("unparseable job: {e}")),
                        }
                    }
                }
                Ok((403, v)) => bail!("control host refused this runner: {}", v["error"].as_str().unwrap_or("revoked")),
                Ok((code, v)) => {
                    log(&format!("poll: HTTP {code} {v}"));
                    std::thread::sleep(Duration::from_millis(backoff));
                }
                Err(e) => {
                    log(&format!("control host unreachable ({e}); retrying"));
                    std::thread::sleep(Duration::from_millis(backoff));
                    backoff = (backoff * 2).min(5000);
                }
            }
        }
    }

    fn heartbeat_loop(self: Arc<Self>) {
        loop {
            let body = json!({ "capabilities": self.caps, "local_jobs": self.local_jobs() });
            match self.client.json("/v1/heartbeat", &body, Duration::from_secs(15)) {
                Ok((200, v)) => {
                    for c in v["cancel"].as_array().cloned().unwrap_or_default() {
                        let (job, fence) = (c["job_id"].as_str().unwrap_or(""), c["fence_token"].as_i64().unwrap_or(-1));
                        if let Some(a) = self.active.lock().unwrap().get(job).filter(|a| a.fence == fence) {
                            log(&format!("host cancelled {job} (fence {fence})"));
                            a.cancel.store(true, Ordering::SeqCst);
                            if let Some(p) = *a.pgid.lock().unwrap() {
                                kill_group(p);
                            }
                        }
                    }
                    for f in v["forget"].as_array().cloned().unwrap_or_default() {
                        let (job, fence) = (f["job_id"].as_str().unwrap_or(""), f["fence_token"].as_i64().unwrap_or(-1));
                        let d = job_dir(&self.state, job, fence);
                        if d.exists() && !d.join("result.json").exists() {
                            let _ = std::fs::write(d.join("acked"), "interrupted; host acknowledged");
                        }
                    }
                }
                Ok((403, _)) => {
                    log("this runner has been revoked; stopping");
                    std::process::exit(4);
                }
                Ok((code, v)) => log(&format!("heartbeat: HTTP {code} {v}")),
                Err(e) => log(&format!("heartbeat failed: {e}")),
            }
            std::thread::sleep(Duration::from_secs(self.heartbeat_secs));
        }
    }

    fn start(self: Arc<Self>, spec: JobSpec) {
        let dir = job_dir(&self.state, &spec.job_id, spec.fence_token);
        if dir.exists() {
            log(&format!("job {} fence {} is already journaled; not starting it twice", spec.job_id, spec.fence_token));
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&dir).map_err(anyhow::Error::from).and_then(|_| atomic_write(&dir.join("job.json"), &serde_json::to_vec_pretty(&spec)?)) {
            log(&format!("cannot journal job {}: {e}", spec.job_id));
            return;
        }
        // Run only what the host has recorded as accepted by us.
        let mut accepted = false;
        for i in 0..8 {
            match self.client.json(&format!("/v1/jobs/{}/accept", spec.job_id), &json!({ "fence_token": spec.fence_token }), Duration::from_secs(10)) {
                Ok((200, _)) => {
                    accepted = true;
                    break;
                }
                Ok((code, v)) => {
                    log(&format!("offer {} refused ({code}): {v}", spec.job_id));
                    break;
                }
                Err(e) => {
                    log(&format!("cannot accept {} yet ({e})", spec.job_id));
                    std::thread::sleep(Duration::from_millis(300 * (i + 1)));
                }
            }
        }
        if !accepted {
            let _ = std::fs::write(dir.join("acked"), "offer not accepted; not run");
            return;
        }
        let _ = std::fs::write(dir.join("accepted"), now_ms().to_string());
        let a = Active { fence: spec.fence_token, pgid: Arc::new(Mutex::new(None)), cancel: Arc::new(AtomicBool::new(false)) };
        let (pgid, cancel) = (a.pgid.clone(), a.cancel.clone());
        self.active.lock().unwrap().insert(spec.job_id.clone(), a);
        log(&format!("leased {} op={} fence={} attempt={}", spec.job_id, spec.operation, spec.fence_token, spec.attempt));
        std::thread::spawn(move || {
            let result = self.execute(&spec, &dir, &pgid, &cancel);
            match atomic_write(&dir.join("result.json"), &serde_json::to_vec_pretty(&result).unwrap()) {
                Ok(()) => log(&format!("finished {}: {} exit={:?} tests={:?}", spec.job_id, result.status, result.exit_code, result.tests)),
                Err(e) => log(&format!("cannot persist result of {}: {e}", spec.job_id)),
            }
            self.active.lock().unwrap().remove(&spec.job_id);
            self.deliver(&spec);
        });
    }

    fn post_events(&self, spec: &JobSpec, seq: u64, lines: &[String]) -> bool {
        let body = json!({ "fence_token": spec.fence_token, "from_seq": seq, "events": lines.iter().map(|l| json!({ "type": "log", "line": l })).collect::<Vec<_>>() });
        matches!(self.client.json(&format!("/v1/jobs/{}/events", spec.job_id), &body, Duration::from_secs(15)), Ok((200, _)))
    }

    fn execute(&self, spec: &JobSpec, dir: &Path, pgid_slot: &Arc<Mutex<Option<i32>>>, cancel: &Arc<AtomicBool>) -> JobResult {
        let started = now_ms();
        let mut res = JobResult {
            job_id: spec.job_id.clone(), fence_token: spec.fence_token, status: "error".into(), exit_code: None, duration_ms: 0,
            started_at: started, finished_at: started, argv: vec![], tests: TestSummary::default(), diagnostics: vec![],
            artifacts: vec![], log_tail: String::new(), detail: None,
        };
        let fail = |mut r: JobResult, status: &str, why: String| {
            r.status = status.into();
            r.detail = Some(why);
            r.finished_at = now_ms();
            r
        };
        let ws = self.state.join("work").join(format!("{}-{}", spec.job_id, spec.fence_token));
        let _ = std::fs::remove_dir_all(&ws);
        let (src, out, home, tmp) = (ws.join("src"), ws.join("out"), ws.join("home"), ws.join("tmp"));
        for d in [&src, &out, &home, &tmp] {
            if let Err(e) = std::fs::create_dir_all(d) {
                return fail(res, "error", format!("workspace: {e}"));
            }
        }
        // Source: content-addressed, size-limited, verified before use.
        if spec.source.size > spec.limits.max_source_bytes {
            return fail(res, "rejected", format!("source bundle of {} bytes exceeds the limit", spec.source.size));
        }
        let blob = match self.client.call("GET", &format!("/v1/blobs/{}?job={}&fence={}", spec.source.sha256, spec.job_id, spec.fence_token), b"", Duration::from_secs(300)) {
            Ok(r) if r.status == 200 => r.body,
            Ok(r) => return fail(res, "error", format!("source download HTTP {}", r.status)),
            Err(e) => return fail(res, "error", format!("source download failed: {e}")),
        };
        if blob.len() as u64 != spec.source.size || sha256_hex(&blob) != spec.source.sha256 {
            return fail(res, "rejected", "source bundle does not match its sha256/size".into());
        }
        if let Err(e) = crate::tarx::extract(&blob, &src, spec.limits.max_source_bytes.saturating_mul(4)) {
            return fail(res, "rejected", format!("unsafe or invalid source bundle: {e}"));
        }
        let plan = match ops::plan(&spec.operation, &spec.args, &src, &out) {
            Ok(p) => p,
            Err(e) => return fail(res, "rejected", format!("{e}")),
        };
        if let Some(tool) = ops::required_tool(&spec.operation)
            && !self.caps.toolchains.contains_key(tool)
        {
            return fail(res, "rejected", format!("toolchain {tool} is not available on this runner"));
        }
        let mut argv = plan.argv.clone();
        if plan.sandbox && cfg!(target_os = "macos") {
            let profile = sandbox_profile(&ws, &home_dir());
            argv = [vec!["/usr/bin/sandbox-exec".to_string(), "-p".into(), profile], argv].concat();
        }
        res.argv = plan.argv.clone();
        let _ = atomic_write(&dir.join("started.json"), json!({ "at": now_ms(), "runner_pid": std::process::id() }).to_string().as_bytes());
        let limit_ms = ((spec.timeout_secs * 1000) as i64).min(spec.deadline_at - now_ms());
        if limit_ms <= 0 {
            return fail(res, "timed_out", "deadline passed before start".into());
        }
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(&src)
            .env_clear()
            .env("PATH", &self.path_env)
            .env("HOME", &home)
            .env("TMPDIR", &tmp)
            .env("LANG", "en_US.UTF-8")
            .env("CI", "1")
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Ok(d) = std::env::var("DEVELOPER_DIR") {
            cmd.env("DEVELOPER_DIR", d);
        }
        let cpu = (limit_ms / 1000 + 60) as libc::rlim_t;
        unsafe {
            cmd.pre_exec(move || {
                let set = |res, v: libc::rlim_t| {
                    let l = libc::rlimit { rlim_cur: v, rlim_max: v };
                    libc::setrlimit(res, &l);
                };
                set(libc::RLIMIT_CPU, cpu);
                set(libc::RLIMIT_FSIZE, 4 << 30);
                Ok(())
            });
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return fail(res, "rejected", format!("cannot start {}: {e}", argv[0])),
        };
        let pgid = child.id() as i32;
        *pgid_slot.lock().unwrap() = Some(pgid);
        let _ = atomic_write(&dir.join("started.json"), json!({ "at": now_ms(), "runner_pid": std::process::id(), "pgid": pgid }).to_string().as_bytes());
        // Capture combined output (bounded) and stream lines as events.
        let logbuf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let pending = Arc::new(Mutex::new(Vec::<String>::new()));
        let max_log = spec.limits.max_log_bytes as usize;
        let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)]
            .into_iter()
            .flatten()
            .map(|r| {
                let (logbuf, pending) = (logbuf.clone(), pending.clone());
                std::thread::spawn(move || {
                    for line in BufReader::new(r).lines().map_while(Result::ok) {
                        let mut l = logbuf.lock().unwrap();
                        if l.len() < max_log {
                            l.extend_from_slice(line.as_bytes());
                            l.push(b'\n');
                        }
                        let mut p = pending.lock().unwrap();
                        if p.len() < 2000 {
                            p.push(line);
                        }
                    }
                })
            })
            .collect();
        let until = now_ms() + limit_ms;
        let (mut seq, mut last_flush, mut timed_out) = (0u64, now_ms(), false);
        let status = loop {
            if let Ok(Some(st)) = child.try_wait() {
                break Some(st);
            }
            if now_ms() > until || cancel.load(Ordering::SeqCst) {
                timed_out = now_ms() > until;
                kill_group(pgid);
                break child.wait().ok();
            }
            if now_ms() - last_flush > 1000 {
                let batch: Vec<String> = std::mem::take(&mut *pending.lock().unwrap());
                if !batch.is_empty() {
                    if self.post_events(spec, seq, &batch) {
                        seq += batch.len() as u64;
                    } else {
                        // Offline: keep only the log (authoritative copy is the log artifact).
                        seq += batch.len() as u64;
                    }
                }
                last_flush = now_ms();
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        kill_group(pgid); // no stragglers
        for r in readers {
            let _ = r.join();
        }
        let batch: Vec<String> = std::mem::take(&mut *pending.lock().unwrap());
        if !batch.is_empty() {
            let _ = self.post_events(spec, seq, &batch);
        }
        let log_bytes = logbuf.lock().unwrap().clone();
        // Do not reveal the runner's filesystem layout to the control host or model.
        let (src_s, ws_s) = (src.to_string_lossy().to_string(), ws.to_string_lossy().to_string());
        let redact = |t: &str| t.replace(&src_s, "<src>").replace(&ws_s, "<ws>");
        let log_text = redact(&ops::strip_ansi(&String::from_utf8_lossy(&log_bytes)));
        let log_bytes = log_text.clone().into_bytes();
        res.argv = res.argv.iter().map(|a| redact(a)).collect();
        res.exit_code = status.and_then(|s| s.code());
        res.finished_at = now_ms();
        res.duration_ms = (res.finished_at - started) as u64;
        res.tests = ops::parse_tests(&log_text);
        res.diagnostics = ops::parse_diagnostics(&log_text, Path::new("<src>"));
        let tail_start = log_text.len().saturating_sub(4000);
        let mut ts = tail_start;
        while !log_text.is_char_boundary(ts) {
            ts += 1;
        }
        res.log_tail = log_text[ts..].to_string();
        res.status = if cancel.load(Ordering::SeqCst) && !timed_out {
            "cancelled".into()
        } else if timed_out {
            "timed_out".into()
        } else if res.exit_code == Some(0) {
            "succeeded".into()
        } else {
            "failed".into()
        };
        // Artifacts: log, diagnostics, declared outputs (files only), each bounded.
        let art_dir = dir.join("artifacts");
        let _ = std::fs::create_dir_all(&art_dir);
        let diag_json = serde_json::to_string_pretty(&res.diagnostics).unwrap();
        let mut add = |name: &str, bytes: &[u8]| {
            if bytes.len() as u64 > spec.limits.max_artifact_bytes {
                res.detail = Some(format!("artifact {name} exceeds the size limit; omitted"));
                return;
            }
            if std::fs::write(art_dir.join(name), bytes).is_ok() {
                res.artifacts.push(ArtifactRef { name: name.into(), sha256: sha256_hex(bytes), size: bytes.len() as u64 });
            }
        };
        add("log.txt", &log_bytes);
        add("diagnostics.json", diag_json.as_bytes());
        for (name, path) in &plan.outputs {
            if path.is_file()
                && let Ok(b) = std::fs::read(path)
            {
                add(name, &b);
            }
        }
        res
    }

    /// Upload artifacts and the result until the host accepts it (or says
    /// the fence is stale). Safe to repeat: the host is idempotent.
    fn deliver(&self, spec: &JobSpec) {
        let dir = job_dir(&self.state, &spec.job_id, spec.fence_token);
        let Ok(result) = parse_json::<JobResult>(&std::fs::read(dir.join("result.json")).unwrap_or_default()) else { return };
        let mut backoff = 500u64;
        loop {
            let attempt = (|| -> Result<Option<String>> {
                for a in &result.artifacts {
                    let bytes = std::fs::read(dir.join("artifacts").join(&a.name))?;
                    let r = self.client.call("PUT", &format!("/v1/blobs/{}?job={}&fence={}", a.sha256, spec.job_id, spec.fence_token), &bytes, Duration::from_secs(300))?;
                    if r.status == 409 {
                        return Ok(Some(String::from_utf8_lossy(&r.body).to_string()));
                    }
                    if r.status != 200 {
                        bail!("artifact upload HTTP {}", r.status);
                    }
                }
                let (code, v) = self.client.json(&format!("/v1/jobs/{}/result", spec.job_id), &serde_json::to_value(&result)?, Duration::from_secs(60))?;
                match code {
                    200 => Ok(None),
                    409 => Ok(Some(v.to_string())),
                    _ => bail!("result HTTP {code}: {v}"),
                }
            })();
            match attempt {
                Ok(None) => {
                    let _ = std::fs::write(dir.join("acked"), "accepted");
                    log(&format!("result of {} (fence {}) accepted", spec.job_id, spec.fence_token));
                    break;
                }
                Ok(Some(why)) => {
                    let _ = std::fs::write(dir.join("acked"), format!("stale: {why}"));
                    log(&format!("result of {} (fence {}) rejected as stale: {why}", spec.job_id, spec.fence_token));
                    break;
                }
                Err(e) => {
                    log(&format!("cannot deliver result of {} yet ({e}); will retry", spec.job_id));
                    std::thread::sleep(Duration::from_millis(backoff));
                    backoff = (backoff * 2).min(5000);
                }
            }
        }
        let _ = std::fs::remove_dir_all(self.state.join("work").join(format!("{}-{}", spec.job_id, spec.fence_token)));
    }
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/var/empty".into()))
}

/// macOS Seatbelt profile: no network; writes only to the workspace and temp
/// dirs; the user's home is unreadable except the workspace and developer
/// toolchains. Applied to SwiftPM and bun operations.
pub fn sandbox_profile(ws: &Path, home: &Path) -> String {
    let (ws, home) = (ws.to_string_lossy(), home.to_string_lossy());
    format!(
        r#"(version 1)
(allow default)
(deny network*)
(allow network* (local unix))
(deny file-write*)
(allow file-write* (subpath "{ws}") (subpath "/private/var/folders") (subpath "/private/tmp") (literal "/dev/null") (literal "/dev/dtracehelper") (regex #"^/dev/fd/"))
(deny file-read* (subpath "{home}"))
(allow file-read* (subpath "{ws}") (subpath "{home}/Library/Developer/Toolchains") (subpath "{home}/.swiftpm/configuration"))
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn toolchain_checks_run_at_the_same_time() {
        let slow: &[&str] = &["sh", "-c", "sleep 1; echo x"];
        let checks: &[(&str, &[&str])] = &[("a", slow), ("b", slow), ("c", slow), ("d", slow)];
        let start = Instant::now();
        let found = version_lines(checks, PROBE_DEADLINE);
        let took = start.elapsed();
        let want: Vec<(String, String)> = ["a", "b", "c", "d"].map(|n| (n.to_string(), "x".to_string())).into();
        assert_eq!(found.into_iter().collect::<Vec<_>>(), want);
        // One after another they take 4 s; together, about as long as one.
        assert!(took < Duration::from_millis(2500), "four 1 s checks took {took:?}");
    }

    #[test]
    fn a_check_that_fails_or_runs_past_its_deadline_is_absent() {
        let checks: &[(&str, &[&str])] = &[
            ("ok", &["sh", "-c", "echo; echo '  v1.2  '"]),
            ("slow", &["sleep", "30"]),
            ("fails", &["sh", "-c", "echo v9; exit 1"]),
            ("missing", &["/nonexistent/orbd-runner-test-tool"]),
        ];
        let start = Instant::now();
        let found = version_lines(checks, Duration::from_millis(300));
        assert_eq!(found, std::collections::BTreeMap::from([("ok".to_string(), "v1.2".to_string())]));
        // The overdue `sleep 30` is killed and reaped, not waited out.
        assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
    }
}
