//! Spike 002: sandboxed orbs, real snapshots, many orbs, portals.
//! Real Docker, real `docker commit`, real HTTP through the portal proxy.
mod common;
use common::{matrix, require_docker, serial};
use serde_json::Value;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const SECRET: &str = "platform-secret-value-8c1f";

struct Plat {
    dir: PathBuf,
    home: PathBuf,
    repo: PathBuf,
    names: Vec<String>,
    serve: Option<Child>,
}

fn rnd() -> String {
    let mut b = [0u8; 3];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Plat {
    fn new(tweak: impl FnOnce(&Path)) -> Plat {
        require_docker();
        let dir = std::env::temp_dir().join(format!("orbd-plat-{}", rnd()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project");
        assert!(Command::new("cp").arg("-a").arg(&fixture).arg(&repo).status().unwrap().success());
        // Unique tree per test run => unique environment key.
        std::fs::write(repo.join("nonce.txt"), rnd()).unwrap();
        tweak(&repo);
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        Plat { home: dir.join("home"), repo, dir, names: vec![], serve: None }
    }

    fn name(&mut self, base: &str) -> String {
        let n = format!("{base}-{}", rnd());
        self.names.push(n.clone());
        n
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_orbd"));
        c.arg("host").args(args).env("ORBD_HOME", &self.home);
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

    fn create(&self, name: &str) -> String {
        self.ok(&["create", name, "--repo", self.repo.to_str().unwrap()])
    }

    fn status(&self, name: &str) -> Value {
        serde_json::from_str(&self.ok(&["status", name])).unwrap()
    }

    fn exec(&self, name: &str, sh: &str) -> String {
        self.ok(&["exec", name, "--", "bash", "-c", sh])
    }

    fn lines(&self, name: &str, file: &str) -> Vec<String> {
        self.exec(name, &format!("cat {file} 2>/dev/null || true")).lines().map(str::to_string).collect()
    }

    fn container(&self, name: &str) -> String {
        self.status(name)["host"]["container_id"].as_str().unwrap().to_string()
    }

    fn state_dir(&self, name: &str) -> PathBuf {
        PathBuf::from(self.status(name)["host"]["state_dir"].as_str().unwrap())
    }

    fn token(&self, name: &str) -> String {
        let url = self.ok(&["portal-url", name, "web"]);
        url.lines().next().unwrap().split("orb_token=").nth(1).unwrap().trim().to_string()
    }

    fn docker(args: &[&str]) -> String {
        let o = Command::new("docker").args(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn task(&self, name: &str, id: i64) -> Value {
        self.status(name)["orb"]["tasks"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone()
    }

    fn wait(&self, what: &str, secs: u64, mut f: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(secs);
        while !f() {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    /// Starts the portal on an ephemeral port; returns that port.
    fn serve(&mut self) -> u16 {
        let mut child = self.cmd(&["serve", "--bind", "127.0.0.1:0"]).stderr(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stderr.as_mut().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim().rsplit(':').next().unwrap().parse().unwrap();
        self.serve = Some(child);
        port
    }
}

impl Drop for Plat {
    fn drop(&mut self) {
        if let Some(mut s) = self.serve.take() {
            let _ = s.kill();
            let _ = s.wait();
        }
        for n in self.names.clone() {
            let _ = self.run(&["destroy", &n]);
        }
        let _ = self.run(&["snapshots", "delete", "sha256:"]);
        if std::env::var("ORBD_KEEP_E2E").is_err() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn git(repo: &Path, args: &[&str]) {
    assert!(Command::new("git").arg("-C").arg(repo).args(args).status().unwrap().success());
}

fn commit(repo: &Path, msg: &str) {
    git(repo, &["add", "-A"]);
    git(repo, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", msg]);
}

/// Minimal HTTP/1.0 client: (status, headers+body).
fn http(port: u16, host: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let code = out.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (code, out)
}

fn body(resp: &str) -> &str {
    resp.split("\r\n\r\n").nth(1).unwrap_or("")
}

#[test]
fn platform_lifecycle_snapshots_portals() {
    let _g = serial();
    let mut p = Plat::new(|_| {});
    let mut set = p.cmd(&["secret", "set", "TOKEN"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    set.stdin.take().unwrap().write_all(SECRET.as_bytes()).unwrap();
    assert!(set.wait().unwrap().success());
    assert_eq!(p.ok(&["secret", "list"]).trim(), "ORB_SECRET_TOKEN");

    // --- create A: setup runs inside the sandbox, snapshot is published.
    let a = p.name("alpha");
    let out = p.create(&a);
    assert!(out.contains("provisioned by setup"), "{out}");
    let st = p.status(&a);
    assert_eq!(st["host"]["state"], "Running");
    assert_eq!(st["orb"]["orb"]["provision_state"], "Provisioned");
    let hooks = st["orb"]["hook_runs"].as_array().unwrap();
    assert_eq!(hooks.iter().filter(|h| h["kind"] == "setup" && h["status"] == "Succeeded").count(), 1);
    assert_eq!(p.lines(&a, "prepared/setup-runs.log").len(), 1);
    let resume = p.lines(&a, ".state/resume-runs.log");
    assert_eq!(resume.len(), 1);
    assert!(resume[0].contains("epoch=1") && resume[0].contains("secret=present"), "{resume:?}");
    let snaps = p.ok(&["snapshots", "list"]);
    assert_eq!(snaps.lines().count(), 1, "{snaps}");
    let snap_image = snaps.split_whitespace().nth(1).unwrap().to_string();

    // --- sandbox properties
    let cid = p.container(&a);
    let hc: Value = serde_json::from_str(&Plat::docker(&["inspect", "-f", "{{json .HostConfig}}", &cid])).unwrap();
    assert_eq!(hc["Memory"], 1i64 << 30);
    assert_eq!(hc["NanoCpus"], 1_000_000_000i64);
    assert_eq!(hc["PidsLimit"], 512);
    let env = Plat::docker(&["inspect", "-f", "{{json .Config.Env}}", &cid]);
    assert!(!env.contains(SECRET), "secret in container env");
    let procs = p.exec(&a, "ps -eo args");
    assert!(procs.contains("orbd agent") && procs.contains("orbd --orb /orb/state up") && procs.contains("worker.ts") && procs.contains("bun server.ts"), "{procs}");
    assert_eq!(p.exec(&a, "ps -eo args | grep -cx 'bun server.ts'").trim(), "1", "exactly one service inside the sandbox");

    // --- portal
    let port = p.serve();
    let token = p.token(&a);
    let host = format!("web--{a}.localhost");
    assert_eq!(http(port, &host, "/", &[]).0, 401);
    assert_eq!(http(port, &host, "/", &[("Authorization", "Bearer wrong")]).0, 401);
    let (code, resp) = http(port, &host, &format!("/headers?x=1&orb_token={token}"), &[]);
    assert_eq!(code, 302);
    assert!(resp.contains("Location: /headers?x=1"), "{resp}");
    let cookie = format!("orb_portal_{}={token}", a.replace('-', "_"));
    let (code, resp) = http(port, &host, "/headers", &[("Cookie", &format!("{cookie}; theme=dark"))]);
    assert_eq!(code, 200, "{resp}");
    assert!(!resp.contains(&token), "token leaked to the service: {resp}");
    assert!(body(&resp).contains("\"cookie\":\"theme=dark\""), "{resp}");
    let (code, resp) = http(port, "127.0.0.1", &format!("/orbs/{a}/web/pid"), &[("Authorization", &format!("Bearer {token}"))]);
    assert_eq!(code, 200);
    let web_pid = body(&resp).trim().to_string();
    let other_token_fails = http(port, &format!("web--{a}.localhost"), "/", &[("Authorization", "Bearer 00000000000000000000000000000000")]).0;
    assert_eq!(other_token_fails, 401);

    // --- work inside the sandbox; supervisor SIGKILL inside -> reconnect
    let t = p.ok(&["submit", &a, &common::write_payload("a.txt", "from the sandbox", 3000)]).trim().parse::<i64>().unwrap();
    p.wait("task running", 30, || p.task(&a, t)["state"] == "Running");
    let worker_before = p.status(&a)["orb"]["worker"]["container_id"].clone();
    p.exec(&a, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    p.wait("task completed", 40, || p.task(&a, t)["state"] == "Completed");
    let st = p.status(&a);
    assert_eq!(st["orb"]["worker"]["container_id"], worker_before, "worker must be reconnected, not replaced");
    assert_eq!(st["orb"]["orb"]["activation_epoch"], 1, "supervisor restart is not a wake");
    assert_eq!(p.lines(&a, ".state/resume-runs.log").len(), 1);
    let ledger = std::fs::read_to_string(p.state_dir(&a).join("spool/ledger/executions.log")).unwrap();
    assert_eq!(ledger.lines().filter(|l| l.starts_with(&format!("{t} "))).count(), 1);
    p.wait("promotion", 20, || p.task(&a, t)["artifacts_promoted"] == 1);
    let art = p.state_dir(&a).join(format!("artifacts/{t}/a.txt"));
    assert_eq!(std::fs::read_to_string(&art).unwrap(), "from the sandbox");
    assert_eq!(body(&http(port, &host, "/pid", &[("Cookie", &cookie)]).1).trim(), web_pid);

    // --- suspend (freeze) -> portal request wakes it (warm: same processes, new epoch)
    p.ok(&["suspend", &a]);
    assert_eq!(Plat::docker(&["inspect", "-f", "{{.State.Status}}", &cid]), "paused");
    assert!(!p.state_dir(&a).join("runtime/secrets.env").exists(), "secrets must be withdrawn on suspend");
    let (code, resp) = http(port, &host, "/pid", &[("Cookie", &cookie)]);
    assert_eq!(code, 200, "{resp}");
    assert_eq!(body(&resp).trim(), web_pid, "warm wake keeps the service process");
    let st = p.status(&a);
    assert_eq!(st["host"]["state"], "Running");
    assert_eq!(st["orb"]["orb"]["activation_epoch"], 2);
    let resume = p.lines(&a, ".state/resume-runs.log");
    assert_eq!(resume.len(), 2);
    assert!(resume[1].contains("epoch=2") && resume[1].contains("secret=present"), "portal-initiated wake must deliver secrets: {resume:?}");

    // --- cold stop/start: processes gone; disk, artifacts and services restored
    p.ok(&["stop", &a]);
    assert_eq!(Plat::docker(&["inspect", "-f", "{{.State.Status}}", &cid]), "exited");
    assert!(!p.state_dir(&a).join("runtime/secrets.env").exists());
    assert_eq!(http(port, &host, "/pid", &[("Cookie", &cookie)]).0, 200, "portal wakes a stopped orb too");
    let st = p.status(&a);
    assert_eq!(st["orb"]["orb"]["activation_epoch"], 3);
    assert_eq!(p.container(&a), cid, "same sandbox after cold start");
    assert_eq!(p.lines(&a, ".state/resume-runs.log").len(), 3, "workspace disk persists across stop/start");
    assert_eq!(std::fs::read_to_string(&art).unwrap(), "from the sandbox");

    // --- create B from the same repo: snapshot restore, setup skipped
    let b = p.name("beta");
    let t0 = Instant::now();
    let out = p.create(&b);
    let took = t0.elapsed();
    assert!(out.contains("restored from snapshot"), "{out}");
    let sb = p.status(&b);
    assert!(sb["orb"]["orb"]["provision_state"] == "Provisioned");
    assert!(sb["orb"]["hook_runs"].as_array().unwrap().iter().all(|h| h["kind"] != "setup"), "setup ran on a snapshot hit");
    assert_eq!(p.lines(&b, "prepared/setup-runs.log").len(), 1, "setup output comes from the snapshot");
    assert_eq!(p.lines(&b, ".state/resume-runs.log").len(), 1, "A's runtime state must not be in the snapshot");
    assert_ne!(p.container(&b), cid);
    let tb = p.token(&b);
    assert_ne!(tb, token);
    assert_eq!(http(port, &format!("web--{b}.localhost"), "/", &[("Authorization", &format!("Bearer {token}"))]).0, 401, "A's token must not open B");
    assert_eq!(http(port, &format!("web--{b}.localhost"), "/healthz", &[("Authorization", &format!("Bearer {tb}"))]).0, 200);
    assert!(p.exec(&b, "ls /orb/state/artifacts").trim().is_empty(), "orbs share no state");
    let list = p.ok(&["list"]);
    assert!(list.contains(&a) && list.contains(&b));

    // --- the snapshot image carries no secret and no runtime state
    let in_image = |sh: &str| -> String {
        let o = Command::new("docker").args(["run", "--rm", "--network", "none", "--entrypoint", "sh", &snap_image, "-c", sh]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    assert_eq!(in_image(&format!("grep -rl '{SECRET}' /workspace /home /etc /tmp /root /run /opt 2>/dev/null; true")), "", "secret inside snapshot");
    assert_eq!(in_image("test -e /workspace/project/.state && echo present || echo absent"), "absent", "runtime state in snapshot");
    assert_eq!(in_image("cat /workspace/project/prepared/tool.txt"), "prepared tool v1", "setup output missing from snapshot");
    assert_eq!(in_image("ls -A /orb/state"), "", "orb state (bind mount) leaked into snapshot");
    assert!(!Plat::docker(&["image", "inspect", "-f", "{{json .Config.Env}}", &snap_image]).contains(SECRET));

    // --- destroy
    p.ok(&["destroy", &b]);
    assert!(Plat::docker(&["ps", "-aq", "--filter", &format!("label=orbd.orb={b}")]).is_empty());
    assert!(!p.home.join("orbs").join(&b).exists());

    matrix("platform: create (setup in sandbox) + snapshot publish | PASS | limits 1 cpu/1g/512 pids, no secret in container env");
    matrix("platform: portal auth | PASS | 401 without/wrong/other-orb token, 302+cookie via ?orb_token, token stripped before the service, host and path routing");
    matrix("platform: supervisor SIGKILL inside sandbox | PASS | agent restarted it; same worker; epoch unchanged; 1 execution");
    matrix("platform: suspend -> portal request | PASS | warm wake: same service pid, new epoch, resume got secrets from the host store");
    matrix("platform: stop -> portal request | PASS | cold start: same container, new epoch, disk and artifacts persisted");
    matrix(&format!("platform: second orb from same repo | PASS | restored from snapshot in {:.1}s, setup not run, no runtime state or secret in image", took.as_secs_f64()));
}

#[test]
fn platform_create_is_crash_safe_and_fails_closed() {
    let _g = serial();
    let mut p = Plat::new(|_| {});
    for point in ["host.after_container_create", "host.after_provision"] {
        let n = p.name("crash");
        let o = p.cmd(&["create", &n, "--repo", p.repo.to_str().unwrap(), "--no-snapshot"]).env("ORBD_CRASH_AT", point).output().unwrap();
        assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains(&format!("ORBD_CRASH_INJECTED {point}")));
        let o = p.run(&["create", &n, "--repo", p.repo.to_str().unwrap(), "--no-snapshot"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains("resuming interrupted create"));
        let cs = Plat::docker(&["ps", "-aq", "--filter", &format!("label=orbd.orb={n}")]);
        assert_eq!(cs.lines().count(), 1, "{point}: duplicate sandboxes");
        assert_eq!(p.status(&n)["host"]["state"], "Running");
        assert_eq!(p.lines(&n, "prepared/setup-runs.log").len(), 1, "{point}: setup ran twice");
        p.ok(&["destroy", &n]);
        matrix(&format!("platform: host crash at {point} | PASS | create resumed from its recorded step, 1 sandbox, setup once"));
    }

    // Setup failure inside the sandbox: Failed, no snapshot, nothing started.
    let bad = Plat::new(|r| {
        std::fs::write(r.join(".agents/setup"), "#!/usr/bin/env bash\necho 'compile error' >&2\nexit 4\n").unwrap();
    });
    let n = format!("bad-{}", rnd());
    let o = bad.run(&["create", &n, "--repo", bad.repo.to_str().unwrap()]);
    assert!(!o.status.success());
    let st = bad.status(&n);
    assert_eq!(st["host"]["state"], "Failed");
    assert_eq!(st["orb"]["orb"]["provision_state"], "ProvisionFailed");
    let h = &st["orb"]["hook_runs"][0];
    assert_eq!((h["status"].as_str(), h["exit_code"].as_i64()), (Some("Failed"), Some(4)));
    assert!(h["log_tail"].as_str().unwrap().contains("compile error"));
    assert!(bad.ok(&["snapshots", "list"]).trim().is_empty());
    assert!(!bad.run(&["start", &n]).status.success() || bad.status(&n)["host"]["state"] != "Running");
    bad.ok(&["destroy", &n]);
    matrix("platform: setup fails inside sandbox | PASS | orb Failed (fail closed), exit code + log persisted, no snapshot");

    // Credential audit: setup that leaves a credential file never becomes a snapshot.
    let leaky = Plat::new(|r| {
        let s = std::fs::read_to_string(r.join(".agents/setup")).unwrap();
        std::fs::write(r.join(".agents/setup"), s.replace("echo \"setup done\"", "echo 'machine x login u password p' > \"$HOME/.netrc\"\necho \"setup done\"")).unwrap();
    });
    let n = format!("leaky-{}", rnd());
    let o = leaky.run(&["create", &n, "--repo", leaky.repo.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("snapshot rejected by credential audit"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(leaky.ok(&["snapshots", "list"]).trim().is_empty());
    leaky.ok(&["destroy", &n]);
    matrix("platform: setup leaves ~/.netrc | PASS | snapshot rejected by credential audit; orb still runs");

    // Snapshot invalidation: changing setup changes the key, so setup runs again.
    let a = p.name("keyed");
    p.create(&a);
    let key1 = p.status(&a)["host"]["env_key"].as_str().unwrap().to_string();
    let setup = p.repo.join(".agents/setup");
    let s = std::fs::read_to_string(&setup).unwrap();
    std::fs::write(&setup, s.replace("setup done", "setup done v2")).unwrap();
    commit(&p.repo, "change setup");
    let b = p.name("keyed2");
    let out = p.create(&b);
    assert!(out.contains("provisioned by setup"), "{out}");
    let key2 = p.status(&b)["host"]["env_key"].as_str().unwrap().to_string();
    assert_ne!(key1, key2);
    assert_eq!(p.ok(&["snapshots", "list"]).lines().count(), 2);
    matrix("platform: setup script changed | PASS | new environment key, snapshot miss, setup ran, second snapshot published");
}
