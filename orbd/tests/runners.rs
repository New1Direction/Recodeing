//! Spike 003: remote runners. Real control host (`orbd host runnerd`), real
//! runner processes (`orbd-runner`), real orbs, real network partitions
//! (a relay we can cut), real crashes. The runner here is Linux: macOS/Xcode
//! behaviour is NOT exercised by these tests (see docs/runners.md).
mod common;
use common::{matrix, require_docker, serial};
use orbd_runner::proto;
use serde_json::{Value, json};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const LEASE_MS: &str = "6000";

fn rnd() -> String {
    hex::encode(proto::random_bytes::<3>())
}

/// The runner is another package, so `cargo test` does not rebuild its binary:
/// build it once per test process so tests never run a stale runner.
pub fn runner_bin() -> PathBuf {
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        let ok = Command::new(env!("CARGO"))
            .args(["build", "-q", "-p", "orbd-runner"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap()
            .success();
        assert!(ok, "cargo build -p orbd-runner failed");
    });
    Path::new(env!("CARGO_BIN_EXE_orbd")).with_file_name("orbd-runner")
}

pub fn swift_bin_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ORBD_TEST_SWIFT_BIN") {
        return Some(PathBuf::from(p));
    }
    let home = PathBuf::from(std::env::var("HOME").ok()?).join(".local/swift");
    std::fs::read_dir(&home)
        .ok()?
        .flatten()
        .map(|e| e.path().join("usr/bin"))
        .find(|p| p.join("swift").exists())
}

/// A TCP relay between runner and control host that the test can cut.
#[derive(Clone)]
pub struct Relay {
    pub port: u16,
    up: Arc<AtomicBool>,
    conns: Arc<Mutex<Vec<TcpStream>>>,
}

impl Relay {
    pub fn start(upstream: u16) -> Relay {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let r = Relay {
            port: l.local_addr().unwrap().port(),
            up: Arc::new(AtomicBool::new(true)),
            conns: Arc::new(Mutex::new(vec![])),
        };
        let r2 = r.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                if !r2.up.load(Ordering::SeqCst) {
                    let _ = c.shutdown(Shutdown::Both);
                    continue;
                }
                let Ok(u) = TcpStream::connect(("127.0.0.1", upstream)) else {
                    continue;
                };
                r2.conns
                    .lock()
                    .unwrap()
                    .extend([c.try_clone().unwrap(), u.try_clone().unwrap()]);
                let (mut c1, mut u1) = (c.try_clone().unwrap(), u.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut c1, &mut u1);
                    let _ = u1.shutdown(Shutdown::Write);
                });
                let (mut u2, mut c2) = (u, c);
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut u2, &mut c2);
                    let _ = c2.shutdown(Shutdown::Write);
                });
            }
        });
        r
    }

    /// Network partition: drop live connections and refuse new ones.
    pub fn down(&self) {
        self.up.store(false, Ordering::SeqCst);
        for c in self.conns.lock().unwrap().drain(..) {
            let _ = c.shutdown(Shutdown::Both);
        }
    }

    pub fn up(&self) {
        self.up.store(true, Ordering::SeqCst);
    }
}

pub struct Ctl {
    pub dir: PathBuf,
    pub home: PathBuf,
    pub port: u16,
    runnerd: Child,
    pub orbs: Vec<String>,
    pub runners: Vec<Child>,
}

impl Default for Ctl {
    fn default() -> Self {
        Self::new()
    }
}

impl Ctl {
    pub fn new() -> Ctl {
        require_docker();
        let dir = std::env::temp_dir().join(format!("orbd-runners-{}", rnd()));
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let runnerd = Command::new(env!("CARGO_BIN_EXE_orbd"))
            .args(["host", "runnerd", "--bind", &format!("127.0.0.1:{port}")])
            .env("ORBD_HOME", &home)
            .env("ORBD_RUNNER_LEASE_MS", LEASE_MS)
            .env("ORBD_RUNNER_OFFER_MS", "4000")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.join("runnerd.log")).unwrap())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < until, "runnerd did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        Ctl {
            dir,
            home,
            port,
            runnerd,
            orbs: vec![],
            runners: vec![],
        }
    }

    pub fn host(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_orbd"))
            .arg("host")
            .args(args)
            .env("ORBD_HOME", &self.home)
            .output()
            .unwrap()
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let o = self.host(args);
        assert!(
            o.status.success(),
            "orbd host {args:?}:\n{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    /// An orb from a fixture repo (optionally tweaked before the commit).
    pub fn orb(&mut self, fixture: &str, tweak: impl FnOnce(&Path)) -> String {
        let repo = self.dir.join(format!("repo-{}", rnd()));
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(fixture);
        assert!(
            Command::new("cp")
                .arg("-a")
                .arg(&src)
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(repo.join("nonce.txt"), rnd()).unwrap();
        tweak(&repo);
        for a in [
            vec!["init", "-q"],
            vec!["add", "-A"],
            vec![
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&repo)
                    .args(&a)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let name = format!("{}-{}", fixture.replace('_', "-"), rnd());
        self.ok(&["create", &name, "--repo", repo.to_str().unwrap()]);
        self.orbs.push(name.clone());
        name
    }

    pub fn token(&self, name: &str) -> String {
        self.ok(&["runner", "token", "--name", name])
            .trim()
            .to_string()
    }

    pub fn enroll(&self, name: &str, control_port: u16) -> PathBuf {
        let state = self.dir.join(format!("runner-{name}"));
        let o = Command::new(runner_bin())
            .args([
                "enroll",
                "--control",
                &format!("http://127.0.0.1:{control_port}"),
                "--token",
                &self.token(name),
                "--name",
                name,
                "--state-dir",
            ])
            .arg(&state)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        state
    }

    pub fn run_runner(&mut self, state: &Path, log: &str, max: usize) -> usize {
        let mut path = std::env::var("PATH").unwrap();
        if let Some(s) = swift_bin_dir() {
            path = format!("{}:{path}", s.display());
        }
        let child = Command::new(runner_bin())
            .args(["run", "--state-dir"])
            .arg(state)
            .args(["--max-concurrent", &max.to_string()])
            .env("PATH", path)
            .env("ORBD_RUNNER_HEARTBEAT_SECS", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.dir.join(log)).unwrap())
            .spawn()
            .unwrap();
        self.runners.push(child);
        self.runners.len() - 1
    }

    pub fn kill_runner(&mut self, i: usize) {
        let _ = self.runners[i].kill();
        let _ = self.runners[i].wait();
    }

    pub fn job(&self, id: &str) -> Value {
        serde_json::from_str(&self.ok(&["runner", "job", id])).unwrap()
    }

    pub fn job_with_log(&self, id: &str) -> Value {
        serde_json::from_str(&self.ok(&["runner", "job", id, "--log"])).unwrap()
    }

    pub fn wait_job(
        &self,
        id: &str,
        pred: impl Fn(&Value) -> bool,
        what: &str,
        secs: u64,
    ) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let j = self.job(id);
            if pred(&j) {
                return j;
            }
            assert!(
                Instant::now() < until,
                "timed out waiting for {what}: {}\n{}",
                serde_json::to_string_pretty(&j).unwrap(),
                self.logs()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn logs(&self) -> String {
        let mut s = String::new();
        for e in std::fs::read_dir(&self.dir).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "log") {
                s += &format!(
                    "--- {}\n{}",
                    e.path().display(),
                    std::fs::read_to_string(e.path()).unwrap_or_default()
                );
            }
        }
        s
    }

    pub fn event_types(j: &Value) -> Vec<String> {
        j["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["type"].as_str().unwrap().to_string())
            .collect()
    }

    pub fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.home.join("host.db")).unwrap()
    }

    /// A raw signed request as a given runner identity (for protocol tests).
    pub fn signed(
        &self,
        state: &Path,
        method: &str,
        path: &str,
        body: &[u8],
        nonce: Option<&str>,
    ) -> (u16, String) {
        let id: Value =
            serde_json::from_slice(&std::fs::read(state.join("identity.json")).unwrap()).unwrap();
        let key = proto::signing_key_from_hex(id["key_hex"].as_str().unwrap()).unwrap();
        let (ts, nonce) = (
            proto::now_ms(),
            nonce
                .map(str::to_string)
                .unwrap_or_else(|| hex::encode(proto::random_bytes::<16>())),
        );
        let sig = proto::sign_hex(
            &key,
            &proto::request_message(method, path, ts, &nonce, body),
        );
        let headers = vec![
            (
                "X-Orbd-Runner".into(),
                id["runner_id"].as_str().unwrap().to_string(),
            ),
            ("X-Orbd-Timestamp".into(), ts.to_string()),
            ("X-Orbd-Nonce".into(), nonce),
            ("X-Orbd-Signature".into(), sig),
        ];
        let r = orbd_runner::http::request(
            &format!("http://127.0.0.1:{}", self.port),
            method,
            path,
            &headers,
            body,
            Duration::from_secs(30),
        )
        .unwrap();
        (r.status, String::from_utf8_lossy(&r.body).to_string())
    }
}

