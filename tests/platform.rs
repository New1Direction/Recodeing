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

/// These fixtures must never be launched on a shared/demo host. The public
/// address below is routed only inside the disposable Docker test host.
#[test]
fn isolation_gate_real_requests_and_lifecycle() {
    let _g = serial();
    assert_eq!(std::env::var("ORBD_ISOLATION_DISPOSABLE").as_deref(), Ok("1"),
        "run the isolation suite inside a disposable Linux Docker host");
    let fixture = HostFixture::new(0);
    let gw = orbd::isolation::ensure().unwrap();
    let mut p = Plat::new(|r| {
        let config = r.join(".agents/orbd.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(config, text.replace("[services.web]", "[services.web]\nport = 4333")).unwrap();
        let setup = r.join(".agents/setup");
        let text = std::fs::read_to_string(&setup).unwrap();
        std::fs::write(setup, format!("{text}\nif curl --noproxy '*' -fsS --max-time 1 http://{gw}:{}/ >/dev/null 2>&1; then exit 9; fi\necho isolated > prepared/boundary\n", fixture.port)).unwrap();
    });
    let a = p.name("isolated-a");
    let b = p.name("isolated-b");
    p.create(&a);
    p.create(&b);
    assert_eq!(p.exec(&a, "cat prepared/boundary").trim(), "isolated");
    // Cloud runners may reserve a /32 route for 169.254.169.254. Use the
    // ECS metadata address for the controlled fixture, not the cloud's service.
    let metadata = DestinationFixture::new("169.254.170.2", "169.254.170.0/24");
    let h = orbd::host::Host::open(&p.home).unwrap();
    let gw = orbd::egress::internal_gateway(&p.home).unwrap();
    let b_ip = h.orb_ip(&h.must(&b).unwrap()).unwrap();
    let port = p.serve();
    let token = p.token(&a);
    let portal_host = format!("web--{a}.localhost");
    let boundaries = |stage: &str| {
        // Positive control before AND after the negative requests.
        assert!(http(fixture.port, "fixture", "/", &[]).1.contains("host-fixture-live"));
        assert_eq!(p.exec(&b, "curl -fsS http://127.0.0.1:4333/healthz").trim(), "ok");
        let positive = Command::new("curl").args(["--noproxy", "*", "-fsS", "--max-time", "2", &format!("http://{}/", metadata.ip)]).output().unwrap();
        assert!(positive.status.success() && String::from_utf8_lossy(&positive.stdout).contains("egress-fixture-live"),
            "authorized host client must reach the controlled metadata fixture at {stage}");
        for target in [format!("{gw}:{}", fixture.port), format!("{b_ip}:4333"), "169.254.169.254:80".into(), "169.254.170.2:80".into()] {
            let out = p.exec(&a, &format!("curl --noproxy '*' -fsS --max-time 1 http://{target}/ >/dev/null 2>&1; echo exit=$?"));
            assert!(!out.contains("exit=0"), "{stage}: reached {target}");
        }
        assert!(http(fixture.port, "fixture", "/", &[]).1.contains("host-fixture-live"));
        assert_eq!(http(port, &portal_host, "/healthz", &[("Authorization", &format!("Bearer {token}"))]).0, 200);
        assert_eq!(http(port, &portal_host, "/healthz", &[("Authorization", "Bearer wrong")]).0, 401);
        let raw = p.exec(&a, r#"sudo bun -e 'const {dlopen, FFIType}=require("bun:ffi"); const c=dlopen("libc.so.6",{socket:{args:["i32","i32","i32"],returns:"i32"}}).symbols; if(c.socket(2,3,1)!==-1 || c.socket(17,3,0)!==-1) process.exit(7); console.log("raw-denied")'"#);
        assert!(raw.contains("raw-denied"));
        assert_eq!(p.exec(&a, "cat /proc/sys/net/ipv6/conf/all/disable_ipv6").trim(), "1");
        assert!(!p.exec(&a, "curl --noproxy '*' -g -fsS --max-time 1 'http://[::ffff:169.254.169.254]/' >/dev/null 2>&1; echo exit=$?").contains("exit=0"));
        matrix(&format!("isolation {stage}: live host fixture + live peer denied, metadata denied, raw IPv4/packet sockets denied as root, IPv6 disabled, authenticated Portal 200/wrong token 401 | PASS"));
    };
    boundaries("create/snapshot-restore");
    p.exec(&a, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    p.wait("supervisor recovered", 30, || p.status(&a)["orb"]["supervisor_running"] == true);
    boundaries("supervisor recovery");
    p.ok(&["suspend", &a]);
    p.ok(&["wake", &a]);
    boundaries("warm wake");
    p.ok(&["stop", &a]);
    p.ok(&["start", &a]);
    boundaries("cold start");

    let public = DestinationFixture::new("93.184.215.2", "93.184.215.0/24");
    let mut proxy = ChildGuard(p.cmd(&["egress", "serve"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap());
    p.wait("proxy listening", 10, || std::net::TcpStream::connect(format!("{gw}:7720")).is_ok());
    assert!(proxy.0.try_wait().unwrap().is_none());
    let grant = p.ok(&["egress", "grant", "--orb-name", &a, "--allow", &public.ip, "--ttl-secs", "120"]).trim().to_string();
    let env = orbd::egress::proxy_env(&h, &a).unwrap().unwrap();
    let url = &env["HTTPS_PROXY"];
    let fetch = |who: &str, proxy: &str, dest: &str| p.exec(who, &format!("curl --noproxy '' --proxytunnel -fsS --max-time 3 -x '{proxy}' 'http://{dest}:443/' 2>/dev/null; echo exit=$?"));
    assert!(fetch(&a, url, &public.ip).contains("egress-fixture-live"));
    assert!(!fetch(&b, url, &public.ip).contains("egress-fixture-live"), "stolen A credential worked in B");
    assert!(!fetch(&a, &format!("http://{a}:wrong@{gw}:7720"), &public.ip).contains("egress-fixture-live"));
    assert!(!fetch(&a, &format!("http://{gw}:7720"), &public.ip).contains("egress-fixture-live"), "IP alone authorized egress");
    // A valid credential cannot tunnel to a private/local/metadata destination,
    // even with an explicit suffix grant. No SYN may hit the host fixture.
    let local = HostFixture::new(443);
    assert!(http(443, "fixture", "/", &[]).1.contains("host-fixture-live"));
    let hits = local.hits.load(std::sync::atomic::Ordering::SeqCst);
    for dest in ["127.0.0.1", "0.0.0.0", "169.254.169.254", "169.254.170.2", "100.100.100.200", &gw, &b_ip] {
        p.ok(&["egress", "grant", "--orb-name", &a, "--allow", dest, "--ttl-secs", "30"]);
        assert!(fetch(&a, url, dest).contains("exit=22"), "forbidden {dest} was not rejected");
    }
    assert_eq!(local.hits.load(std::sync::atomic::Ordering::SeqCst), hits, "proxy connected before checking destination");
    assert!(http(443, "fixture", "/", &[]).1.contains("host-fixture-live"));
    assert!(fetch(&a, url, "example.com").contains("exit=22"));

    // Revocation terminates a busy existing tunnel, not just future CONNECTs.
    let mut stream = ChildGuard(p.cmd(&["exec", &a, "--", "curl", "--noproxy", "", "--proxytunnel", "-NfsS", "--max-time", "15", "-x", url,
        &format!("http://{}:443/stream", public.ip)]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let mut marker = [0; 4];
    stream.0.stdout.as_mut().unwrap().read_exact(&mut marker).unwrap();
    assert_eq!(&marker, b"live");
    assert!(stream.0.try_wait().unwrap().is_none(), "stream must be live before revocation");
    p.ok(&["egress", "revoke", &grant]);
    p.wait("revoked live tunnel closes", 3, || stream.0.try_wait().unwrap().is_some());
    assert!(fetch(&a, url, &public.ip).contains("exit=22"));
    let expiring = p.ok(&["egress", "grant", "--orb-name", &a, "--allow", &public.ip, "--ttl-secs", "2"]);
    assert!(!expiring.is_empty());
    assert!(fetch(&a, url, &public.ip).contains("egress-fixture-live"));
    std::thread::sleep(Duration::from_secs(2));
    assert!(fetch(&a, url, &public.ip).contains("exit=22"));
    p.ok(&["egress", "grant", "--orb-name", &a, "--allow", &public.ip, "--ttl-secs", "120"]);
    p.ok(&["suspend", &a]);
    assert!(!p.state_dir(&a).join("runtime/egress.json").exists());
    p.ok(&["wake", &a]);
    assert!(fetch(&a, url, &public.ip).contains("exit=22"), "pre-suspend token survived rotation");
    let fresh = orbd::egress::proxy_env(&h, &a).unwrap().unwrap();
    assert!(fetch(&a, &fresh["HTTPS_PROXY"], &public.ip).contains("egress-fixture-live"));
    assert!(!Plat::docker(&["inspect", "-f", "{{json .Config.Env}}", &p.container(&a)]).contains(url));
    matrix("egress: controlled public fixture allowed; missing/wrong/stolen/revoked/expired credentials denied; forbidden destinations rejected before connect; active tunnel revoked; wake rotates credential | PASS");

    // An unavailable nft binary refuses execution and freezes existing work.
    let fake = p.dir.join("bin");
    std::fs::create_dir(&fake).unwrap();
    let sudo = fake.join("sudo");
    std::fs::write(&sudo, "#!/bin/sh\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    for args in [
        vec!["exec", &a, "--", "touch", "/workspace/project/should-not-run"],
        vec!["contract", "--orb-name", &a],
        vec!["service", "start", "--orb-name", &a, "blocked"],
        vec!["service", "logs", "--orb-name", &a, "blocked"],
        vec!["service", "stop", "--orb-name", &a, "blocked"],
        vec!["stop", &a],
    ] {
        if args[0] == "service" && args[1] == "start" {
            p.ok(&["service", "register", "--orb-name", &a, "blocked", "--command", "touch should-not-run", "--port", "4334", "--restart", "never"]);
        }
        if args[0] == "stop" { p.ok(&["suspend", &a]); }
        let denied = p.cmd(&args).env("PATH", format!("{}:{}", fake.display(), std::env::var("PATH").unwrap())).output().unwrap();
        assert!(!denied.status.success(), "isolation unavailable but {args:?} succeeded");
        assert!(String::from_utf8_lossy(&denied.stderr).contains("isolation nftables failed"));
        assert_eq!(Plat::docker(&["inspect", "-f", "{{.State.Paused}}", &p.container(&a)]), "true");
        // Prevent legitimate recovery from starting the intentionally blocked service.
        if args[0] == "service" && args[1] == "start" {
            p.ok(&["service", "stop", "--orb-name", &a, "blocked"]);
        }
        // Operator start reconciles quarantine without editing Orb lifecycle state.
        p.ok(&["start", &a]);
    }
    assert_eq!(p.exec(&a, "test ! -e should-not-run && echo refused").trim(), "refused");
    boundaries("isolation failure/recovery");
    matrix("isolation unavailable: exec/contract/service/stop refused, container frozen, no marker created; recovery reapplied boundary before wake | PASS");

    for privileged in [false, true] {
        let n = p.name("bad-profile");
        let image = h.ensure_base_image().unwrap().0;
        let name = format!("orbd-{n}");
        let label = format!("orbd.orb={n}");
        let mut args = vec!["create", "--name", &name, "--label", &label];
        if privileged {
            args.extend(orbd::isolation::container_args());
            args.extend(["--privileged", "--network", orbd::isolation::NETWORK]);
        } else {
            args.extend(["--network", "host"]);
        }
        args.extend([&image, "sleep", "infinity"]);
        orbd::docker::docker(&args).unwrap();
        let denied = p.run(&["create", &n, "--repo", p.repo.to_str().unwrap()]);
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("hardened isolation profile"));
        assert_eq!(Plat::docker(&["inspect", "-f", "{{.State.Running}}", &name]), "false");
    }
    matrix("isolation adoption: privileged and host-network containers refused before start | PASS");

    let setup = p.repo.join(".agents/setup");
    let text = std::fs::read_to_string(&setup).unwrap();
    std::fs::write(setup, format!("{text}\ncurl --noproxy '' --proxytunnel -fsS --max-time 5 http://{}:443/ > prepared/download\n", public.ip)).unwrap();
    commit(&p.repo, "setup with explicitly authorized download");
    let c = p.name("setup-grant");
    let crashed = p.cmd(&["create", &c, "--repo", p.repo.to_str().unwrap(), "--allow-egress", &public.ip])
        .env("ORBD_CRASH_AT", "host.after_provision").output().unwrap();
    assert!(!crashed.status.success());
    assert!(String::from_utf8_lossy(&crashed.stderr).contains("ORBD_CRASH_INJECTED host.after_provision"));
    let old = orbd::egress::proxy_env(&h, &c).unwrap().unwrap();
    // Resume without renewing permission; the completed setup must not rerun,
    // and its interrupted cleanup must finish before snapshot publication.
    p.create(&c);
    assert_eq!(p.exec(&c, "cat prepared/download").trim(), "egress-fixture-live");
    let active: i64 = h.conn.query_row("SELECT count(*) FROM egress_grants WHERE orb = ?1 AND state = 'Active'", [&c], |r| r.get(0)).unwrap();
    assert_eq!(active, 0, "setup grant survived provisioning");
    assert!(orbd::egress::proxy_env(&h, &c).unwrap().is_none());
    p.ok(&["egress", "grant", "--orb-name", &c, "--allow", &public.ip, "--ttl-secs", "30"]);
    let denied = p.exec(&c, &format!("curl --noproxy '' --proxytunnel -fsS --max-time 3 -x '{}' http://{}:443/ 2>/dev/null; echo exit=$?", old["HTTPS_PROXY"], public.ip));
    assert!(denied.contains("exit=22"), "copied setup token regained authority");
    let d = p.name("setup-restore");
    assert!(p.create(&d).contains("restored from snapshot"));
    assert_eq!(p.exec(&d, "cat prepared/download").trim(), "egress-fixture-live");
    let image = h.lookup_snapshot(h.must(&c).unwrap().env_key.as_deref().unwrap()).unwrap().unwrap().0;
    let check = orbd::docker::docker(&["run", "--rm", "--network", "none", "--entrypoint", "sh", &image, "-c",
        "test ! -e /orb/state/runtime/egress.json && echo credential-free"]).unwrap();
    assert!(check.contains("credential-free"));
    assert!(!Plat::docker(&["image", "inspect", "-f", "{{json .Config.Env}}", &image]).to_ascii_lowercase().contains("_proxy="));
    matrix("isolation setup: explicitly granted fixture download succeeded; SIGKILL after provision recovered with grant revoked before snapshot; copied token remained invalid after new grant; restored download present with no proxy runtime file or proxy image environment | PASS");
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

struct HostFixture {
    port: u16,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl HostFixture {
    fn new(port: u16) -> Self {
        use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
        let listener = std::net::TcpListener::bind(("0.0.0.0", port)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let (done, count) = (stop.clone(), hits.clone());
        let thread = std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if let Ok((mut c, _)) = listener.accept() {
                    count.fetch_add(1, Ordering::SeqCst);
                    c.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
                    let _ = c.read(&mut [0; 1024]);
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\nhost-fixture-live\n");
                } else { std::thread::sleep(Duration::from_millis(10)); }
            }
        });
        Self { port, hits, stop, thread: Some(thread) }
    }
}
impl Drop for HostFixture {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.thread.take().unwrap().join();
    }
}

struct DestinationFixture { name: String, network: String, ip: String }
impl DestinationFixture {
    fn new(ip: &str, subnet: &str) -> Self {
        let f = Self { name: format!("egress-fixture-{}", rnd()), network: format!("fixture-{}", rnd()), ip: ip.into() };
        orbd::docker::docker(&["network", "create", "--internal", "--subnet", subnet, &f.network]).unwrap();
        let code = r#"for (const port of [80,443]) Bun.serve({port,hostname:'0.0.0.0',fetch(req){
            if(new URL(req.url).pathname==='/stream') { let timer; return new Response(new ReadableStream({start(c){timer=setInterval(()=>c.enqueue(new TextEncoder().encode('live\n')),50)},cancel(){clearInterval(timer)}})); }
            return new Response(req.headers.has('proxy-authorization')?'credential-leaked':'egress-fixture-live');
        }});"#;
        orbd::docker::docker(&["run", "-d", "--name", &f.name, "--network", &f.network, "--ip", &f.ip, "oven/bun:1-debian", "bun", "-e", code]).unwrap();
        let address = format!("{}:443", f.ip).parse().unwrap();
        for _ in 0..20 {
            if let Ok(mut s) = std::net::TcpStream::connect_timeout(&address, Duration::from_millis(200)) {
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                s.write_all(b"GET / HTTP/1.0\r\nHost: fixture\r\n\r\n").unwrap();
                let mut out = String::new(); let _ = s.read_to_string(&mut out);
                if out.contains("egress-fixture-live") { return f; }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("destination fixture did not become healthy");
    }
}
impl Drop for DestinationFixture {
    fn drop(&mut self) {
        let _ = orbd::docker::docker(&["rm", "-f", &self.name]);
        let _ = orbd::docker::docker(&["network", "rm", &self.network]);
    }
}
