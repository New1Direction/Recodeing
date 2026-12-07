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
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut b)
        .unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Plat {
    fn new(tweak: impl FnOnce(&Path)) -> Plat {
        require_docker();
        let dir = std::env::temp_dir().join(format!("orbd-plat-{}", rnd()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project");
        assert!(
            Command::new("cp")
                .arg("-a")
                .arg(&fixture)
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        // Unique tree per test run => unique environment key.
        std::fs::write(repo.join("nonce.txt"), rnd()).unwrap();
        tweak(&repo);
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        Plat {
            home: dir.join("home"),
            repo,
            dir,
            names: vec![],
            serve: None,
        }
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
        assert!(
            o.status.success(),
            "orbd host {args:?}:\n{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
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
        self.exec(name, &format!("cat {file} 2>/dev/null || true"))
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn container(&self, name: &str) -> String {
        self.status(name)["host"]["container_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn state_dir(&self, name: &str) -> PathBuf {
        PathBuf::from(self.status(name)["host"]["state_dir"].as_str().unwrap())
    }

    fn token(&self, name: &str) -> String {
        let url = self.ok(&["portal-url", name, "web"]);
        url.lines()
            .next()
            .unwrap()
            .split("orb_token=")
            .nth(1)
            .unwrap()
            .trim()
            .to_string()
    }

    fn docker(args: &[&str]) -> String {
        let o = Command::new("docker").args(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn task(&self, name: &str, id: i64) -> Value {
        self.status(name)["orb"]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
            .clone()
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
        let mut child = self
            .cmd(&["serve", "--bind", "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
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
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn commit(repo: &Path, msg: &str) {
    git(repo, &["add", "-A"]);
    git(
        repo,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            msg,
        ],
    );
}

/// Minimal HTTP/1.0 client: (status, headers+body).
fn http(port: u16, host: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    http_request(port, host, "GET", path, headers, "")
}

fn http_request(
    port: u16,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    payload: &str,
) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !payload.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(payload);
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

fn body(resp: &str) -> &str {
    resp.split("\r\n\r\n").nth(1).unwrap_or("")
}

#[test]
fn platform_lifecycle_snapshots_portals() {
    let _g = serial();
    let mut p = Plat::new(|_| {});
    let mut set = p
        .cmd(&["secret", "set", "TOKEN"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    set.stdin
        .take()
        .unwrap()
        .write_all(SECRET.as_bytes())
        .unwrap();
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
    assert_eq!(
        hooks
            .iter()
            .filter(|h| h["kind"] == "setup" && h["status"] == "Succeeded")
            .count(),
        1
    );
    assert_eq!(p.lines(&a, "prepared/setup-runs.log").len(), 1);
    let resume = p.lines(&a, ".state/resume-runs.log");
    assert_eq!(resume.len(), 1);
    assert!(
        resume[0].contains("epoch=1") && resume[0].contains("secret=present"),
        "{resume:?}"
    );
    let snaps = p.ok(&["snapshots", "list"]);
    assert_eq!(snaps.lines().count(), 1, "{snaps}");
    let snap_image = snaps.split_whitespace().nth(1).unwrap().to_string();

    // --- sandbox properties
    let cid = p.container(&a);
    let hc: Value = serde_json::from_str(&Plat::docker(&[
        "inspect",
        "-f",
        "{{json .HostConfig}}",
        &cid,
    ]))
    .unwrap();
    assert_eq!(hc["Memory"], 1i64 << 30);
    assert_eq!(hc["NanoCpus"], 1_000_000_000i64);
    assert_eq!(hc["PidsLimit"], 512);
    let env = Plat::docker(&["inspect", "-f", "{{json .Config.Env}}", &cid]);
    assert!(!env.contains(SECRET), "secret in container env");
    let procs = p.exec(&a, "ps -eo args");
    assert!(
        procs.contains("orbd agent")
            && procs.contains("orbd --orb /orb/state up")
            && procs.contains("worker.ts")
            && procs.contains("bun server.ts"),
        "{procs}"
    );
    assert_eq!(
        p.exec(&a, "ps -eo args | grep -cx 'bun server.ts'").trim(),
        "1",
        "exactly one service inside the sandbox"
    );

    // --- portal
    let port = p.serve();
    let token = p.token(&a);
    let host = format!("web--{a}.localhost");
    assert_eq!(http(port, &host, "/", &[]).0, 401);
    assert_eq!(
        http(port, &host, "/", &[("Authorization", "Bearer wrong")]).0,
        401
    );
    let (code, resp) = http(port, &host, &format!("/headers?x=1&orb_token={token}"), &[]);
    assert_eq!(code, 302);
    assert!(resp.contains("Location: /headers?x=1"), "{resp}");
    let cookie = format!("orb_portal_{}={token}", a.replace('-', "_"));
    let (code, resp) = http(
        port,
        &host,
        "/headers",
        &[("Cookie", &format!("{cookie}; theme=dark"))],
    );
    assert_eq!(code, 200, "{resp}");
    assert!(
        !resp.contains(&token),
        "token leaked to the service: {resp}"
    );
    assert!(body(&resp).contains("\"cookie\":\"theme=dark\""), "{resp}");
    let (code, resp) = http(
        port,
        "127.0.0.1",
        &format!("/orbs/{a}/web/pid"),
        &[("Authorization", &format!("Bearer {token}"))],
    );
    assert_eq!(code, 200);
    let web_pid = body(&resp).trim().to_string();
    let other_token_fails = http(
        port,
        &format!("web--{a}.localhost"),
        "/",
        &[("Authorization", "Bearer 00000000000000000000000000000000")],
    )
    .0;
    assert_eq!(other_token_fails, 401);

    // --- work inside the sandbox; supervisor SIGKILL inside -> reconnect
    let t = p
        .ok(&[
            "submit",
            &a,
            &common::write_payload("a.txt", "from the sandbox", 3000),
        ])
        .trim()
        .parse::<i64>()
        .unwrap();
    p.wait("task running", 30, || p.task(&a, t)["state"] == "Running");
    let worker_before = p.status(&a)["orb"]["worker"]["container_id"].clone();
    p.exec(&a, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    p.wait("task completed", 40, || {
        p.task(&a, t)["state"] == "Completed"
    });
    let st = p.status(&a);
    assert_eq!(
        st["orb"]["worker"]["container_id"], worker_before,
        "worker must be reconnected, not replaced"
    );
    assert_eq!(
        st["orb"]["orb"]["activation_epoch"], 1,
        "supervisor restart is not a wake"
    );
    assert_eq!(p.lines(&a, ".state/resume-runs.log").len(), 1);
    let ledger =
        std::fs::read_to_string(p.state_dir(&a).join("spool/ledger/executions.log")).unwrap();
    assert_eq!(
        ledger
            .lines()
            .filter(|l| l.starts_with(&format!("{t} ")))
            .count(),
        1
    );
    p.wait("promotion", 20, || p.task(&a, t)["artifacts_promoted"] == 1);
    let art = p.state_dir(&a).join(format!("artifacts/{t}/a.txt"));
    assert_eq!(std::fs::read_to_string(&art).unwrap(), "from the sandbox");
    assert_eq!(
        body(&http(port, &host, "/pid", &[("Cookie", &cookie)]).1).trim(),
        web_pid
    );

    // --- suspend (freeze) -> portal request wakes it (warm: same processes, new epoch)
    p.ok(&["suspend", &a]);
    assert_eq!(
        Plat::docker(&["inspect", "-f", "{{.State.Status}}", &cid]),
        "paused"
    );
    assert!(
        !p.state_dir(&a).join("runtime/secrets.env").exists(),
        "secrets must be withdrawn on suspend"
    );
    let (code, resp) = http(port, &host, "/pid", &[("Cookie", &cookie)]);
    assert_eq!(code, 200, "{resp}");
    assert_eq!(
        body(&resp).trim(),
        web_pid,
        "warm wake keeps the service process"
    );
    let st = p.status(&a);
    assert_eq!(st["host"]["state"], "Running");
    assert_eq!(st["orb"]["orb"]["activation_epoch"], 2);
    let resume = p.lines(&a, ".state/resume-runs.log");
    assert_eq!(resume.len(), 2);
    assert!(
        resume[1].contains("epoch=2") && resume[1].contains("secret=present"),
        "portal-initiated wake must deliver secrets: {resume:?}"
    );

    // --- cold stop/start: processes gone; disk, artifacts and services restored
    p.ok(&["stop", &a]);
    assert_eq!(
        Plat::docker(&["inspect", "-f", "{{.State.Status}}", &cid]),
        "exited"
    );
    assert!(!p.state_dir(&a).join("runtime/secrets.env").exists());
    assert_eq!(
        http(port, &host, "/pid", &[("Cookie", &cookie)]).0,
        200,
        "portal wakes a stopped orb too"
    );
    let st = p.status(&a);
    assert_eq!(st["orb"]["orb"]["activation_epoch"], 3);
    assert_eq!(p.container(&a), cid, "same sandbox after cold start");
    assert_eq!(
        p.lines(&a, ".state/resume-runs.log").len(),
        3,
        "workspace disk persists across stop/start"
    );
    assert_eq!(std::fs::read_to_string(&art).unwrap(), "from the sandbox");

    // --- create B from the same repo: snapshot restore, setup skipped
    let b = p.name("beta");
    let t0 = Instant::now();
    let out = p.create(&b);
    let took = t0.elapsed();
    assert!(out.contains("restored from snapshot"), "{out}");
    let sb = p.status(&b);
    assert!(sb["orb"]["orb"]["provision_state"] == "Provisioned");
    assert!(
        sb["orb"]["hook_runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["kind"] != "setup"),
        "setup ran on a snapshot hit"
    );
    assert_eq!(
        p.lines(&b, "prepared/setup-runs.log").len(),
        1,
        "setup output comes from the snapshot"
    );
    assert_eq!(
        p.lines(&b, ".state/resume-runs.log").len(),
        1,
        "A's runtime state must not be in the snapshot"
    );
    assert_ne!(p.container(&b), cid);
    let tb = p.token(&b);
    assert_ne!(tb, token);
    assert_eq!(
        http(
            port,
            &format!("web--{b}.localhost"),
            "/",
            &[("Authorization", &format!("Bearer {token}"))]
        )
        .0,
        401,
        "A's token must not open B"
    );
    assert_eq!(
        http(
            port,
            &format!("web--{b}.localhost"),
            "/healthz",
            &[("Authorization", &format!("Bearer {tb}"))]
        )
        .0,
        200
    );
    assert!(
        p.exec(&b, "ls /orb/state/artifacts").trim().is_empty(),
        "orbs share no state"
    );
    let list = p.ok(&["list"]);
    assert!(list.contains(&a) && list.contains(&b));

    // --- the snapshot image carries no secret and no runtime state
    let in_image = |sh: &str| -> String {
        let o = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--network",
                "none",
                "--entrypoint",
                "sh",
                &snap_image,
                "-c",
                sh,
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    assert_eq!(
        in_image(&format!(
            "grep -rl '{SECRET}' /workspace /home /etc /tmp /root /run /opt 2>/dev/null; true"
        )),
        "",
        "secret inside snapshot"
    );
    assert_eq!(
        in_image("test -e /workspace/project/.state && echo present || echo absent"),
        "absent",
        "runtime state in snapshot"
    );
    assert_eq!(
        in_image("cat /workspace/project/prepared/tool.txt"),
        "prepared tool v1",
        "setup output missing from snapshot"
    );
    assert_eq!(
        in_image("ls -A /orb/state"),
        "",
        "orb state (bind mount) leaked into snapshot"
    );
    assert!(
        !Plat::docker(&[
            "image",
            "inspect",
            "-f",
            "{{json .Config.Env}}",
            &snap_image
        ])
        .contains(SECRET)
    );

    // --- destroy
    p.ok(&["destroy", &b]);
    assert!(Plat::docker(&["ps", "-aq", "--filter", &format!("label=orbd.orb={b}")]).is_empty());
    assert!(!p.home.join("orbs").join(&b).exists());

    matrix(
        "platform: create (setup in sandbox) + snapshot publish | PASS | limits 1 cpu/1g/512 pids, no secret in container env",
    );
    matrix(
        "platform: portal auth | PASS | 401 without/wrong/other-orb token, 302+cookie via ?orb_token, token stripped before the service, host and path routing",
    );
    matrix(
        "platform: supervisor SIGKILL inside sandbox | PASS | agent restarted it; same worker; epoch unchanged; 1 execution",
    );
    matrix(
        "platform: suspend -> portal request | PASS | warm wake: same service pid, new epoch, resume got secrets from the host store",
    );
    matrix(
        "platform: stop -> portal request | PASS | cold start: same container, new epoch, disk and artifacts persisted",
    );
    matrix(&format!(
        "platform: second orb from same repo | PASS | restored from snapshot in {:.1}s, setup not run, no runtime state or secret in image",
        took.as_secs_f64()
    ));
}

#[test]
fn platform_create_is_crash_safe_and_fails_closed() {
    let _g = serial();
    let mut p = Plat::new(|_| {});
    for point in ["host.after_container_create", "host.after_provision"] {
        let n = p.name("crash");
        let o = p
            .cmd(&[
                "create",
                &n,
                "--repo",
                p.repo.to_str().unwrap(),
                "--no-snapshot",
            ])
            .env("ORBD_CRASH_AT", point)
            .output()
            .unwrap();
        assert!(
            !o.status.success()
                && String::from_utf8_lossy(&o.stderr)
                    .contains(&format!("ORBD_CRASH_INJECTED {point}"))
        );
        let o = p.run(&[
            "create",
            &n,
            "--repo",
            p.repo.to_str().unwrap(),
            "--no-snapshot",
        ]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains("resuming interrupted create"));
        let cs = Plat::docker(&["ps", "-aq", "--filter", &format!("label=orbd.orb={n}")]);
        assert_eq!(cs.lines().count(), 1, "{point}: duplicate sandboxes");
        assert_eq!(p.status(&n)["host"]["state"], "Running");
        assert_eq!(
            p.lines(&n, "prepared/setup-runs.log").len(),
            1,
            "{point}: setup ran twice"
        );
        p.ok(&["destroy", &n]);
        matrix(&format!(
            "platform: host crash at {point} | PASS | create resumed from its recorded step, 1 sandbox, setup once"
        ));
    }

    // Setup failure inside the sandbox: Failed, no snapshot, nothing started.
    let bad = Plat::new(|r| {
        std::fs::write(
            r.join(".agents/setup"),
            "#!/usr/bin/env bash\necho 'compile error' >&2\nexit 4\n",
        )
        .unwrap();
    });
    let n = format!("bad-{}", rnd());
    let o = bad.run(&["create", &n, "--repo", bad.repo.to_str().unwrap()]);
    assert!(!o.status.success());
    let st = bad.status(&n);
    assert_eq!(st["host"]["state"], "Failed");
    assert_eq!(st["orb"]["orb"]["provision_state"], "ProvisionFailed");
    let h = &st["orb"]["hook_runs"][0];
    assert_eq!(
        (h["status"].as_str(), h["exit_code"].as_i64()),
        (Some("Failed"), Some(4))
    );
    assert!(h["log_tail"].as_str().unwrap().contains("compile error"));
    assert!(bad.ok(&["snapshots", "list"]).trim().is_empty());
    assert!(
        !bad.run(&["start", &n]).status.success() || bad.status(&n)["host"]["state"] != "Running"
    );
    bad.ok(&["destroy", &n]);
    matrix(
        "platform: setup fails inside sandbox | PASS | orb Failed (fail closed), exit code + log persisted, no snapshot",
    );

    // Credential audit: setup that leaves a credential file never becomes a snapshot.
    let leaky = Plat::new(|r| {
        let s = std::fs::read_to_string(r.join(".agents/setup")).unwrap();
        std::fs::write(
            r.join(".agents/setup"),
            s.replace(
                "echo \"setup done\"",
                "echo 'machine x login u password p' > \"$HOME/.netrc\"\necho \"setup done\"",
            ),
        )
        .unwrap();
    });
    let n = format!("leaky-{}", rnd());
    let o = leaky.run(&["create", &n, "--repo", leaky.repo.to_str().unwrap()]);
    assert!(o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("snapshot rejected by credential audit"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(leaky.ok(&["snapshots", "list"]).trim().is_empty());
    leaky.ok(&["destroy", &n]);
    matrix(
        "platform: setup leaves ~/.netrc | PASS | snapshot rejected by credential audit; orb still runs",
    );

    // Snapshot invalidation: changing setup changes the key, so setup runs again.
    let a = p.name("keyed");
    p.create(&a);
    let key1 = p.status(&a)["host"]["env_key"]
        .as_str()
        .unwrap()
        .to_string();
    let setup = p.repo.join(".agents/setup");
    let s = std::fs::read_to_string(&setup).unwrap();
    std::fs::write(&setup, s.replace("setup done", "setup done v2")).unwrap();
    commit(&p.repo, "change setup");
    let b = p.name("keyed2");
    let out = p.create(&b);
    assert!(out.contains("provisioned by setup"), "{out}");
    let key2 = p.status(&b)["host"]["env_key"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(key1, key2);
    assert_eq!(p.ok(&["snapshots", "list"]).lines().count(), 2);
    matrix(
        "platform: setup script changed | PASS | new environment key, snapshot miss, setup ran, second snapshot published",
    );
}

/// These fixtures must never be launched on a shared/demo host. The public
/// address below is routed only inside the disposable Docker test host.
#[test]
fn isolation_gate_real_requests_and_lifecycle() {
    let _g = serial();
    assert_eq!(
        std::env::var("ORBD_ISOLATION_DISPOSABLE").as_deref(),
        Ok("1"),
        "run the isolation suite inside a disposable Linux Docker host"
    );
    let fixture = HostFixture::new(0);
    let gw = orbd::isolation::ensure().unwrap();
    let mut p = Plat::new(|r| {
        let config = r.join(".agents/orbd.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(
            config,
            text.replace("[services.web]", "[services.web]\nport = 4333"),
        )
        .unwrap();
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
        assert!(
            http(fixture.port, "fixture", "/", &[])
                .1
                .contains("host-fixture-live")
        );
        assert_eq!(
            p.exec(&b, "curl -fsS http://127.0.0.1:4333/healthz").trim(),
            "ok"
        );
        let positive = Command::new("curl")
            .args([
                "--noproxy",
                "*",
                "-fsS",
                "--max-time",
                "2",
                &format!("http://{}/", metadata.ip),
            ])
            .output()
            .unwrap();
        assert!(
            positive.status.success()
                && String::from_utf8_lossy(&positive.stdout).contains("egress-fixture-live"),
            "authorized host client must reach the controlled metadata fixture at {stage}"
        );
        for target in [
            format!("{gw}:{}", fixture.port),
            format!("{b_ip}:4333"),
            "169.254.169.254:80".into(),
            "169.254.170.2:80".into(),
        ] {
            let out = p.exec(&a, &format!("curl --noproxy '*' -fsS --max-time 1 http://{target}/ >/dev/null 2>&1; echo exit=$?"));
            assert!(!out.contains("exit=0"), "{stage}: reached {target}");
        }
        assert!(
            http(fixture.port, "fixture", "/", &[])
                .1
                .contains("host-fixture-live")
        );
        assert_eq!(
            http(
                port,
                &portal_host,
                "/healthz",
                &[("Authorization", &format!("Bearer {token}"))]
            )
            .0,
            200
        );
        assert_eq!(
            http(
                port,
                &portal_host,
                "/healthz",
                &[("Authorization", "Bearer wrong")]
            )
            .0,
            401
        );
        let raw = p.exec(&a, r#"sudo bun -e 'const {dlopen, FFIType}=require("bun:ffi"); const c=dlopen("libc.so.6",{socket:{args:["i32","i32","i32"],returns:"i32"}}).symbols; if(c.socket(2,3,1)!==-1 || c.socket(17,3,0)!==-1) process.exit(7); console.log("raw-denied")'"#);
        assert!(raw.contains("raw-denied"));
        assert_eq!(
            p.exec(&a, "cat /proc/sys/net/ipv6/conf/all/disable_ipv6")
                .trim(),
            "1"
        );
        assert!(!p.exec(&a, "curl --noproxy '*' -g -fsS --max-time 1 'http://[::ffff:169.254.169.254]/' >/dev/null 2>&1; echo exit=$?").contains("exit=0"));
        matrix(&format!(
            "isolation {stage}: live host fixture + live peer denied, metadata denied, raw IPv4/packet sockets denied as root, IPv6 disabled, authenticated Portal 200/wrong token 401 | PASS"
        ));
    };
    boundaries("create/snapshot-restore");
    p.exec(&a, "pkill -KILL -f '[o]rbd --orb /orb/state up'");
    p.wait("supervisor recovered", 30, || {
        p.status(&a)["orb"]["supervisor_running"] == true
    });
    boundaries("supervisor recovery");
    p.ok(&["suspend", &a]);
    p.ok(&["wake", &a]);
    boundaries("warm wake");
    p.ok(&["stop", &a]);
    p.ok(&["start", &a]);
    boundaries("cold start");

    let public = DestinationFixture::new("93.184.215.2", "93.184.215.0/24");
    let mut proxy = ChildGuard(
        p.cmd(&["egress", "serve"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    p.wait("proxy listening", 10, || {
        std::net::TcpStream::connect(format!("{gw}:7720")).is_ok()
    });
    assert!(proxy.0.try_wait().unwrap().is_none());
    let grant = p
        .ok(&[
            "egress",
            "grant",
            "--orb-name",
            &a,
            "--allow",
            &public.ip,
            "--ttl-secs",
            "120",
        ])
        .trim()
        .to_string();
    let env = orbd::egress::proxy_env(&h, &a).unwrap().unwrap();
    let url = &env["HTTPS_PROXY"];
    let fetch = |who: &str, proxy: &str, dest: &str| {
        p.exec(who, &format!("curl --noproxy '' --proxytunnel -fsS --max-time 3 -x '{proxy}' 'http://{dest}:443/' 2>/dev/null; echo exit=$?"))
    };
    assert!(fetch(&a, url, &public.ip).contains("egress-fixture-live"));
    assert!(
        !fetch(&b, url, &public.ip).contains("egress-fixture-live"),
        "stolen A credential worked in B"
    );
    assert!(
        !fetch(&a, &format!("http://{a}:wrong@{gw}:7720"), &public.ip)
            .contains("egress-fixture-live")
    );
    assert!(
        !fetch(&a, &format!("http://{gw}:7720"), &public.ip).contains("egress-fixture-live"),
        "IP alone authorized egress"
    );
    // A valid credential cannot tunnel to a private/local/metadata destination,
    // even with an explicit suffix grant. No SYN may hit the host fixture.
    let local = HostFixture::new(443);
    assert!(
        http(443, "fixture", "/", &[])
            .1
            .contains("host-fixture-live")
    );
    let hits = local.hits.load(std::sync::atomic::Ordering::SeqCst);
    for dest in [
        "127.0.0.1",
        "0.0.0.0",
        "169.254.169.254",
        "169.254.170.2",
        "100.100.100.200",
        &gw,
        &b_ip,
    ] {
        p.ok(&[
            "egress",
            "grant",
            "--orb-name",
            &a,
            "--allow",
            dest,
            "--ttl-secs",
            "30",
        ]);
        assert!(
            fetch(&a, url, dest).contains("exit=22"),
            "forbidden {dest} was not rejected"
        );
    }
    assert_eq!(
        local.hits.load(std::sync::atomic::Ordering::SeqCst),
        hits,
        "proxy connected before checking destination"
    );
    assert!(
        http(443, "fixture", "/", &[])
            .1
            .contains("host-fixture-live")
    );
    assert!(fetch(&a, url, "example.com").contains("exit=22"));

    // Revocation terminates a busy existing tunnel, not just future CONNECTs.
    let mut stream = ChildGuard(
        p.cmd(&[
            "exec",
            &a,
            "--",
            "curl",
            "--noproxy",
            "",
            "--proxytunnel",
            "-NfsS",
            "--max-time",
            "15",
            "-x",
            url,
            &format!("http://{}:443/stream", public.ip),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap(),
    );
    let mut marker = [0; 4];
    stream
        .0
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut marker)
        .unwrap();
    assert_eq!(&marker, b"live");
    assert!(
        stream.0.try_wait().unwrap().is_none(),
        "stream must be live before revocation"
    );
    p.ok(&["egress", "revoke", &grant]);
    p.wait("revoked live tunnel closes", 3, || {
        stream.0.try_wait().unwrap().is_some()
    });
    assert!(fetch(&a, url, &public.ip).contains("exit=22"));
    let expiring = p.ok(&[
        "egress",
        "grant",
        "--orb-name",
        &a,
        "--allow",
        &public.ip,
        "--ttl-secs",
        "2",
    ]);
    assert!(!expiring.is_empty());
    assert!(fetch(&a, url, &public.ip).contains("egress-fixture-live"));
    std::thread::sleep(Duration::from_secs(2));
    assert!(fetch(&a, url, &public.ip).contains("exit=22"));
    p.ok(&[
        "egress",
        "grant",
        "--orb-name",
        &a,
        "--allow",
        &public.ip,
        "--ttl-secs",
        "120",
    ]);
    p.ok(&["suspend", &a]);
    assert!(!p.state_dir(&a).join("runtime/egress.json").exists());
    p.ok(&["wake", &a]);
    assert!(
        fetch(&a, url, &public.ip).contains("exit=22"),
        "pre-suspend token survived rotation"
    );
    let fresh = orbd::egress::proxy_env(&h, &a).unwrap().unwrap();
    assert!(fetch(&a, &fresh["HTTPS_PROXY"], &public.ip).contains("egress-fixture-live"));
    assert!(
        !Plat::docker(&["inspect", "-f", "{{json .Config.Env}}", &p.container(&a)]).contains(url)
    );
    matrix(
        "egress: controlled public fixture allowed; missing/wrong/stolen/revoked/expired credentials denied; forbidden destinations rejected before connect; active tunnel revoked; wake rotates credential | PASS",
    );

    // An unavailable nft binary refuses execution and freezes existing work.
    let fake = p.dir.join("bin");
    std::fs::create_dir(&fake).unwrap();
    let sudo = fake.join("sudo");
    std::fs::write(&sudo, "#!/bin/sh\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    for args in [
        vec![
            "exec",
            &a,
            "--",
            "touch",
            "/workspace/project/should-not-run",
        ],
        vec!["contract", "--orb-name", &a],
        vec!["service", "start", "--orb-name", &a, "blocked"],
        vec!["service", "logs", "--orb-name", &a, "blocked"],
        vec!["service", "stop", "--orb-name", &a, "blocked"],
        vec!["stop", &a],
    ] {
        if args[0] == "service" && args[1] == "start" {
            p.ok(&[
                "service",
                "register",
                "--orb-name",
                &a,
                "blocked",
                "--command",
                "touch should-not-run",
                "--port",
                "4334",
                "--restart",
                "never",
            ]);
        }
        if args[0] == "stop" {
            p.ok(&["suspend", &a]);
        }
        let denied = p
            .cmd(&args)
            .env(
                "PATH",
                format!("{}:{}", fake.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap();
        assert!(
            !denied.status.success(),
            "isolation unavailable but {args:?} succeeded"
        );
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains("isolation nftables failed"),
            "{args:?}: {}",
            String::from_utf8_lossy(&denied.stderr)
        );
        assert_eq!(
            Plat::docker(&["inspect", "-f", "{{.State.Paused}}", &p.container(&a)]),
            "true"
        );
        // Prevent legitimate recovery from starting the intentionally blocked service.
        if args[0] == "service" && args[1] == "start" {
            p.ok(&["service", "stop", "--orb-name", &a, "blocked"]);
        }
        // Operator start reconciles quarantine without editing Orb lifecycle state.
        p.ok(&["start", &a]);
    }
    assert_eq!(
        p.exec(&a, "test ! -e should-not-run && echo refused")
            .trim(),
        "refused"
    );
    boundaries("isolation failure/recovery");
    matrix(
        "isolation unavailable: exec/contract/service/stop refused, container frozen, no marker created; recovery reapplied boundary before wake | PASS",
    );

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
        assert_eq!(
            Plat::docker(&["inspect", "-f", "{{.State.Running}}", &name]),
            "false"
        );
    }
    matrix(
        "isolation adoption: privileged and host-network containers refused before start | PASS",
    );

    let setup = p.repo.join(".agents/setup");
    let text = std::fs::read_to_string(&setup).unwrap();
    std::fs::write(setup, format!("{text}\ncurl --noproxy '' --proxytunnel -fsS --max-time 5 http://{}:443/ > prepared/download\n", public.ip)).unwrap();
    commit(&p.repo, "setup with explicitly authorized download");
    let c = p.name("setup-grant");
    let crashed = p
        .cmd(&[
            "create",
            &c,
            "--repo",
            p.repo.to_str().unwrap(),
            "--allow-egress",
            &public.ip,
        ])
        .env("ORBD_CRASH_AT", "host.after_provision")
        .output()
        .unwrap();
    assert!(!crashed.status.success());
    assert!(
        String::from_utf8_lossy(&crashed.stderr)
            .contains("ORBD_CRASH_INJECTED host.after_provision")
    );
    let old = orbd::egress::proxy_env(&h, &c).unwrap().unwrap();
    // Resume without renewing permission; the completed setup must not rerun,
    // and its interrupted cleanup must finish before snapshot publication.
    p.create(&c);
    assert_eq!(
        p.exec(&c, "cat prepared/download").trim(),
        "egress-fixture-live"
    );
    let active: i64 = h
        .conn
        .query_row(
            "SELECT count(*) FROM egress_grants WHERE orb = ?1 AND state = 'Active'",
            [&c],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(active, 0, "setup grant survived provisioning");
    assert!(orbd::egress::proxy_env(&h, &c).unwrap().is_none());
    p.ok(&[
        "egress",
        "grant",
        "--orb-name",
        &c,
        "--allow",
        &public.ip,
        "--ttl-secs",
        "30",
    ]);
    let denied = p.exec(&c, &format!("curl --noproxy '' --proxytunnel -fsS --max-time 3 -x '{}' http://{}:443/ 2>/dev/null; echo exit=$?", old["HTTPS_PROXY"], public.ip));
    assert!(
        denied.contains("exit=22"),
        "copied setup token regained authority"
    );
    let d = p.name("setup-restore");
    assert!(p.create(&d).contains("restored from snapshot"));
    assert_eq!(
        p.exec(&d, "cat prepared/download").trim(),
        "egress-fixture-live"
    );
    let image = h
        .lookup_snapshot(h.must(&c).unwrap().env_key.as_deref().unwrap())
        .unwrap()
        .unwrap()
        .0;
    let check = orbd::docker::docker(&[
        "run",
        "--rm",
        "--network",
        "none",
        "--entrypoint",
        "sh",
        &image,
        "-c",
        "test ! -e /orb/state/runtime/egress.json && echo credential-free",
    ])
    .unwrap();
    assert!(check.contains("credential-free"));
    assert!(
        !Plat::docker(&["image", "inspect", "-f", "{{json .Config.Env}}", &image])
            .to_ascii_lowercase()
            .contains("_proxy=")
    );
    matrix(
        "isolation setup: explicitly granted fixture download succeeded; SIGKILL after provision recovered with grant revoked before snapshot; copied token remained invalid after new grant; restored download present with no proxy runtime file or proxy image environment | PASS",
    );
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct HostFixture {
    port: u16,
    hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl HostFixture {
    fn new(port: u16) -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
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
                    c.set_read_timeout(Some(Duration::from_millis(100)))
                        .unwrap();
                    let _ = c.read(&mut [0; 1024]);
                    let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\nhost-fixture-live\n");
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        Self {
            port,
            hits,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for HostFixture {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.thread.take().unwrap().join();
    }
}

struct DestinationFixture {
    name: String,
    network: String,
    ip: String,
}
impl DestinationFixture {
    fn new(ip: &str, subnet: &str) -> Self {
        let f = Self {
            name: format!("egress-fixture-{}", rnd()),
            network: format!("fixture-{}", rnd()),
            ip: ip.into(),
        };
        orbd::docker::docker(&[
            "network",
            "create",
            "--internal",
            "--subnet",
            subnet,
            &f.network,
        ])
        .unwrap();
        let code = r#"for (const port of [80,443]) Bun.serve({port,hostname:'0.0.0.0',fetch(req){
            if(new URL(req.url).pathname==='/stream') { let timer; return new Response(new ReadableStream({start(c){timer=setInterval(()=>c.enqueue(new TextEncoder().encode('live\n')),50)},cancel(){clearInterval(timer)}})); }
            return new Response(req.headers.has('proxy-authorization')?'credential-leaked':'egress-fixture-live');
        }});"#;
        orbd::docker::docker(&[
            "run",
            "-d",
            "--name",
            &f.name,
            "--network",
            &f.network,
            "--ip",
            &f.ip,
            "oven/bun:1-debian",
            "bun",
            "-e",
            code,
        ])
        .unwrap();
        let address = format!("{}:443", f.ip).parse().unwrap();
        for _ in 0..20 {
            if let Ok(mut s) =
                std::net::TcpStream::connect_timeout(&address, Duration::from_millis(200))
            {
                s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                s.write_all(b"GET / HTTP/1.0\r\nHost: fixture\r\n\r\n")
                    .unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                if out.contains("egress-fixture-live") {
                    return f;
                }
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

// These inspection journeys deliberately need neither Docker nor inference.
fn inspection_host() -> orbd::host::Host {
    let home = std::env::temp_dir().join(format!("orbd-workbench-{}", rnd()));
    let h = orbd::host::Host::open(&home).unwrap();
    inspection_runs(&h);
    h
}

fn inspection_runs(h: &orbd::host::Host) {
    for (id, at, state) in [("run-a", 10, "Paused"), ("run-b", 20, "Completed")] {
        h.conn.execute("INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit, verify_command, max_turns, max_tool_calls, max_tokens, max_usd, max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at, cost_usd, lost_cost_upper_usd) VALUES (?1, 'goal', 'fixture', 'Fix clamp bounds', 'fixture/writer', ?2, 'standard', 'base', 'bun test', 15,30,10000,0.5,3,9999999999999,30,?3,?3,0.0187,0.0312)", rusqlite::params![id, state, at]).unwrap();
    }
}

fn inspection_goal(h: &orbd::host::Host) {
    h.conn.execute("INSERT INTO orbs (name,orb_id,state,step,size,repo,container_name,state_dir,portal_token,created_at,updated_at) VALUES ('fixture','fixture','Running','Started','small','fixture','fixture','unused','unused',0,0)", []).unwrap();
    let plan = serde_json::json!({"objective":"Coordinate the arithmetic checks","acceptance":"Arithmetic is checked","max_usd":0.5,"deadline_secs":300,"max_parallel":1,
        "steps":[{"id":"check","role":"builder","orb":"fixture","instruction":"Check arithmetic","model":"scripted/acceptance","max_usd":0.5,"verify":"bun test",
        "proof":{"criteria":[{"id":"arithmetic","description":"Arithmetic checks pass","command":"bun test"}]}}]});
    orbd::goals::create(h, "stored-goal", &plan.to_string()).unwrap();
}

#[test]
fn workbench_reconnects_without_effects_and_rejects_untrusted_clients() {
    let h = inspection_host();
    let reader = orbd::inspection::Inspector::open(&h.home).unwrap();
    let config = reader.options().unwrap();
    assert_eq!(config["orbs"], serde_json::json!([]));
    assert!(config["agentd_heartbeat_at"].is_null());
    drop(reader);
    inspection_goal(&h);
    h.conn
        .execute(
            "UPDATE goal_steps SET state='Completed',run_id='run-b' WHERE goal_id='stored-goal'",
            [],
        )
        .unwrap();
    let schema_before: i64 = h
        .conn
        .query_row("PRAGMA schema_version", [], |r| r.get(0))
        .unwrap();
    let missing = h.home.join("absent");
    assert!(orbd::inspection::Inspector::open(&missing).is_err());
    assert!(!missing.exists(), "inspection cannot initialize a host");
    let nonlocal = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["host", "workbench", "--bind", "0.0.0.0:0"])
        .env("ORBD_HOME", &missing)
        .output()
        .unwrap();
    assert!(!nonlocal.status.success());
    assert!(!missing.exists());
    h.set_credential("OPENROUTER_API_KEY", Some("inspection-host-only-secret"))
        .unwrap();
    for (id, value) in [("run-a", 11), ("run-b", 99), ("run-a", 22), ("run-a", 33)] {
        orbd::coder::emit(
            &h.conn,
            id,
            "goal",
            "fixture",
            serde_json::json!({ "value": value }),
        )
        .unwrap();
    }
    h.conn.execute("INSERT INTO model_calls (run_id, turn, attempt, state, request, request_sha256, reserved_usd, started_at) VALUES ('run-a', -1, 1, 'Lost', '{}', 'request-hash', 0.0312, 0)", []).unwrap();
    let reader = orbd::inspection::Inspector::open(&h.home).unwrap();
    h.conn
        .execute("UPDATE agent_lease SET heartbeat_at=12345 WHERE id=1", [])
        .unwrap();
    let config = reader.options().unwrap();
    assert_eq!(config["orbs"][0]["name"], "fixture");
    assert_eq!(config["agentd_heartbeat_at"], 12345);
    assert!(config["observed_at"].as_i64().unwrap() > 12345);
    assert!(!config.to_string().contains("inspection-host-only-secret"));
    assert_eq!(reader.goals().unwrap()[0]["id"], "stored-goal");
    assert!(reader.contains_goal("stored-goal").unwrap());
    assert!(!reader.contains_goal("missing").unwrap());
    let goal = reader.goal("stored-goal").unwrap();
    assert_eq!(goal["max_parallel"], 1);
    assert_eq!(goal["steps"][0]["run_state"], "Completed");
    assert_eq!(
        goal["steps"][0]["evidence_valid_now"], false,
        "completion without artifacts is not evidence"
    );
    assert_eq!(goal["usage"]["known_usd"], 0.0187);
    assert_eq!(goal["usage"]["lost_upper_usd"], 0.0312);
    assert_eq!(reader.runs(1).unwrap()[0]["id"], "run-b");
    assert!(reader.runs(0).is_err());
    assert!(reader.events("run-a", -1, 1).is_err());
    assert!(reader.events("run-a", 0, 201).is_err());
    assert!(reader.events("missing", 0, 1).is_err());
    let page = reader.events("run-a", 0, 2).unwrap();
    assert_eq!(
        page.events
            .iter()
            .map(|e| e.data["value"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![11, 22]
    );
    assert!(page.has_more);
    assert_eq!(page.next_cursor, 2);
    let run = reader.run("run-a").unwrap();
    assert_eq!(run["unresolved_model_calls"][0]["turn"], -1);
    assert_eq!(run["cost_usd"], 0.0187);
    assert_eq!(run["lost_cost_upper_usd"], 0.0312);
    // A live successor is not another unresolved lost attempt, and a completed
    // replacement does not erase the original conservative reservation.
    h.conn.execute("INSERT INTO model_calls (run_id, turn, attempt, state, request, request_sha256, reserved_usd, started_at) VALUES ('run-a', -1, 2, 'Completed', '{}', 'request-hash', 0.04, 0)", []).unwrap();
    assert_eq!(
        reader.run("run-a").unwrap()["unresolved_model_calls"],
        serde_json::json!([])
    );
    assert_eq!(reader.run("run-a").unwrap()["lost_cost_upper_usd"], 0.0312);
    drop(reader);

    let start = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_orbd"))
            .args(["host", "workbench", "--bind", "127.0.0.1:0"])
            .env("ORBD_HOME", &h.home)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
        (
            common::Sup {
                child,
                log: h.home.join("unused.log"),
            },
            port,
            std::fs::read_to_string(h.home.join("workbench.token")).unwrap(),
        )
    };
    let request = |port: u16, method: &str, target: &str, headers: &str| {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}\r\n"
        )
        .unwrap();
        let mut response = String::new();
        s.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        (
            head.split(' ').nth(1).unwrap().parse::<u16>().unwrap(),
            head.to_string(),
            body.to_string(),
        )
    };
    let (mut server, port, token) = start();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(h.home.join("workbench.token"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let auth = format!("Authorization: Bearer {token}\r\n");
    let (_, headers, html) = request(port, "GET", "/", "");
    assert!(html.contains("ImOrb · Workbench"));
    assert!(headers.contains("Cache-Control: no-store"));
    assert!(headers.contains("frame-ancestors 'none'"));
    assert_eq!(request(port, "GET", "/api/v1/goals", "").0, 401);
    assert_eq!(request(port, "GET", "/api/v1/goals/stored-goal", "").0, 401);
    assert_eq!(request(port, "GET", "/api/v1/goals/missing", &auth).0, 404);
    for path in [
        "/api/v1/goals/",
        "/api/v1/goals/%2e%2e",
        "/api/v1/goals/stored-goal/extra",
    ] {
        assert_eq!(request(port, "GET", path, &auth).0, 400);
    }
    assert_eq!(
        request(port, "POST", "/api/v1/commands", &auth).0,
        405,
        "read-only cannot schedule goals"
    );
    for path in [
        "/api/v1/setup/models",
        "/api/v1/setup/provider",
        "/api/v1/connect",
        "/api/v1/launch",
    ] {
        assert_eq!(
            request(
                port,
                "POST",
                path,
                &format!("{auth}Origin: http://127.0.0.1:{port}\r\n")
            )
            .0,
            405,
            "read-only cannot mutate setup via {path}"
        );
    }
    let (status, _, body) = request(port, "GET", "/api/v1/goals/stored-goal", &auth);
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["state"],
        "Draft"
    );
    assert_eq!(request(port, "GET", "/api/v1/runs", "").0, 401);
    assert_eq!(
        request(port, "GET", "/api/v1/runs?token=anything", "").0,
        401,
        "query strings never authenticate"
    );
    assert_eq!(
        request(
            port,
            "GET",
            "/api/v1/runs",
            &format!("{auth}Origin: https://evil.example\r\n")
        )
        .0,
        403
    );
    assert_eq!(
        request(
            port,
            "GET",
            "/api/v1/runs",
            &format!("{auth}Sec-Fetch-Site: cross-site\r\n")
        )
        .0,
        403
    );
    assert_eq!(
        request(
            port,
            "GET",
            "/api/v1/runs",
            &format!("{auth}Host: evil.example\r\n")
        )
        .0,
        400,
        "duplicate Host refused"
    );
    assert_eq!(
        request(port, "POST", "/api/v1/runs/run-a/resume", &auth).0,
        405
    );
    assert_eq!(
        request(port, "GET", "/api/v1/runs/run-a/events?after=-1", &auth).0,
        400
    );
    assert_eq!(
        request(port, "GET", "/api/v1/runs/run-a/events?limit=201", &auth).0,
        400
    );
    assert_eq!(
        request(
            port,
            "GET",
            "/api/v1/runs/run-a/events?after=0&after=1",
            &auth
        )
        .0,
        400
    );
    assert_eq!(
        request(port, "GET", "/api/v1/runs/%2e%2e/evidence", &auth).0,
        400
    );
    assert_eq!(request(port, "GET", "/api/v1/runs/missing", &auth).0, 404);
    let (_, _, body) = request(port, "GET", "/api/v1/runs", &auth);
    let list: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(list["runs"][0]["id"], "run-b");
    assert!(!body.contains("inspection-host-only-secret"));
    assert!(!body.contains("portal_token"));
    let (_, _, body) = request(
        port,
        "GET",
        "/api/v1/runs/run-a/events?after=2&limit=1",
        &auth,
    );
    let page: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(page["events"][0]["data"]["value"], 33);
    assert_eq!(page["next_cursor"], 3);
    assert_eq!(
        page["has_more"], false,
        "exact full final page is not more history"
    );
    server.sigkill();
    orbd::coder::emit(
        &h.conn,
        "run-a",
        "goal",
        "after_restart",
        serde_json::json!({ "value": 44 }),
    )
    .unwrap();
    let (mut restarted, port, new_token) = start();
    assert_ne!(token, new_token);
    assert_eq!(request(port, "GET", "/api/v1/runs", &auth).0, 401);
    let auth = format!("Authorization: Bearer {new_token}\r\n");
    let (_, _, body) = request(
        port,
        "GET",
        "/api/v1/runs/run-a/events?after=3&limit=2",
        &auth,
    );
    let page: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(page["events"].as_array().unwrap().len(), 1);
    assert_eq!(page["events"][0]["data"]["value"], 44);
    assert_eq!(page["next_cursor"], 4);
    let (_, _, body) = request(port, "GET", "/api/v1/runs/run-a/events?after=4", &auth);
    let page: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(page["events"], serde_json::json!([]));
    assert_eq!(page["next_cursor"], 4);
    let js = Command::new("bun").args(["-e", r#"
        const { ImOrbClient } = await import(process.env.CLIENT_PATH);
        const client = new ImOrbClient(process.env.WORKBENCH_URL, process.env.WORKBENCH_TOKEN);
        const config = await client.options();
        if (config.control !== false || config.agentd_heartbeat_at !== 12345 || config.observed_at <= 12345 || config.orbs[0].name !== 'fixture') throw Error('setup observations');
        if (JSON.stringify(config).includes('inspection-host-only-secret')) throw Error('setup leaked credential');
        const page = await client.events('run-a', { after: 3, limit: 1 });
        if (page.next_cursor !== 4 || page.events[0].data.value !== 44 || page.has_more) throw Error('cursor contract');
        if ((await client.run('run-a')).state !== 'Paused') throw Error('state contract');
        if ((await client.evidence('run-b')).receipt.available !== false) throw Error('missing evidence');
        if ((await client.goals()).goals[0].id !== 'stored-goal') throw Error('goal list');
        const goal = await client.goal('stored-goal');
        if (goal.steps[0].run_id !== 'run-b' || goal.steps[0].role !== 'builder' || goal.steps[0].evidence_valid_now !== false || goal.max_parallel !== 1) throw Error('goal inspection');
        const invalid = new ImOrbClient(process.env.WORKBENCH_URL, 'invalid');
        try { await invalid.runs(); throw Error('accepted bad token'); }
        catch (error) { if (error.status !== 401) throw error; }
        console.log('JavaScript inspection client: real HTTP contracts passed');
    "#]).env("CLIENT_PATH", Path::new(env!("CARGO_MANIFEST_DIR")).join("src/workbench/client.js"))
        .env("WORKBENCH_URL", format!("http://127.0.0.1:{port}"))
        .env("WORKBENCH_TOKEN", &new_token).output().unwrap();
    assert!(
        js.status.success(),
        "{}",
        String::from_utf8_lossy(&js.stderr)
    );
    let state: String = h
        .conn
        .query_row("SELECT state FROM agent_runs WHERE id = 'run-a'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "Paused");
    let count: i64 = h
        .conn
        .query_row("SELECT count(*) FROM model_calls", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2, "inspection never adds a provider call");
    assert_eq!(
        h.conn
            .query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        schema_before,
        "read-only workbench never migrates"
    );
    assert_eq!(
        h.conn
            .query_row("SELECT state FROM goals WHERE id='stored-goal'", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
        "Draft"
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM workbench_commands", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        h.credential("OPENROUTER_API_KEY").as_deref(),
        Some("inspection-host-only-secret")
    );
    restarted.sigkill();
    std::fs::remove_dir_all(&h.home).unwrap();
    matrix(
        "workbench | reconnect from exclusive per-run cursor after server restart; auth rotates; mutation/origin/traversal refused; no model dispatch or state change",
    );
}

#[test]
fn workbench_app_connect_and_provider_setup_are_private_and_explicit() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("orbd-app-{}", rnd()));
    let home = dir.join("new-home");
    std::fs::create_dir_all(&dir).unwrap();
    let requests = dir.join("metadata-requests");
    std::fs::write(&requests, "").unwrap();
    // Only metadata is served. In particular, a public model list must not be
    // mistaken for proof that OpenRouter accepted the supplied credential.
    let child = Command::new("bun").args(["-e", r#"
        const {appendFileSync}=require('node:fs');
        const server=Bun.serve({hostname:'127.0.0.1',port:0,fetch(req){
            const path=new URL(req.url).pathname;
            appendFileSync(process.env.REQUESTS,req.method+' '+path+'\n');
            if(req.method!=='GET')return new Response('not metadata',{status:405});
            if(req.headers.get('x-api-key')){
                if(req.headers.get('x-api-key')!=='setup-anthropic-secret'||req.headers.get('anthropic-version')!=='2023-06-01')return new Response('bad key',{status:401});
                if(path==='/models')return Response.json({data:[{id:'claude-haiku-4-5-20251001',display_name:'Claude Haiku 4.5'}]});
                return new Response('wrong Anthropic endpoint',{status:404});
            }
            const auth=req.headers.get('authorization');
            if(auth==='Bearer setup-redirect-secret')return new Response(null,{status:302,headers:{Location:new URL('/redirect-target',req.url).href}});
            if(path==='/key'){
                if(auth!=='Bearer setup-valid-secret')return new Response('UPSTREAM_PRIVATE_DETAIL '+auth,{status:401});
                return Response.json({data:{is_free_tier:false}});
            }
            if(path==='/models')return Response.json({data:[
                {id:'fixture/priced',name:'Fixture priced model',pricing:{prompt:'0.000002',completion:'0.000008'}},
                {id:'fixture/unpriced',name:'Fixture unpriced model'}
            ]});
            return new Response('unexpected destination',{status:404});
        }});
        console.error(server.port);
    "#]).env("REQUESTS", &requests).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let mut metadata = common::Sup {
        child,
        log: dir.join("unused-metadata.log"),
    };
    let mut line = String::new();
    std::io::BufReader::new(metadata.child.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let metadata_port: u16 = line
        .trim()
        .parse()
        .expect("metadata fixture listening port");
    let start = || {
        let child = Command::new(env!("CARGO_BIN_EXE_orbd"))
            .args(["app", "--home"])
            .arg(&home)
            .args(["--bind", "127.0.0.1:0", "--no-open"])
            .env(
                "ORBD_MODEL_BASE_URL",
                format!("http://127.0.0.1:{metadata_port}"),
            )
            .env("ORBD_ALLOW_KEY_TO_CUSTOM_BASE", "1")
            .env_remove("ORBD_CRASH_AT")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut server = common::Sup {
            child,
            log: dir.join("unused-app.log"),
        };
        let mut line = String::new();
        std::io::BufReader::new(server.child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line
            .trim()
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .expect("app listening port");
        let until = Instant::now() + Duration::from_secs(5);
        while std::fs::read_to_string(home.join("workbench.connect"))
            .unwrap_or_default()
            .is_empty()
        {
            assert!(
                Instant::now() < until,
                "app must publish its private launch code"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        (server, port)
    };
    assert!(!home.exists());
    let nonlocal = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["app", "--home"])
        .arg(&home)
        .args(["--bind", "0.0.0.0:0", "--no-open"])
        .output()
        .unwrap();
    assert!(!nonlocal.status.success());
    assert!(
        !home.exists(),
        "invalid app bind must not initialize a home"
    );
    let (mut server, port) = start();
    assert!(
        home.join("host.db").is_file(),
        "app initializes a new host without a separate CLI step"
    );
    for name in ["workbench.connect", "workbench.token"] {
        assert_eq!(
            std::fs::metadata(home.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "private {name}"
        );
    }
    let host = format!("127.0.0.1:{port}");
    let origin = format!("http://{host}");
    let code = std::fs::read_to_string(home.join("workbench.connect")).unwrap();
    assert!(!code.trim().is_empty());
    let connect = serde_json::json!({"code":code}).to_string();
    assert_eq!(http(port, &host, "/api/v1/config", &[]).0, 401);
    for bad_origin in [
        None,
        Some("null"),
        Some("https://evil.example"),
        Some("http://127.0.0.1"),
    ] {
        let headers = bad_origin
            .map(|value| vec![("Origin", value)])
            .unwrap_or_default();
        assert_eq!(
            http_request(port, &host, "POST", "/api/v1/connect", &headers, &connect).0,
            403
        );
    }
    let other_loopback_origin = format!("http://localhost:{port}");
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/connect",
            &[("Origin", &other_loopback_origin)],
            &connect
        )
        .0,
        403,
        "loopback aliases are not the exact Origin"
    );
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/connect",
            &[("Origin", &origin)],
            r#"{"code":"incorrect"}"#
        )
        .0,
        401
    );
    let (status, response) = http_request(
        port,
        &host,
        "POST",
        "/api/v1/connect",
        &[("Origin", &origin)],
        &connect,
    );
    assert_eq!(status, 200, "{response}");
    let token = serde_json::from_str::<Value>(body(&response)).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        token,
        std::fs::read_to_string(home.join("workbench.token")).unwrap()
    );
    assert!(
        !home.join("workbench.connect").exists(),
        "successful exchange removes the launch code"
    );
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/connect",
            &[("Origin", &origin)],
            &connect
        )
        .0,
        401,
        "launch codes are single-use"
    );
    let auth = format!("Bearer {token}");
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/launch",
            &[("Origin", &origin)],
            "{}"
        )
        .0,
        401
    );
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/launch",
            &[("Authorization", &auth)],
            "{}"
        )
        .0,
        403
    );
    let (status, response) = http_request(
        port,
        &host,
        "POST",
        "/api/v1/launch",
        &[("Authorization", &auth), ("Origin", &origin)],
        "{}",
    );
    assert_eq!(status, 200);
    let fresh: Value = serde_json::from_str(body(&response)).unwrap();
    assert_ne!(fresh["code"].as_str(), Some(code.as_str()));
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/connect",
            &[("Origin", &origin)],
            &fresh.to_string()
        )
        .0,
        200,
        "operator can reopen without restarting the app"
    );
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/connect",
            &[("Origin", &origin)],
            &fresh.to_string()
        )
        .0,
        401
    );
    // Exercise the desktop entry's actual app/open path without launching a GUI.
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let opened = dir.join("opened-url");
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::fs::write(
        bin.join(opener),
        "#!/bin/sh\nprintf '%s' \"$1\" > \"$OPENED_URL\"\n",
    )
    .unwrap();
    std::fs::set_permissions(bin.join(opener), std::fs::Permissions::from_mode(0o700)).unwrap();
    let reopened = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args(["app", "--home"])
        .arg(&home)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("OPENED_URL", &opened)
        .output()
        .unwrap();
    assert!(
        reopened.status.success(),
        "{}",
        String::from_utf8_lossy(&reopened.stderr)
    );
    let until = Instant::now() + Duration::from_secs(5);
    while std::fs::read_to_string(&opened)
        .unwrap_or_default()
        .is_empty()
    {
        assert!(
            Instant::now() < until,
            "launcher must open the local browser"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let url = std::fs::read_to_string(&opened).unwrap();
    let code = url
        .strip_prefix(&format!("{origin}/#connect="))
        .expect("fragment launch, never a query-string token");
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/connect",
            &[("Origin", &origin)],
            &serde_json::json!({"code":code}).to_string()
        )
        .0,
        200
    );
    assert_eq!(
        std::fs::read_to_string(home.join("workbench.token")).unwrap(),
        token,
        "reopen does not restart or rotate the existing server"
    );
    let config = || {
        let (status, response) = http(port, &host, "/api/v1/config", &[("Authorization", &auth)]);
        assert_eq!(status, 200, "{response}");
        for secret in [
            code,
            token.as_str(),
            "setup-valid-secret",
            "setup-auth-failure-secret",
            "setup-redirect-secret",
            "setup-anthropic-secret",
        ] {
            assert!(
                !body(&response).contains(secret),
                "config must not expose authentication material"
            );
        }
        serde_json::from_str::<Value>(body(&response)).unwrap()
    };
    let initial = config();
    assert_eq!(initial["control"], true);
    assert!(
        initial["setup"].is_object(),
        "config exposes beginner setup state"
    );
    assert!(initial["setup"]["provider"].is_null());
    assert_eq!(initial["setup"]["jobs"], serde_json::json!([]));
    let post = |action: &str, value: &Value| {
        http_request(
            port,
            &host,
            "POST",
            &format!("/api/v1/setup/{action}"),
            &[("Authorization", &auth), ("Origin", &origin)],
            &value.to_string(),
        )
    };
    let provider = serde_json::json!({"provider":"openrouter","key":"setup-valid-secret","model":"fixture/priced"});
    for action in ["models", "provider"] {
        assert_eq!(
            http_request(
                port,
                &host,
                "POST",
                &format!("/api/v1/setup/{action}"),
                &[("Authorization", &auth)],
                &provider.to_string()
            )
            .0,
            403
        );
        assert_eq!(
            http_request(
                port,
                &host,
                "POST",
                &format!("/api/v1/setup/{action}"),
                &[("Origin", &origin)],
                &provider.to_string()
            )
            .0,
            401
        );
    }
    assert_eq!(
        std::fs::read_to_string(&requests).unwrap(),
        "",
        "rejected requests cannot forward the key"
    );
    let (status, response) = post("models", &provider);
    assert_eq!(status, 200, "{response}");
    assert!(!response.contains("setup-valid-secret"));
    let models: Value = serde_json::from_str(body(&response)).unwrap();
    assert_eq!(models["models"][0]["id"], "fixture/priced");
    assert_eq!(models["models"][0]["input_per_mtok"], 2.0);
    assert_eq!(models["models"][0]["output_per_mtok"], 8.0);
    assert!(models["models"][1]["input_per_mtok"].is_null());
    assert!(
        !home.join("credentials.env").exists(),
        "listing models is not consent to save a key"
    );
    assert_eq!(
        std::fs::read_to_string(&requests).unwrap(),
        "GET /key\nGET /models\n"
    );
    for (key, http_status) in [
        ("setup-auth-failure-secret", "401"),
        ("setup-redirect-secret", "302"),
    ] {
        let mut rejected = provider.clone();
        rejected["key"] = key.into();
        let before = std::fs::read_to_string(&requests).unwrap();
        let (status, response) = post("provider", &rejected);
        assert_eq!(status, 409, "{response}");
        let error: Value = serde_json::from_str(body(&response)).unwrap();
        assert!(error["error"].as_str().unwrap().contains(http_status));
        assert!(!response.contains(key));
        assert!(!response.contains("UPSTREAM_PRIVATE_DETAIL"));
        assert!(!response.contains("redirect-target"));
        assert_eq!(
            std::fs::read_to_string(&requests).unwrap(),
            format!("{before}GET /key\n"),
            "neither a redirect nor a failed key may reach models or another destination"
        );
        assert!(!home.join("credentials.env").exists());
        assert!(config()["setup"]["provider"].is_null());
    }
    for model in ["fixture/unavailable", "fixture/unpriced"] {
        let mut rejected = provider.clone();
        rejected["model"] = model.into();
        assert_eq!(
            post("provider", &rejected).0,
            409,
            "must select an available model with known prices"
        );
        assert!(!home.join("credentials.env").exists());
    }
    let anthropic = serde_json::json!({"provider":"anthropic","key":"setup-anthropic-secret","model":"claude-haiku-4-5-20251001"});
    let (status, response) = post("models", &anthropic);
    assert_eq!(status, 200, "{response}");
    let listed: Value = serde_json::from_str(body(&response)).unwrap();
    assert_eq!(listed["models"][0]["input_per_mtok"], 1.0);
    assert_eq!(listed["models"][0]["output_per_mtok"], 5.0);
    assert_eq!(post("provider", &anthropic).0, 200);
    assert_eq!(config()["setup"]["provider"]["provider"], "anthropic");
    let (status, response) = post("provider", &provider);
    assert_eq!(status, 200, "{response}");
    assert_eq!(
        serde_json::from_str::<Value>(body(&response)).unwrap()["saved"],
        true
    );
    let saved = config()["setup"]["provider"].clone();
    assert_eq!(saved["provider"], "openrouter");
    assert_eq!(saved["model"], "fixture/priced");
    assert_eq!(saved["input_per_mtok"], 2.0);
    assert_eq!(saved["output_per_mtok"], 8.0);
    assert_eq!(
        std::fs::metadata(home.join("credentials.env"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let h = orbd::host::Host::open(&home).unwrap();
    assert_eq!(
        h.credential("OPENROUTER_API_KEY").as_deref(),
        Some("setup-valid-secret")
    );
    assert_eq!(
        h.credential("ANTHROPIC_API_KEY").as_deref(),
        Some("setup-anthropic-secret")
    );
    inspection_runs(&h);
    let credentials = std::fs::read(home.join("credentials.env")).unwrap();
    let before = std::fs::read_to_string(&requests).unwrap();
    for state in ["Paused", "Running", "AwaitingApproval", "Verifying"] {
        h.conn
            .execute("UPDATE agent_runs SET state=?1 WHERE id='run-a'", [state])
            .unwrap();
        let mut changed = provider.clone();
        changed["key"] = "setup-must-not-replace-secret".into();
        let (status, response) = post("provider", &changed);
        assert_eq!(status, 409, "active {state}: {response}");
        assert!(
            body(&response).contains("active"),
            "active work is rejected before provider validation"
        );
        assert_eq!(config()["setup"]["provider"], saved);
        assert_eq!(
            std::fs::read(home.join("credentials.env")).unwrap(),
            credentials
        );
    }
    assert_eq!(
        std::fs::read_to_string(&requests).unwrap(),
        before,
        "active work forbids even metadata validation for a settings change"
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM workbench_commands", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0,
        "provider keys and setup payloads never enter the command journal"
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM model_calls", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0,
        "setup does not dispatch model inference"
    );
    let command = |id: &str, value: Value| {
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/commands",
            &[
                ("Authorization", &auth),
                ("Origin", &origin),
                ("Idempotency-Key", id),
            ],
            &value.to_string(),
        )
    };
    for (id, source, confirmed) in [
        ("no-hooks", dir.to_str().unwrap(), false),
        ("bad-source", "https://evil.example/repo", true),
        ("bad-path", "/nonexistent-imorb-workbench-fixture", true),
    ] {
        assert_eq!(command(id, serde_json::json!({"action":"create_workspace","name":"example","source":source,"setup_confirmed":confirmed})).0, 409);
    }
    assert_eq!(
        config()["setup"]["jobs"],
        serde_json::json!([]),
        "refused setup never schedules a job"
    );
    for (id, state) in [("queued-fixture", "Queued"), ("running-fixture", "Running")] {
        h.conn.execute("INSERT INTO workbench_setup_jobs(id,name,source,state,created_at,updated_at) VALUES (?1,?1,'/fixture',?2,0,0)", rusqlite::params![id,state]).unwrap();
    }
    server.sigkill();
    let (mut restarted, new_port) = start();
    let new_host = format!("127.0.0.1:{new_port}");
    assert_eq!(
        http(
            new_port,
            &new_host,
            "/api/v1/config",
            &[("Authorization", &auth)]
        )
        .0,
        401
    );
    let new_token = std::fs::read_to_string(home.join("workbench.token")).unwrap();
    let (status, response) = http(
        new_port,
        &new_host,
        "/api/v1/config",
        &[("Authorization", &format!("Bearer {new_token}"))],
    );
    assert_eq!(status, 200);
    let recovered: Value = serde_json::from_str(body(&response)).unwrap();
    assert_eq!(
        recovered["setup"]["provider"], saved,
        "provider setup persists across app restart"
    );
    let jobs = recovered["setup"]["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    assert!(
        jobs.iter().all(|job| job["state"] == "Interrupted"),
        "interrupted hooks are not automatically replayed"
    );
    assert!(!response.contains("setup-valid-secret"));
    assert_eq!(
        std::fs::read(home.join("credentials.env")).unwrap(),
        credentials
    );
    restarted.sigkill();
    metadata.sigkill();
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
    matrix(
        "workbench app | new home; private single-use connect; exact Origin; metadata-only provider validation; private persistent key; priced available model; active settings locked; redirect/auth failures sanitized",
    );
}

#[test]
fn workbench_installation_is_explicit_durable_and_fail_closed() {
    let h = inspection_host();
    let start = |control: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_orbd"));
        command.args(["host", "workbench", "--bind", "127.0.0.1:0"]);
        if control {
            command.arg("--control");
        }
        let mut child = command
            .env("ORBD_HOME", &h.home)
            .env("ORBD_PACKAGED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
        (
            common::Sup {
                child,
                log: h.home.join("unused.log"),
            },
            port,
        )
    };
    let (mut server, port) = start(true);
    let host = format!("127.0.0.1:{port}");
    let origin = format!("http://{host}");
    let token = format!(
        "Bearer {}",
        std::fs::read_to_string(h.home.join("workbench.token")).unwrap()
    );
    let post = |id: &str, command: Value| {
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/commands",
            &[
                ("Authorization", &token),
                ("Origin", &origin),
                ("Idempotency-Key", id),
            ],
            &command.to_string(),
        )
    };
    let config = || {
        let (status, response) = http(port, &host, "/api/v1/config", &[("Authorization", &token)]);
        assert_eq!(status, 200);
        serde_json::from_str::<Value>(body(&response)).unwrap()
    };
    assert_eq!(config()["installation"]["state"], "Needed");
    assert_eq!(
        post(
            "no-consent",
            serde_json::json!({"action":"prepare_host","setup_confirmed":false})
        )
        .0,
        409
    );
    assert_eq!(
        post(
            "active-work",
            serde_json::json!({"action":"prepare_host","setup_confirmed":true})
        )
        .0,
        409,
        "paused work also blocks system configuration"
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM workbench_installation", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(post("blocked-workspace", serde_json::json!({"action":"create_workspace","name":"new","source":"https://github.com/octocat/Hello-World","setup_confirmed":true})).0, 409);
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM workbench_setup_jobs", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    // Seed an interrupted operation without ever invoking the privileged helper.
    h.conn
        .execute(
            "INSERT INTO workbench_installation VALUES(1,'Running',NULL)",
            [],
        )
        .unwrap();
    server.sigkill();
    let (mut server, port) = start(true);
    let host = format!("127.0.0.1:{port}");
    let token = format!(
        "Bearer {}",
        std::fs::read_to_string(h.home.join("workbench.token")).unwrap()
    );
    let (_, response) = http(port, &host, "/api/v1/config", &[("Authorization", &token)]);
    let config: Value = serde_json::from_str(body(&response)).unwrap();
    assert_eq!(config["installation"]["state"], "Interrupted");
    assert!(
        config["installation"]["error"]
            .as_str()
            .unwrap()
            .contains("retry explicitly")
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM model_calls", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    server.sigkill();
    h.conn
        .execute("UPDATE workbench_installation SET state='Running'", [])
        .unwrap();
    let (mut server, port) = start(false);
    let host = format!("127.0.0.1:{port}");
    let token = format!(
        "Bearer {}",
        std::fs::read_to_string(h.home.join("workbench.token")).unwrap()
    );
    let (_, response) = http(port, &host, "/api/v1/config", &[("Authorization", &token)]);
    assert_eq!(
        serde_json::from_str::<Value>(body(&response)).unwrap()["installation"]["state"],
        "Running",
        "read-only inspection never recovers or writes installation state"
    );
    let command = serde_json::json!({"action":"prepare_host","setup_confirmed":true}).to_string();
    assert_eq!(
        http_request(
            port,
            &host,
            "POST",
            "/api/v1/commands",
            &[
                ("Authorization", &token),
                ("Origin", &format!("http://{host}")),
                ("Idempotency-Key", "readonly")
            ],
            &command
        )
        .0,
        405
    );
    server.sigkill();
    std::fs::remove_dir_all(&h.home).unwrap();
}

#[test]
fn workbench_evidence_requires_host_digests_and_contained_files() {
    let h = inspection_host();
    let reader = orbd::inspection::Inspector::open(&h.home).unwrap();
    assert_eq!(
        reader.evidence("run-b").unwrap()["receipt"]["available"],
        false,
        "Completed without an artifact is not evidence"
    );
    let root = orbd::coder::run_dir(&h.home, "run-b");
    let proof = root.join("proof-1");
    std::fs::create_dir_all(&proof).unwrap();
    let diff = root.join("final.diff");
    std::fs::write(&diff, "-wrong\n+right\n").unwrap();
    std::fs::write(root.join("receipt.json"), "{\"state\":\"Completed\"}").unwrap();
    h.conn.execute("UPDATE agent_runs SET diff_path = ?1, diff_sha256 = ?2, receipt_path = ?3, receipt_sha256 = ?4 WHERE id = 'run-b'", rusqlite::params![diff.to_str(), orbd::util::sha256_file(&diff).unwrap(), root.join("receipt.json").to_str(), orbd::util::sha256_file(&root.join("receipt.json")).unwrap()]).unwrap();
    std::fs::write(proof.join("check.log"), "1 pass; 0 fail").unwrap();
    let manifest = serde_json::json!({ "files": [{ "path": "check.log", "sha256": orbd::util::sha256_file(&proof.join("check.log")).unwrap() }] }).to_string();
    std::fs::write(proof.join("manifest.json"), &manifest).unwrap();
    h.conn
        .execute(
            "INSERT INTO proof_bundles VALUES ('run-b', 1, ?1, ?2, 1, 0)",
            rusqlite::params![proof.to_str(), orbd::util::sha256_hex(manifest.as_bytes())],
        )
        .unwrap();
    let evidence = reader.evidence("run-b").unwrap();
    assert_eq!(evidence["diff"]["text"], "-wrong\n+right\n");
    assert_eq!(evidence["receipt"]["integrity_ok"], true);
    assert_eq!(evidence["proof"]["integrity_ok"], true);
    std::fs::write(proof.join("check.log"), "forged success").unwrap();
    assert_eq!(
        reader.evidence("run-b").unwrap()["proof"]["integrity_ok"],
        false
    );
    // Rewriting BOTH a log and its manifest cannot replace the host's anchor.
    std::fs::write(proof.join("manifest.json"), serde_json::json!({ "files": [{ "path": "check.log", "sha256": orbd::util::sha256_file(&proof.join("check.log")).unwrap() }] }).to_string()).unwrap();
    assert_eq!(
        reader.evidence("run-b").unwrap()["proof"]["integrity_ok"],
        false
    );
    std::fs::write(&diff, "forged diff").unwrap();
    let bad = reader.evidence("run-b").unwrap();
    assert_eq!(bad["diff"]["integrity_ok"], false);
    assert!(
        bad["diff"]["text"].is_null(),
        "never render untrusted evidence as verified"
    );
    // Even a host-recorded matching hash cannot turn the reader into a file API.
    let outside = h.home.join("private.txt");
    std::fs::write(&outside, "not-for-browser").unwrap();
    std::fs::remove_file(&diff).unwrap();
    std::os::unix::fs::symlink(&outside, &diff).unwrap();
    h.conn
        .execute(
            "UPDATE agent_runs SET diff_sha256 = ?1 WHERE id = 'run-b'",
            [orbd::util::sha256_file(&outside).unwrap()],
        )
        .unwrap();
    let bad = reader.evidence("run-b").unwrap();
    assert_eq!(bad["diff"]["integrity_ok"], false);
    assert!(!bad.to_string().contains("not-for-browser"));
    std::fs::remove_file(root.join("receipt.json")).unwrap();
    assert_eq!(
        reader.evidence("run-b").unwrap()["receipt"]["integrity_ok"],
        false
    );
    // Manifest paths cannot escape the bundle, even with a matching host anchor.
    let escaped = serde_json::json!({ "files": [{ "path": "../../private.txt", "sha256": orbd::util::sha256_file(&outside).unwrap() }] }).to_string();
    std::fs::write(proof.join("manifest.json"), &escaped).unwrap();
    h.conn
        .execute(
            "UPDATE proof_bundles SET manifest_sha256 = ?1 WHERE run_id = 'run-b'",
            [orbd::util::sha256_hex(escaped.as_bytes())],
        )
        .unwrap();
    assert_eq!(
        reader.evidence("run-b").unwrap()["proof"]["integrity_ok"],
        false
    );
    std::fs::remove_dir_all(&h.home).unwrap();
    matrix(
        "workbench evidence | missing receipt not inferred; diff/receipt/manifest anchored to host digest; forged bundle and escaping symlink rejected",
    );
}

#[test]
fn workbench_chat_commands_are_scoped_durable_and_not_replayed() {
    let h = inspection_host();
    inspection_goal(&h);
    for (seq, role, content) in [
        (1, "user", "goal plus generated instructions"),
        (
            2,
            "assistant",
            "Checked Ω and <script>literal text</script>",
        ),
    ] {
        h.conn.execute("INSERT INTO agent_messages (run_id,seq,role,content,created_at) VALUES ('run-a',?1,?2,?3,0)", rusqlite::params![seq,role,content]).unwrap();
    }
    h.conn.execute("INSERT INTO agent_approvals (id,run_id,call_id,kind,summary,payload,payload_sha256,state,created_at) VALUES ('approval-a','run-a','call-a','effect','fixture effect','{}','payload-hash','Pending',0)", []).unwrap();
    let start = |crash: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orbd"));
        cmd.args(["host", "workbench", "--control", "--bind", "127.0.0.1:0"])
            .env("ORBD_HOME", &h.home)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if crash {
            cmd.env("ORBD_CRASH_AT", "workbench.after_command");
        }
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().rsplit(':').next().unwrap().parse().unwrap();
        (
            common::Sup {
                child,
                log: h.home.join("unused.log"),
            },
            port,
        )
    };
    let check = |port: u16, code: &str| {
        let output = Command::new("bun")
            .args(["-e", code])
            .env(
                "CLIENT_PATH",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/workbench/client.js"),
            )
            .env("BASE", format!("http://127.0.0.1:{port}"))
            .env(
                "TOKEN",
                std::fs::read_to_string(h.home.join("workbench.token")).unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let (mut server, port) = start(false);
    // A rejected upload must deliver its HTTP response, not reset the connection
    // because the server closed while the request body was still in flight.
    for i in 0..10 {
        let token = std::fs::read_to_string(h.home.join("workbench.token")).unwrap();
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        // A sender that stalls after one byte must receive the rejection too.
        let body = if i % 2 == 0 {
            "x".repeat(66000)
        } else {
            "x".to_string()
        };
        let request = format!(
            "POST /api/v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: 66000\r\n\r\n{body}"
        );
        socket.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        socket
            .read_to_string(&mut response)
            .expect("oversized upload must receive HTTP 413 without a reset");
        assert!(response.starts_with("HTTP/1.1 413 "), "{response}");
    }
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM workbench_commands", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    check(
        port,
        r#"
        const {ImOrbClient} = await import(process.env.CLIENT_PATH);
        const c=new ImOrbClient(process.env.BASE,process.env.TOKEN);
        const assert=(v,m)=>{if(!v)throw Error(m)};
        const refuse=async (command,id,status)=>{try{await c.command(command,id);throw Error('accepted invalid command')}catch(e){assert(e.status===status,id+': '+e.message)}};
        assert((await c.options()).control===true,'control mode');
        await refuse({action:'goal_start',goal:'stored-goal',spend_confirmed:false},'goal-no-spend',409);
        await refuse({action:'goal_start',goal:'stored-goal'},'goal-missing-spend',400);
        await refuse({action:'goal_start',goal:'missing',spend_confirmed:true},'goal-missing',409);
        await refuse({action:'goal_pause',goal:'../stored-goal'},'goal-invalid',409);
        await refuse({action:'goal_start',goal:'stored-goal',spend_confirmed:true,shell:'true'},'goal-shell',400);
        const start={action:'goal_start',goal:'stored-goal',spend_confirmed:true};
        const accepted=await c.command(start,'goal-start');
        assert(accepted.goal==='stored-goal'&&accepted.accepted===true&&!accepted.run,'goal response shape');
        assert((await c.goal('stored-goal')).state==='Running','goal started');
        await c.command({action:'goal_pause',goal:'stored-goal'},'goal-pause');
        await c.command(start,'goal-start');
        assert((await c.goal('stored-goal')).state==='Paused','idempotent start replay must not resume scheduling');
        await refuse({...start,spend_confirmed:false},'goal-start',409);
        await c.command(start,'goal-resume');
        await c.command({action:'goal_cancel',goal:'stored-goal'},'goal-cancel');
        await c.command({action:'goal_cancel',goal:'stored-goal'},'goal-cancel');
        assert((await c.goal('stored-goal')).state==='Cancelled','goal cancelled');
        await refuse(start,'goal-terminal',409);
        const p=await c.messages('run-a',{limit:1});
        assert(p.messages[0].content==='Fix clamp bounds'&&p.next_cursor===1&&p.has_more,'goal projection and cursor');
        const q=await c.messages('run-a',{after:p.next_cursor,limit:1});
        assert(q.messages[0].content==='Checked Ω and <script>literal text</script>'&&!q.has_more,'unmodified assistant content');
        const cmd={action:'message',run:'run-a',message:'Keep Ω and the public API stable'};
        const raw=async(extra={})=>fetch(process.env.BASE+'/api/v1/commands',{method:'POST',headers:{Authorization:'Bearer '+process.env.TOKEN,'Content-Type':'application/json','Idempotency-Key':'csrf',...extra},body:JSON.stringify(cmd)});
        assert((await raw()).status===403,'missing Origin');
        assert((await raw({Origin:'https://evil.example'})).status===403,'foreign Origin');
        assert((await raw({Origin:process.env.BASE,Authorization:'Bearer invalid'})).status===401,'invalid bearer');
        await c.command(cmd,'message-1'); await c.command(cmd,'message-1');
        assert((await c.messages('run-a')).queued.length===1,'lost-response replay must not duplicate instruction');
        await refuse({...cmd,message:'different'},'message-1',409);
        await refuse({...cmd,engine:'claude-code'},'unknown-field',400);
        await refuse({...cmd,message:' '},'empty-message',409);
        await refuse({...cmd,message:'x'.repeat(66000)},'oversize',413);
        await refuse({action:'continue',run:'run-b',message:'More',spend_confirmed:false},'no-spend',409);
        await refuse({action:'continue',run:'run-b',message:'More',spend_confirmed:true},'occupied-orb',409);
        await refuse({action:'start',orb:'fixture',goal:'New',model:'fixture/writer',verify:'true',max_usd:0.5,spend_confirmed:false},'unconfirmed-start',409);
        await refuse({action:'approval',run:'run-b',id:'approval-a',approve:true,reason:'reviewed',payload_sha256:'payload-hash'},'wrong-run',409);
        await refuse({action:'approval',run:'run-a',id:'approval-a',approve:true,reason:'reviewed',payload_sha256:'changed'},'wrong-hash',409);
        await c.command({action:'approval',run:'run-a',id:'approval-a',approve:false,reason:'Not authorized',payload_sha256:'payload-hash'},'deny-1');
        assert((await c.run('run-a')).approvals[0].state==='Denied','approval decision');
        await c.command({action:'resume',run:'run-a'},'resume-1');
        assert((await c.run('run-a')).state==='Running','resume');
        await c.command({action:'pause',run:'run-a'},'pause-1');
        assert((await c.run('run-a')).pause_requested===true,'pause intent');
        await c.command({action:'cancel',run:'run-a'},'cancel-1');
        assert((await c.run('run-a')).cancel_requested===true,'cancel intent');
    "#,
    );
    server.sigkill();
    // Genuine SIGKILL after steering commits, before its HTTP outcome is saved.
    let (mut crashed, port) = start(true);
    check(
        port,
        r#"
        const {ImOrbClient}=await import(process.env.CLIENT_PATH);
        const c=new ImOrbClient(process.env.BASE,process.env.TOKEN);
        let lost=false;
        try { await c.command({action:'message',run:'run-a',message:'Crash boundary instruction'},'crash-1'); }
        catch(e) { if(e.status)throw e; lost=true; }
        if(!lost)throw Error('expected disconnect');
    "#,
    );
    assert!(!crashed.child.wait().unwrap().success());
    let (mut restarted, port) = start(false);
    check(
        port,
        r#"
        const {ImOrbClient}=await import(process.env.CLIENT_PATH);
        const c=new ImOrbClient(process.env.BASE,process.env.TOKEN);
        try { await c.command({action:'message',run:'run-a',message:'Crash boundary instruction'},'crash-1'); throw Error('replayed uncertain command'); }
        catch(e) { if(e.status!==409||!e.deliveryUnknown)throw e; }
        const queued=(await c.messages('run-a')).queued;
        if(queued.length!==3||queued[0].content!=='Keep Ω and the public API stable'||queued[2].content!=='Crash boundary instruction')throw Error('instruction was duplicated or lost');
        if(!queued[1].content.startsWith('Host resume freshness: unknown.'))throw Error('legacy resume omitted freshness guidance');
        if((await c.run('run-a')).max_usd!==0.5)throw Error('commands raised cumulative budget');
    "#,
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM model_calls", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    restarted.sigkill();
    std::fs::remove_dir_all(h.home).unwrap();
    matrix(
        "workbench chat | scoped operator commands, explicit spending, cursor messages, approvals, SIGKILL after delivery; uncertain command never replayed; no provider dispatch in control-plane test",
    );
}

#[test]
fn goals_reject_unbounded_plans_and_persist_controls() {
    use orbd::goals;
    use serde_json::json;
    let h = inspection_host();
    for orb in ["research", "build"] {
        h.conn.execute("INSERT INTO orbs (name,orb_id,state,step,size,repo,container_name,state_dir,portal_token,created_at,updated_at) VALUES (?1,?1,'Running','Started','small','fixture',?1,'unused','unused',0,0)", [orb]).unwrap();
    }
    let step = |id: &str, role: &str| {
        json!({"id":id,"role":role,"orb":id,"instruction":"Check the arithmetic","model":"scripted/acceptance","max_usd":0.25,
        "verify":"bun test","proof":{"criteria":[{"id":"arithmetic","description":"Arithmetic checks pass","command":"bun test"}]}})
    };
    let mut plan = json!({"objective":"Ship arithmetic","acceptance":"Checks pass in both isolated workspaces","max_usd":0.5,"deadline_secs":300,
        "steps":[step("research","researcher"),step("build","builder")]});
    plan["steps"][1]["depends_on"] = json!(["research"]);
    let original = plan.clone();
    for change in [
        "budget",
        "zero_tokens",
        "negative_tokens",
        "cycle",
        "orb",
        "proof",
        "role",
        "engine",
        "review_model",
        "duplicate_dependency",
        "empty_acceptance",
        "too_many",
        "zero_parallel",
        "excess_parallel",
        "integration_without_dependency",
        "integration_read_only",
    ] {
        let mut bad = original.clone();
        match change {
            "budget" => bad["steps"][1]["max_usd"] = json!(0.3),
            "zero_tokens" => bad["steps"][1]["max_tokens"] = json!(0),
            "negative_tokens" => bad["steps"][1]["max_tokens"] = json!(-1),
            "cycle" => bad["steps"][0]["depends_on"] = json!(["build"]),
            "orb" => bad["steps"][1]["orb"] = json!("research"),
            "proof" => bad["steps"][1]["proof"]["criteria"] = json!([]),
            "role" => bad["steps"][0]["role"] = json!("god-mode"),
            "engine" => bad["steps"][1]["engine"] = json!("claude-code"),
            "review_model" => {
                bad["steps"][0]["role"] = json!("builder");
                bad["steps"][1]["role"] = json!("reviewer");
            }
            "duplicate_dependency" => {
                bad["steps"][1]["depends_on"] = json!(["research", "research"])
            }
            "empty_acceptance" => bad["acceptance"] = json!(" "),
            "too_many" => bad["steps"] = json!(vec![step("research", "researcher"); 9]),
            "zero_parallel" => bad["max_parallel"] = json!(0),
            "excess_parallel" => bad["max_parallel"] = json!(3),
            "integration_without_dependency" => {
                bad["steps"][1]["depends_on"] = json!([]);
                bad["steps"][1]["integrate_dependencies"] = json!(true);
            }
            "integration_read_only" => {
                bad["steps"][1]["role"] = json!("researcher");
                bad["steps"][1]["integrate_dependencies"] = json!(true);
            }
            _ => unreachable!(),
        }
        assert!(
            goals::create(&h, "refused", &bad.to_string()).is_err(),
            "accepted {change}"
        );
    }
    assert!(
        goals::create(&h, "goal", &original.to_string()).is_err(),
        "cannot adopt existing runs under a fresh budget"
    );
    goals::create(&h, "durable-goal", &original.to_string()).unwrap();
    goals::create(&h, "durable-goal", &original.to_string()).unwrap();
    // Upgrade fixture: older stored plans lack the new defaulted fields.
    let encoded: String = h
        .conn
        .query_row("SELECT spec FROM goals WHERE id='durable-goal'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut legacy: Value = serde_json::from_str(&encoded).unwrap();
    legacy.as_object_mut().unwrap().remove("max_parallel");
    for step in legacy["steps"].as_array_mut().unwrap() {
        step.as_object_mut()
            .unwrap()
            .remove("integrate_dependencies");
        step.as_object_mut().unwrap().remove("share_report");
        step.as_object_mut().unwrap().remove("max_tokens");
    }
    let encoded = legacy.to_string();
    let digest = orbd::util::sha256_hex(encoded.as_bytes());
    h.conn
        .execute(
            "UPDATE goals SET spec=?1,spec_sha256=?2 WHERE id='durable-goal'",
            rusqlite::params![encoded, digest],
        )
        .unwrap();
    goals::create(&h, "durable-goal", &original.to_string()).unwrap();
    assert_eq!(
        h.conn
            .query_row(
                "SELECT spec_sha256 FROM goals WHERE id='durable-goal'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        digest,
        "replaying a legacy plan must not rewrite its original identity"
    );
    assert_eq!(goals::list(&h.conn).unwrap().len(), 1);
    assert_eq!(goals::show(&h, "durable-goal").unwrap()["state"], "Draft");
    assert_eq!(
        goals::show(&h, "durable-goal").unwrap()["max_parallel"],
        1,
        "old plans remain sequential by default"
    );
    assert_eq!(
        goals::show(&h, "durable-goal").unwrap()["steps"][0]["share_report"],
        false,
        "old plans do not share reports by default"
    );
    assert_eq!(
        h.conn
            .query_row("SELECT count(*) FROM agent_runs", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2,
        "storing a plan must not start an agent"
    );
    plan["objective"] = json!("A different instruction");
    assert!(goals::create(&h, "durable-goal", &plan.to_string()).is_err());
    goals::control(&h.conn, "durable-goal", "start").unwrap();
    goals::control(&h.conn, "durable-goal", "pause").unwrap();
    let home = h.home.clone();
    drop(h);
    // A new connection, not an in-memory projection, retains the scheduling state.
    let h = orbd::host::Host::open(&home).unwrap();
    assert_eq!(goals::show(&h, "durable-goal").unwrap()["state"], "Paused");
    goals::control(&h.conn, "durable-goal", "start").unwrap();
    goals::control(&h.conn, "durable-goal", "cancel").unwrap();
    assert!(goals::control(&h.conn, "durable-goal", "start").is_err());
    assert_eq!(
        goals::show(&h, "durable-goal").unwrap()["progress"],
        json!({"completed":0,"total":2})
    );
    goals::create(&h, "expired", &original.to_string()).unwrap();
    h.conn
        .execute("UPDATE goals SET deadline_at=0 WHERE id='expired'", [])
        .unwrap();
    assert!(goals::control(&h.conn, "expired", "start").is_err());
    let mut configured = original.clone();
    configured["steps"][1]["max_tokens"] = json!(1_000_000);
    goals::create(&h, "token-budget", &configured.to_string()).unwrap();
    let configured_view = goals::show(&h, "token-budget").unwrap();
    assert_eq!(
        configured_view["steps"][0]["max_tokens"], 50_000,
        "legacy limits must not silently expand"
    );
    assert_eq!(configured_view["steps"][1]["max_tokens"], 1_000_000);
    assert_eq!(
        configured_view["max_usd"], 0.5,
        "a larger token allowance does not increase spend authority"
    );
    configured["steps"][1]["max_tokens"] = json!(2_000_000);
    assert!(
        goals::create(&h, "token-budget", &configured.to_string()).is_err(),
        "token allocations are immutable too"
    );
    drop(h);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn goals_show_is_read_only_and_does_not_initialize_a_home() {
    let h = inspection_host();
    inspection_goal(&h);
    let output = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args([
            "host",
            "--home",
            h.home.to_str().unwrap(),
            "goal",
            "show",
            "stored-goal",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["state"],
        "Draft"
    );
    let missing = h.home.join("not-a-host");
    let output = Command::new(env!("CARGO_BIN_EXE_orbd"))
        .args([
            "host",
            "--home",
            missing.to_str().unwrap(),
            "goal",
            "show",
            "stored-goal",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        !missing.exists(),
        "goal inspection must not initialize or migrate a host"
    );
    let home = h.home.clone();
    drop(h);
    std::fs::remove_dir_all(home).unwrap();
}