impl Drop for Ctl {
    fn drop(&mut self) {
        for r in self.runners.iter_mut() {
            let _ = r.kill();
            let _ = r.wait();
        }
        let _ = self.runnerd.kill();
        let _ = self.runnerd.wait();
        for o in self.orbs.clone() {
            let _ = self.host(&["destroy", &o]);
        }
        let _ = self.host(&["snapshots", "delete", "sha256:"]);
        if std::env::var("ORBD_KEEP_E2E").is_err() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn evidence(name: &str, body: &str) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/runner-evidence");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), body).unwrap();
}

// ---------------------------------------------------------------------------

#[test]
fn enrollment_identity_and_request_authentication() {
    let _g = serial();
    let mut ctl = Ctl::new();
    // One-time token.
    let tok = ctl.token("r1");
    let st = ctl.dir.join("r1");
    let enroll = |token: &str, state: &Path| {
        Command::new(runner_bin())
            .args([
                "enroll",
                "--control",
                &format!("http://127.0.0.1:{}", ctl.port),
                "--token",
                token,
                "--name",
                "r1",
                "--state-dir",
            ])
            .arg(state)
            .output()
            .unwrap()
    };
    assert!(enroll(&tok, &st).status.success());
    let again = enroll(&tok, &ctl.dir.join("r1b"));
    assert!(
        !again.status.success() && String::from_utf8_lossy(&again.stderr).contains("already used")
    );
    // A token pinned to a different host key is refused by the runner (interception).
    let t2 = ctl.token("r2");
    let forged = format!("{}.{}", t2.rsplit_once('.').unwrap().0, "0".repeat(32));
    let o = enroll(&forged, &ctl.dir.join("r2"));
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr)
                .contains("does not match the token's fingerprint"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // Expired token.
    let t3 = ctl
        .ok(&["runner", "token", "--name", "r3", "--ttl-secs", "0"])
        .trim()
        .to_string();
    std::thread::sleep(Duration::from_millis(20));
    let o = enroll(&t3, &ctl.dir.join("r3"));
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("expired"));
    let mode = std::fs::metadata(st.join("identity.json"))
        .unwrap()
        .permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );

    // Signed requests: good, replayed, tampered, unsigned.
    let body = br#"{"capabilities":{},"local_jobs":[]}"#;
    assert_eq!(
        ctl.signed(&st, "POST", "/v1/heartbeat", body, Some("fixed-nonce-1"))
            .0,
        200
    );
    let (code, msg) = ctl.signed(&st, "POST", "/v1/heartbeat", body, Some("fixed-nonce-1"));
    assert_eq!((code, msg.contains("replayed")), (401, true), "{msg}");
    let id: Value =
        serde_json::from_slice(&std::fs::read(st.join("identity.json")).unwrap()).unwrap();
    let key = proto::signing_key_from_hex(id["key_hex"].as_str().unwrap()).unwrap();
    let ts = proto::now_ms();
    let sig = proto::sign_hex(
        &key,
        &proto::request_message("POST", "/v1/heartbeat", ts, "n2", body),
    );
    let tampered = orbd_runner::http::request(
        &format!("http://127.0.0.1:{}", ctl.port),
        "POST",
        "/v1/heartbeat",
        &[
            (
                "X-Orbd-Runner".into(),
                id["runner_id"].as_str().unwrap().into(),
            ),
            ("X-Orbd-Timestamp".into(), ts.to_string()),
            ("X-Orbd-Nonce".into(), "n2".into()),
            ("X-Orbd-Signature".into(), sig),
        ],
        br#"{"capabilities":{"os":"evil"},"local_jobs":[]}"#,
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(tampered.status, 401);
    let unsigned = orbd_runner::http::request(
        &format!("http://127.0.0.1:{}", ctl.port),
        "POST",
        "/v1/poll",
        &[],
        b"{}",
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(unsigned.status, 401);
    // Responses are signed by the host; the runner verifies them (a forged host is rejected).
    assert!(unsigned.header("X-Orbd-Host-Signature").is_some());

    // Capability discovery and revocation.
    let i = ctl.run_runner(&st, "r1.log", 1);
    let until = Instant::now() + Duration::from_secs(20);
    let caps = loop {
        let l: Vec<Value> = serde_json::from_str(&ctl.ok(&["runner", "list"])).unwrap();
        if l[0]["online"] == true && l[0]["toolchains"]["bun"].is_string() {
            break l[0].clone();
        }
        assert!(Instant::now() < until, "runner never came online: {l:?}");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(
        (caps["os"].as_str(), caps["arch"].as_str()),
        (Some(std::env::consts::OS), Some(std::env::consts::ARCH))
    );
    assert!(
        caps["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o == "bun_test")
    );
    ctl.ok(&["runner", "revoke", "r1"]);
    let exited = (0..100).find_map(|_| {
        std::thread::sleep(Duration::from_millis(100));
        ctl.runners[i].try_wait().unwrap()
    });
    assert_eq!(
        exited.and_then(|s| s.code()),
        Some(4),
        "revoked runner must stop"
    );
    assert_eq!(ctl.signed(&st, "POST", "/v1/heartbeat", body, None).0, 403);
    // The service refuses public binds.
    let o = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["host", "runnerd", "--bind", "0.0.0.0:7799"])
        .env("ORBD_HOME", &ctl.home)
        .output()
        .unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("public address"));
    evidence(
        "capabilities.json",
        &serde_json::to_string_pretty(&caps).unwrap(),
    );
    matrix(
        "runner enrollment: one-time token, pinned host key, expiry | PASS | reuse refused, forged fingerprint refused by runner, expired refused, identity 0600",
    );
    matrix(
        "runner requests: replay / tampered body / unsigned / revoked | PASS | 401/401/401/403; revoked runner exits; public bind refused",
    );
}

/// Core durability: partition mid-job, runner crash mid-job, offline queueing,
/// stale results, bounded concurrency.
#[test]
fn delegation_survives_partition_crash_and_offline() {
    let _g = serial();
    let mut ctl = Ctl::new();
    // A test suite slow enough to cut the network while it runs.
    let orb = ctl.orb("mathlib", |r| {
        std::fs::write(r.join("test/slow.test.ts"), "import { test, expect } from \"bun:test\";\ntest(\"slow\", async () => { await Bun.sleep(12000); expect(1).toBe(1); }, 20000);\n").unwrap();
    });
    let relay = Relay::start(ctl.port);
    let state = ctl.enroll("lin", relay.port);
    let ri = ctl.run_runner(&state, "lin.log", 1);

    // (1) Partition mid-job: the runner keeps executing; the host holds the job
    // (Stalled, never re-leased); on reconnect the single result is accepted.
    let job = ctl
        .ok(&[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "bun_test",
            "--key",
            "partition-1",
        ])
        .trim()
        .to_string();
    let j = ctl.wait_job(&job, |j| j["state"] == "Leased", "lease", 30);
    let fence = j["fence_token"].as_i64().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    relay.down();
    ctl.wait_job(
        &job,
        |j| j["state"] == "Stalled",
        "Stalled after the lease expired",
        30,
    );
    std::thread::sleep(Duration::from_secs(12)); // job finishes while the runner is cut off
    let held = ctl.job(&job);
    assert_eq!(
        (held["state"].as_str(), held["attempt"].as_i64()),
        (Some("Stalled"), Some(1)),
        "must not re-lease while the runner may still be running"
    );
    relay.up();
    let done = ctl.wait_job(
        &job,
        |j| j["state"] == "Completed",
        "completion after reconnect",
        60,
    );
    assert_eq!(
        (done["attempt"].as_i64(), done["fence_token"].as_i64()),
        (Some(1), Some(fence))
    );
    assert_eq!(done["result"]["status"], "succeeded");
    assert_eq!(done["result"]["tests"]["passed"], 3);
    let types = Ctl::event_types(&done);
    assert_eq!(
        types.iter().filter(|t| *t == "leased").count(),
        1,
        "{types:?}"
    );
    assert!(
        types.contains(&"accepted".into())
            && types.contains(&"runner_unreachable".into())
            && types.contains(&"runner_reconnected".into()),
        "{types:?}"
    );
    let journal = std::fs::read_dir(state.join("jobs"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().join("started.json").exists())
        .count();
    assert_eq!(journal, 1, "the runner executed the job exactly once");
    // Artifacts are content-addressed and verified on fetch.
    let log = done["result"]["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "log.txt")
        .unwrap()
        .clone();
    let out = ctl.dir.join("log.txt");
    ctl.ok(&[
        "runner",
        "artifact",
        log["sha256"].as_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(std::fs::read_to_string(&out).unwrap().contains("3 pass"));
    // The result receipt is the runner's signature over the exact bytes.
    let receipt = &done["result_receipt"];
    assert_eq!(
        receipt["body_sha256"].as_str(),
        done["result_sha256"].as_str()
    );
    evidence(
        "partition-job.json",
        &serde_json::to_string_pretty(&ctl.job_with_log(&job)).unwrap(),
    );
    matrix(&format!(
        "runner network partition for >lease while running bun_test | PASS | job held Stalled (attempt 1, fence {fence}), reconnected, one result accepted, journal shows one execution"
    ));

    // (2) A stale result (old fence) cannot complete a job.
    let fake = json!({ "job_id": job, "fence_token": fence - 100, "status": "succeeded", "exit_code": 0, "duration_ms": 1, "started_at": 0, "finished_at": 0,
        "argv": [], "tests": {}, "diagnostics": [], "artifacts": [], "log_tail": "", "detail": null });
    let (code, _) = ctl.signed(
        &state,
        "POST",
        &format!("/v1/jobs/{job}/result"),
        fake.to_string().as_bytes(),
        None,
    );
    assert_eq!(code, 409);
    // Artifact uploads are size-limited and digest-checked.
    let (c400, _) = ctl.signed(
        &state,
        "PUT",
        &format!("/v1/blobs/{}?job={job}&fence={fence}", "a".repeat(64)),
        b"not matching",
        None,
    );
    assert_eq!(c400, 409, "not leased anymore: rejected before reading");
    matrix("stale-fence result / artifact for a finished job | PASS | 409, job unchanged");

    // (3) Runner crash mid-job: restart reports it interrupted (no silent re-run
    // by the runner); the host retries with a new fence; the old fence is dead.
    let job2 = ctl
        .ok(&[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "bun_test",
            "--key",
            "crash-1",
        ])
        .trim()
        .to_string();
    let j2 = ctl.wait_job(&job2, |j| j["state"] == "Leased", "lease", 30);
    let f1 = j2["fence_token"].as_i64().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    ctl.kill_runner(ri);
    let orphan = std::fs::read_to_string(
        state
            .join("jobs")
            .join(format!("{job2}-{f1}"))
            .join("started.json"),
    )
    .unwrap();
    let ri = ctl.run_runner(&state, "lin2.log", 1);
    let done2 = ctl.wait_job(
        &job2,
        |j| j["state"] == "Completed",
        "retry after crash",
        90,
    );
    assert_eq!(done2["attempt"], 2);
    assert!(done2["fence_token"].as_i64().unwrap() > f1);
    let t2 = Ctl::event_types(&done2);
    assert!(t2.contains(&"retry".into()), "{t2:?}");
    let pgid: i32 = serde_json::from_str::<Value>(&orphan).unwrap()["pgid"]
        .as_i64()
        .unwrap() as i32;
    assert!(unsafe_kill0(pgid));
    let log2 = std::fs::read_to_string(ctl.dir.join("lin2.log")).unwrap();
    assert!(
        log2.contains("killing orphaned execution")
            && log2.contains("interrupted by a runner restart; reporting, not re-running"),
        "{log2}"
    );
    let (code, _) = ctl.signed(&state, "POST", &format!("/v1/jobs/{job2}/result"),
        json!({ "job_id": job2, "fence_token": f1, "status": "succeeded", "exit_code": 0, "duration_ms": 1, "started_at": 0, "finished_at": 0,
                "argv": [], "tests": {}, "diagnostics": [], "artifacts": [], "log_tail": "", "detail": null }).to_string().as_bytes(), None);
    assert_eq!(
        code, 409,
        "the interrupted attempt's fence can never complete the job"
    );
    matrix(&format!(
        "runner SIGKILL mid-job | PASS | restart killed the orphan, reported interrupted; host re-leased with fence {} > {f1}; stale fence 409",
        done2["fence_token"]
    ));

    // (4) Offline: jobs queue while no runner is connected, then run once.
    ctl.kill_runner(ri);
    let q1 = ctl
        .ok(&[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "bun_test",
            "--args",
            "{\"filter\":\"math\"}",
            "--key",
            "offline-1",
        ])
        .trim()
        .to_string();
    let q2 = ctl
        .ok(&[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "bun_test",
            "--args",
            "{\"filter\":\"math\"}",
            "--key",
            "offline-2",
        ])
        .trim()
        .to_string();
    let dup = ctl
        .ok(&[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "bun_test",
            "--args",
            "{\"filter\":\"math\"}",
            "--key",
            "offline-1",
        ])
        .trim()
        .to_string();
    assert_eq!(dup, q1, "idempotent submission");
    // A dead runner's in-flight long-poll may have been offered the job; the
    // offer is never accepted, so it returns to the queue without using an attempt.
    let q = ctl.wait_job(&q1, |j| j["state"] == "Queued", "queued while offline", 20);
    assert_eq!(q["attempt"], 0);
    let _ri = ctl.run_runner(&state, "lin3.log", 1);
    // Bounded concurrency: never two leases at once on a max-concurrent-1 runner.
    let db = ctl.db();
    let until = Instant::now() + Duration::from_secs(90);
    let mut max_leased = 0;
    loop {
        let n: i64 = db
            .query_row(
                "SELECT count(*) FROM runner_jobs WHERE state IN ('Leased','Stalled')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        max_leased = max_leased.max(n);
        let done: i64 = db
            .query_row(
                "SELECT count(*) FROM runner_jobs WHERE id IN (?1, ?2) AND state = 'Completed'",
                [&q1, &q2],
                |r| r.get(0),
            )
            .unwrap();
        if done == 2 {
            break;
        }
        assert!(
            Instant::now() < until,
            "offline jobs did not complete\n{}",
            ctl.logs()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(max_leased, 1);
    for q in [&q1, &q2] {
        assert_eq!(ctl.job(q)["attempt"], 1);
    }
    let expired = ctl.job(&q1)["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "offer_expired")
        .count();
    matrix(&format!(
        "jobs submitted while no runner is online; duplicate submission | PASS | queued ({expired} offer(s) to the dead runner's poll expired unaccepted), then each ran once (attempt 1) with at most 1 concurrent lease; duplicate key returned the same job"
    ));
    evidence(
        "runnerd.log",
        &std::fs::read_to_string(ctl.dir.join("runnerd.log")).unwrap_or_default(),
    );
}

#[cfg(target_os = "linux")]
fn unsafe_kill0(pgid: i32) -> bool {
    // true when the process group is gone
    !Path::new(&format!("/proc/{pgid}")).exists()
        || std::fs::read_to_string(format!("/proc/{pgid}/stat"))
            .map(|s| s.contains(") Z"))
            .unwrap_or(true)
}

#[cfg(target_os = "macos")]
fn unsafe_kill0(pgid: i32) -> bool {
    // true when the process group is gone (no live non-zombie process in pgid)
    if pgid <= 0 {
        return true;
    }
    if unsafe { libc::kill(-pgid, 0) } != 0 {
        return true;
    }
    let est = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if est <= 0 {
        return false;
    }
    let mut pids = vec![0 as libc::pid_t; (est as usize).saturating_add(256)];
    let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()).min(libc::c_int::MAX as usize)
        as libc::c_int;
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if count <= 0 {
        return false;
    }
    let count = (count as usize).min(pids.len());
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    !pids[..count].iter().copied().any(|pid| {
        if pid <= 0 {
            return false;
        }
        let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let ret = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut bsd).cast(), size)
        };
        ret == size && bsd.pbi_pgid == pgid as u32 && bsd.pbi_status != libc::SZOMB
    })
}

/// Native Swift on a runner (Linux toolchain here; macOS uses the same path).
#[test]
#[ignore = "needs a Swift toolchain (ORBD_TEST_SWIFT_BIN or ~/.local/swift/*/usr/bin)"]
fn swift_build_and_test_on_a_runner() {
    let _g = serial();
    assert!(swift_bin_dir().is_some(), "no Swift toolchain found");
    let mut ctl = Ctl::new();
    let orb = ctl.orb("swiftcalc", |r| {
        // A real compile error to exercise diagnostics.
        std::fs::write(
            r.join("Sources/Calc/Broken.swift"),
            "public func broken() -> Int { return undefinedThing }\n",
        )
        .unwrap();
    });
    let state = ctl.enroll("sw", ctl.port);
    ctl.run_runner(&state, "sw.log", 1);
    let j = ctl
        .ok(&[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "swift_build",
        ])
        .trim()
        .to_string();
    let r = ctl.wait_job(&j, |j| j["state"] == "Completed", "swift build", 300);
    assert_eq!(r["result"]["status"], "failed");
    let d = &r["result"]["diagnostics"][0];
    assert_eq!(
        (
            d["file"].as_str(),
            d["severity"].as_str(),
            d["line"].as_u64()
        ),
        (Some("Sources/Calc/Broken.swift"), Some("error"), Some(1)),
        "{}",
        r["result"]
    );
    ctl.ok(&["exec", &orb, "--", "rm", "Sources/Calc/Broken.swift"]);
    let t = ctl
        .ok(&["runner", "submit", "--orb-name", &orb, "--op", "swift_test"])
        .trim()
        .to_string();
    let r2 = ctl.wait_job(&t, |j| j["state"] == "Completed", "swift test", 300);
    assert_eq!(
        r2["result"]["status"], "succeeded",
        "{}",
        r2["result"]["log_tail"]
    );
    assert_eq!(r2["result"]["tests"]["passed"], 1);
    assert!(
        r2["result"]["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"].as_str().unwrap().starts_with("xunit")),
        "{}",
        r2["result"]["artifacts"]
    );
    assert_eq!(
        r2["source_identity"]["dirty"], true,
        "source identity reflects the edited working tree"
    );
    let shown = format!("{}{}", r2["result"]["argv"], r2["result"]["log_tail"]);
    assert!(
        !shown.contains(state.to_str().unwrap()) && shown.contains("<src>"),
        "runner paths leaked: {shown}"
    );
    evidence(
        "swift-build-diagnostics.json",
        &serde_json::to_string_pretty(&r).unwrap(),
    );
    evidence(
        "swift-test.json",
        &serde_json::to_string_pretty(&ctl.job_with_log(&t)).unwrap(),
    );
    matrix(
        "swift_build with a compile error, then swift_test, on a Linux runner (Swift 6.4.1) | PASS | diagnostic Sources/Calc/Broken.swift:1 error returned; tests 1 passed; xunit report artifact verified",
    );
}

// ---------------------------------------------------------------------------
// Phase 5: an orb agent delegates to a runner and continues from the result.

type Script = Arc<dyn Fn(usize, &Value) -> Value + Send + Sync>;

/// Scripted OpenRouter-compatible model (no API key here). Returns (port, served turns).
fn start_model(script: Script) -> (u16, Arc<Mutex<Vec<usize>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let served = Arc::new(Mutex::new(vec![]));
    let s2 = served.clone();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let (script, served) = (script.clone(), s2.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut first, mut len) = (String::new(), 0usize);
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
                    if line == "\r\n" {
                        break;
                    }
                }
                let body = if first.starts_with("GET") {
                    json!({ "data": [{ "id": "scripted/runner", "pricing": { "prompt": "0.000001", "completion": "0.000004" } }] }).to_string()
                } else {
                    let mut b = vec![0u8; len];
                    r.read_exact(&mut b).unwrap();
                    let req: Value = serde_json::from_slice(&b).unwrap();
                    let turn = req["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|m| m["role"] == "assistant")
                        .count();
                    served.lock().unwrap().push(turn);
                    let pt = (b.len() / 4) as i64;
                    json!({ "id": format!("gen-{turn}"), "choices": [{ "index": 0, "message": script(turn, &req), "finish_reason": "stop" }],
                            "usage": { "prompt_tokens": pt, "completion_tokens": 30, "cost": pt as f64 * 1e-6 + 30.0 * 4e-6 } }).to_string()
                };
                let _ = c.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            });
        }
    });
    (port, served)
}

fn call(turn: usize, name: &str, args: Value) -> Value {
    json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": format!("call_{turn}_0"), "type": "function",
        "function": { "name": name, "arguments": args.to_string() } }] })
}

fn last_tool(req: &Value) -> String {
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

const CLAMP_BROKEN: &str = "\n    public static func clamp(_ value: Int, _ lo: Int, _ hi: Int) -> Int {\n        Swift.min(hi, Swift.max(lo, valu))\n    }\n";
const CLAMP_TESTS: &str = "import XCTest\n@testable import Calc\n\nfinal class ClampTests: XCTestCase {\n    func testClamp() {\n        XCTAssertEqual(Calc.clamp(5, 0, 10), 5)\n        XCTAssertEqual(Calc.clamp(-3, 0, 10), 0)\n        XCTAssertEqual(Calc.clamp(42, 0, 10), 10)\n    }\n}\n";

#[test]
#[ignore = "needs a Swift toolchain (ORBD_TEST_SWIFT_BIN or ~/.local/swift/*/usr/bin)"]
fn agent_delegates_swift_tests_to_a_runner_and_survives_disconnect() {
    let _g = serial();
    assert!(swift_bin_dir().is_some(), "no Swift toolchain found");
    let script: Script = Arc::new(|turn, req| match turn {
        0 => call(0, "list_runners", json!({})),
        1 => {
            assert!(
                last_tool(req).contains("swift_test"),
                "runner list should offer swift_test: {}",
                last_tool(req)
            );
            call(1, "read_file", json!({ "path": "Sources/Calc/Calc.swift" }))
        }
        2 => call(
            2,
            "edit_file",
            json!({ "path": "Sources/Calc/Calc.swift", "old_str": "        a + b\n    }\n", "new_str": format!("        a + b\n    }}\n{CLAMP_BROKEN}") }),
        ),
        3 => call(
            3,
            "edit_file",
            json!({ "path": "Tests/CalcTests/ClampTests.swift", "old_str": "", "new_str": CLAMP_TESTS }),
        ),
        4 => call(4, "delegate_job", json!({ "operation": "swift_test" })),
        5 => {
            let r = last_tool(req);
            assert!(
                r.contains("\"status\": \"failed\"")
                    && r.contains("cannot find 'valu' in scope")
                    && r.contains("Sources/Calc/Calc.swift"),
                "{r}"
            );
            call(
                5,
                "edit_file",
                json!({ "path": "Sources/Calc/Calc.swift", "old_str": "Swift.max(lo, valu)", "new_str": "Swift.max(lo, value)" }),
            )
        }
        6 => call(6, "delegate_job", json!({ "operation": "swift_test" })),
        7 => {
            let r = last_tool(req);
            assert!(
                r.contains("\"status\": \"succeeded\"") && r.contains("\"passed\": 2"),
                "{r}"
            );
            json!({ "role": "assistant", "content": "Added Calc.clamp with XCTest coverage; swift test passes on the runner." })
        }
        _ => json!({ "role": "assistant", "content": "done" }),
    });
    let (mport, served) = start_model(script);
    let mut ctl = Ctl::new();
    let orb = ctl.orb("swiftcalc", |_| {});
    let relay = Relay::start(ctl.port);
    let state = ctl.enroll("swift-runner", relay.port);
    ctl.run_runner(&state, "swift-runner.log", 1);
    let until = Instant::now() + Duration::from_secs(30);
    while !ctl.ok(&["runner", "list"]).contains("swift_test") {
        assert!(Instant::now() < until, "runner never advertised swift_test");
        std::thread::sleep(Duration::from_millis(200));
    }
    let agentd = |ctl: &Ctl, n: usize| {
        Command::new(env!("CARGO_BIN_EXE_orbd"))
            .args(["host", "agentd"])
            .env("ORBD_HOME", &ctl.home)
            .env(
                "ORBD_MODEL_BASE_URL",
                format!("http://127.0.0.1:{mport}/v1"),
            )
            .env_remove("OPENROUTER_API_KEY")
            .env("ORBD_RUNNER_LEASE_MS", LEASE_MS)
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(ctl.dir.join(format!("agentd-{n}.log"))).unwrap())
            .spawn()
            .unwrap()
    };
    let mut ad = agentd(&ctl, 1);
    let run = ctl.ok(&["agent", "start", &orb, "--model", "scripted/runner",
        "--goal", "Add Calc.clamp(value, lo, hi) with XCTest tests. This orb has no Swift toolchain: verify on a runner.",
        "--verify", "grep -q 'func clamp' Sources/Calc/Calc.swift",
        "--verify-runner", "{\"operation\":\"swift_test\"}", "--require", "Sources/,Tests/",
        "--max-turns", "15", "--max-runner-jobs", "4", "--deadline-secs", "900"]).trim().to_string();
    let events = |ctl: &Ctl| -> Vec<Value> {
        ctl.ok(&["agent", "watch", &run, "--json"])
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let wait_ev = |ctl: &Ctl, what: &str, f: &dyn Fn(&Value) -> bool| {
        let until = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some(e) = events(ctl).into_iter().find(|e| f(e)) {
                return e;
            }
            assert!(
                Instant::now() < until,
                "timed out waiting for {what}\n{}\n{}",
                ctl.ok(&["agent", "watch", &run]),
                ctl.logs()
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    // Second delegation: cut the runner off and kill the agent supervisor mid-job.
    let sub = wait_ev(&ctl, "second delegation", &|e| {
        e["type"] == "runner_job_submitted" && e["data"]["call_id"] == "call_6_0"
    });
    let job = sub["data"]["job_id"].as_str().unwrap().to_string();
    ctl.wait_job(
        &job,
        |j| j["accepted_at"].is_i64(),
        "runner accepted the job",
        120,
    );
    relay.down();
    let _ = ad.kill();
    let _ = ad.wait();
    ctl.wait_job(
        &job,
        |j| j["state"] == "Stalled",
        "Stalled while partitioned",
        60,
    );
    std::thread::sleep(Duration::from_secs(4));
    relay.up();
    let mut ad = agentd(&ctl, 2);
    let until = Instant::now() + Duration::from_secs(600);
    let status = loop {
        let s: Value = serde_json::from_str(&ctl.ok(&["agent", "status", &run])).unwrap();
        if matches!(
            s["state"].as_str(),
            Some("Completed" | "Failed" | "Paused" | "Cancelled")
        ) {
            break s;
        }
        assert!(
            Instant::now() < until,
            "run did not finish\n{}\n{}",
            ctl.ok(&["agent", "watch", &run]),
            ctl.logs()
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    let _ = ad.kill();
    let _ = ad.wait();
    let trace = ctl.ok(&["agent", "watch", &run]);
    evidence("agent-runner-trace.txt", &trace);
    evidence(
        "agent-runner-job.json",
        &serde_json::to_string_pretty(&ctl.job_with_log(&job)).unwrap(),
    );
    assert_eq!(status["state"], "Completed", "{status}\n{trace}");

    // The delegated job ran once despite the partition and the supervisor kill.
    let j = ctl.job(&job);
    assert_eq!(
        (j["attempt"].as_i64(), j["state"].as_str()),
        (Some(1), Some("Completed"))
    );
    let types = Ctl::event_types(&j);
    assert!(
        types.contains(&"runner_unreachable".into())
            && types.contains(&"runner_reconnected".into()),
        "{types:?}"
    );
    assert_eq!(
        j["root_goal_id"], status["root_goal_id"],
        "root_goal_id travels with delegated work"
    );
    let started = std::fs::read_dir(state.join("jobs"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().join("started.json").exists())
        .count();
    let jobs: i64 = ctl
        .db()
        .query_row(
            "SELECT count(*) FROM runner_jobs WHERE run_id = ?1",
            [&run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        started as i64, jobs,
        "every runner job (2 delegated + 1 verification) executed exactly once"
    );
    assert_eq!(jobs, 3);
    // Each model turn was asked once; the agent continued from both results.
    assert_eq!(*served.lock().unwrap(), (0..=7).collect::<Vec<_>>());
    let ev = events(&ctl);
    assert!(
        ev.iter()
            .any(|e| e["type"] == "runner_event" && e["data"]["type"] == "runner_unreachable"),
        "runner history mirrored into the agent stream"
    );
    assert!(ev.iter().any(|e| e["type"] == "test_result"
        && e["data"]["phase"] == "runner"
        && e["data"]["exit_code"] == 1));
    let vr = ev
        .iter()
        .find(|e| e["type"] == "test_result" && e["data"]["phase"] == "verification_runner")
        .expect("runner verification");
    assert_eq!(vr["data"]["exit_code"], 0);
    let crit = ev.iter().find(|e| e["type"] == "verification").unwrap()["data"]["criteria"].clone();
    assert!(
        crit.as_array().unwrap().iter().any(|c| c["name"]
            .as_str()
            .unwrap()
            .starts_with("runner check")
            && c["ok"] == true),
        "{crit}"
    );
    matrix(&format!(
        "agent delegates swift_test to a runner; compile error returned as diagnostics; fixed; second job partitioned past its lease while agentd was SIGKILLed | PASS | job {job} attempt 1, Stalled -> reconnected -> one result; agent continued; runner verification passed; 3 runner jobs, 3 executions"
    ));
}

// ---------------------------------------------------------------------------
// Real remote runner acceptance (the M4 Mac). Not runnable without the Mac:
// see docs/runners.md "Mac acceptance". Env:
//   ORBD_REMOTE_HOME        control-host home (runnerd + relay running there)
//   ORBD_REMOTE_RUNNER      runner name (enrolled through the relay)
//   ORBD_REMOTE_PAUSE_FILE  the relay's --pause-file
//   ORBD_REMOTE_EXPECT_OS / _ARCH   default macos / aarch64
//   ORBD_REMOTE_PARTITION_SECS      default 45 (must exceed runnerd's lease)

fn remote_host(home: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .arg("host")
        .args(args)
        .env("ORBD_HOME", home)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "orbd host {args:?}: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
#[ignore = "needs a real remote runner (e.g. the M4 Mac); see docs/runners.md"]
fn remote_runner_acceptance() {
    let _g = serial();
    require_docker();
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let home = PathBuf::from(env("ORBD_REMOTE_HOME"));
    let runner = env("ORBD_REMOTE_RUNNER");
    let pause = PathBuf::from(env("ORBD_REMOTE_PAUSE_FILE"));
    let (want_os, want_arch) = (
        std::env::var("ORBD_REMOTE_EXPECT_OS").unwrap_or("macos".into()),
        std::env::var("ORBD_REMOTE_EXPECT_ARCH").unwrap_or("aarch64".into()),
    );
    let partition = Duration::from_secs(
        std::env::var("ORBD_REMOTE_PARTITION_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(45),
    );
    let _ = std::fs::remove_file(&pause);
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/runner-evidence/remote");
    std::fs::create_dir_all(&out).unwrap();
    let job = |id: &str| -> Value {
        serde_json::from_str(&remote_host(&home, &["runner", "job", id])).unwrap()
    };
    let wait = |id: &str, what: &str, secs: u64, f: &dyn Fn(&Value) -> bool| -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let j = job(id);
            if f(&j) {
                return j;
            }
            assert!(Instant::now() < until, "timed out waiting for {what}: {j}");
            std::thread::sleep(Duration::from_millis(500));
        }
    };

    // 2. The runner is connected and advertises what we expect.
    let list: Vec<Value> = serde_json::from_str(&remote_host(&home, &["runner", "list"])).unwrap();
    let me = list
        .iter()
        .find(|r| r["name"] == runner.as_str())
        .unwrap_or_else(|| panic!("runner {runner} not enrolled: {list:?}"))
        .clone();
    assert_eq!(
        (
            me["online"].as_bool(),
            me["os"].as_str(),
            me["arch"].as_str()
        ),
        (Some(true), Some(want_os.as_str()), Some(want_arch.as_str())),
        "{me}"
    );
    assert!(
        me["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o == "swift_test"),
        "{me}"
    );
    std::fs::write(
        out.join("01-runner.json"),
        serde_json::to_string_pretty(&me).unwrap(),
    )
    .unwrap();

    // 1. A Linux orb with the Swift fixture (plus a compile error).
    let dir = std::env::temp_dir().join(format!("orbd-remote-{}", rnd()));
    let repo = dir.join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(
        Command::new("cp")
            .arg("-a")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/swiftcalc"))
            .arg(&repo)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(repo.join("nonce.txt"), rnd()).unwrap();
    std::fs::write(
        repo.join("Sources/Calc/Broken.swift"),
        "public func broken() -> Int { return undefinedThing }\n",
    )
    .unwrap();
    for a in [
        vec!["init", "-q"],
        vec!["add", "-A"],
        vec![
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(&a)
                .status()
                .unwrap()
                .success()
        );
    }
    let orb = format!("remote-{}", rnd());
    remote_host(&home, &["create", &orb, "--repo", repo.to_str().unwrap()]);

    // 3-5. Source from the orb to the runner; native build; diagnostics back.
    let a = remote_host(
        &home,
        &[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "swift_build",
            "--runner",
            &runner,
        ],
    )
    .trim()
    .to_string();
    let ra = wait(&a, "swift_build", 900, &|j| j["state"] == "Completed");
    assert_eq!(ra["result"]["status"], "failed");
    assert!(
        ra["result"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["file"] == "Sources/Calc/Broken.swift" && d["severity"] == "error"),
        "{}",
        ra["result"]
    );
    std::fs::write(
        out.join("02-build-diagnostics.json"),
        serde_json::to_string_pretty(&ra).unwrap(),
    )
    .unwrap();
    remote_host(
        &home,
        &["exec", &orb, "--", "rm", "Sources/Calc/Broken.swift"],
    );

    // 6-7. Disconnect mid-job; reconnect; one execution, one result.
    let b = remote_host(
        &home,
        &[
            "runner",
            "submit",
            "--orb-name",
            &orb,
            "--op",
            "swift_test",
            "--runner",
            &runner,
        ],
    )
    .trim()
    .to_string();
    wait(&b, "acceptance by the runner", 300, &|j| {
        j["accepted_at"].is_i64()
    });
    std::fs::write(&pause, "partition").unwrap();
    wait(&b, "Stalled during the partition", 120, &|j| {
        j["state"] == "Stalled"
    });
    std::thread::sleep(partition.saturating_sub(Duration::from_secs(30)));
    std::fs::remove_file(&pause).unwrap();
    let rb = wait(&b, "completion after reconnect", 900, &|j| {
        j["state"] == "Completed"
    });
    let types: Vec<String> = rb["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["type"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(rb["attempt"], 1, "{types:?}");
    assert_eq!(types.iter().filter(|t| *t == "leased").count(), 1);
    assert!(
        types.contains(&"runner_unreachable".into())
            && types.contains(&"runner_reconnected".into()),
        "{types:?}"
    );
    assert_eq!(
        rb["result"]["status"], "succeeded",
        "{}",
        rb["result"]["log_tail"]
    );
    for art in rb["result"]["artifacts"].as_array().unwrap() {
        let p = dir.join(art["name"].as_str().unwrap());
        remote_host(
            &home,
            &[
                "runner",
                "artifact",
                art["sha256"].as_str().unwrap(),
                "--out",
                p.to_str().unwrap(),
            ],
        );
    }
    let full: Value =
        serde_json::from_str(&remote_host(&home, &["runner", "job", &b, "--log"])).unwrap();
    std::fs::write(
        out.join("03-test-partitioned.json"),
        serde_json::to_string_pretty(&full).unwrap(),
    )
    .unwrap();
    matrix(&format!(
        "REMOTE runner {runner} ({want_os}/{want_arch}): swift_build diagnostics; swift_test partitioned {}s mid-job | PASS | attempt 1, one lease, reconnected, verified artifacts",
        partition.as_secs()
    ));

    // 8. The orb's agent delegates to this runner and continues from its results.
    let rn = runner.clone();
    let script: Script = Arc::new(move |turn, req| match turn {
        0 => call(0, "list_runners", json!({})),
        1 => call(
            1,
            "edit_file",
            json!({ "path": "Sources/Calc/Calc.swift", "old_str": "        a + b\n    }\n", "new_str": format!("        a + b\n    }}\n{CLAMP_BROKEN}") }),
        ),
        2 => call(
            2,
            "edit_file",
            json!({ "path": "Tests/CalcTests/ClampTests.swift", "old_str": "", "new_str": CLAMP_TESTS }),
        ),
        3 => call(
            3,
            "delegate_job",
            json!({ "operation": "swift_test", "runner": rn }),
        ),
        4 => {
            assert!(
                last_tool(req).contains("cannot find 'valu' in scope"),
                "{}",
                last_tool(req)
            );
            call(
                4,
                "edit_file",
                json!({ "path": "Sources/Calc/Calc.swift", "old_str": "Swift.max(lo, valu)", "new_str": "Swift.max(lo, value)" }),
            )
        }
        5 => call(
            5,
            "delegate_job",
            json!({ "operation": "swift_test", "runner": rn }),
        ),
        6 => {
            assert!(
                last_tool(req).contains("\"status\": \"succeeded\""),
                "{}",
                last_tool(req)
            );
            json!({ "role": "assistant", "content": "clamp added; swift test passes on the runner." })
        }
        _ => json!({ "role": "assistant", "content": "done" }),
    });
    let (mport, served) = start_model(script);
    let agentd = |n: usize| {
        Command::new(env!("CARGO_BIN_EXE_orbd"))
            .args(["host", "agentd"])
            .env("ORBD_HOME", &home)
            .env(
                "ORBD_MODEL_BASE_URL",
                format!("http://127.0.0.1:{mport}/v1"),
            )
            .env_remove("OPENROUTER_API_KEY")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.join(format!("agentd-{n}.log"))).unwrap())
            .spawn()
            .unwrap()
    };
    let mut ad = agentd(1);
    let verify_runner = json!({ "operation": "swift_test", "runner": runner }).to_string();
    let run = remote_host(
        &home,
        &[
            "agent",
            "start",
            &orb,
            "--model",
            "scripted/runner",
            "--goal",
            "Add Calc.clamp with tests; verify on the runner.",
            "--verify",
            "grep -q 'func clamp' Sources/Calc/Calc.swift",
            "--verify-runner",
            &verify_runner,
            "--require",
            "Sources/,Tests/",
            "--max-turns",
            "12",
            "--deadline-secs",
            "1800",
        ],
    )
    .trim()
    .to_string();
    let events = || -> Vec<Value> {
        remote_host(&home, &["agent", "watch", &run, "--json"])
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let until = Instant::now() + Duration::from_secs(900);
    let second = loop {
        if let Some(e) = events()
            .into_iter()
            .find(|e| e["type"] == "runner_job_submitted" && e["data"]["call_id"] == "call_5_0")
        {
            break e["data"]["job_id"].as_str().unwrap().to_string();
        }
        assert!(
            Instant::now() < until,
            "no second delegation:\n{}",
            remote_host(&home, &["agent", "watch", &run])
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    wait(&second, "acceptance", 300, &|j| j["accepted_at"].is_i64());
    std::fs::write(&pause, "partition").unwrap();
    let _ = ad.kill();
    let _ = ad.wait();
    wait(&second, "Stalled", 120, &|j| j["state"] == "Stalled");
    std::fs::remove_file(&pause).unwrap();
    let mut ad = agentd(2);
    let until = Instant::now() + Duration::from_secs(1800);
    let st = loop {
        let s: Value =
            serde_json::from_str(&remote_host(&home, &["agent", "status", &run])).unwrap();
        if matches!(
            s["state"].as_str(),
            Some("Completed" | "Failed" | "Paused" | "Cancelled")
        ) {
            break s;
        }
        assert!(Instant::now() < until, "agent run did not finish");
        std::thread::sleep(Duration::from_secs(1));
    };
    let _ = ad.kill();
    let _ = ad.wait();
    std::fs::write(
        out.join("04-agent-trace.txt"),
        remote_host(&home, &["agent", "watch", &run]),
    )
    .unwrap();
    std::fs::write(
        out.join("05-agent-status.json"),
        serde_json::to_string_pretty(&st).unwrap(),
    )
    .unwrap();
    if let Some(r) = st["receipt"].as_str() {
        let _ = std::fs::copy(r, out.join("06-receipt.json"));
    }
    assert_eq!(st["state"], "Completed", "{st}");
    let j2 = job(&second);
    assert_eq!(j2["attempt"], 1);
    assert_eq!(
        *served.lock().unwrap(),
        (0..=6).collect::<Vec<_>>(),
        "each model turn asked once"
    );
    let crit = events()
        .into_iter()
        .find(|e| e["type"] == "verification")
        .unwrap()["data"]["criteria"]
        .clone();
    assert!(
        crit.as_array().unwrap().iter().any(|c| c["name"]
            .as_str()
            .unwrap()
            .starts_with("runner check")
            && c["ok"] == true),
        "{crit}"
    );
    remote_host(&home, &["destroy", &orb]);
    let _ = std::fs::remove_dir_all(&dir);
    matrix(&format!(
        "REMOTE agent run on {runner}: delegated swift_test (compile error -> fix), partition + agentd SIGKILL mid-job | PASS | continued from results, runner verification passed, each turn once"
    ));
}
