//! End-to-end harness: real binary, real SQLite, real Docker, real processes.
#![allow(dead_code)]
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

static SERIAL: Mutex<()> = Mutex::new(());

/// E2E tests share one Docker daemon and two CPUs; run them one at a time.
pub fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn require_docker() {
    let ok = Command::new("docker").arg("info").output().map(|o| o.status.success()).unwrap_or(false);
    assert!(ok, "E2E tests need a reachable Docker daemon (see README: start dockerd)");
}

pub struct Orb {
    pub dir: PathBuf,
    pub orb: PathBuf,
    pub project: PathBuf,
    pub id: String,
    pub env: Vec<(String, String)>,
    ups: usize,
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_orbd")
}

fn rand_id() -> String {
    let mut b = [0u8; 4];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").unwrap(), &mut b).unwrap();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Orb {
    /// Copies the fixture project into a fresh git repo. `tweak` may edit it before commit.
    pub fn new(name: &str, tweak: impl FnOnce(&Path)) -> Orb {
        require_docker();
        let id = format!("{name}-{}", rand_id());
        let dir = std::env::temp_dir().join(format!("orbd-e2e-{id}"));
        let project = dir.join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project");
        assert!(Command::new("cp").arg("-a").arg(&fixture).arg(&project).status().unwrap().success());
        tweak(&project);
        for args in [
            vec!["init", "-q"],
            vec!["add", "-A"],
            vec!["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "fixture"],
        ] {
            assert!(Command::new("git").arg("-C").arg(&project).args(&args).status().unwrap().success());
        }
        let boot_file = dir.join("boot_id");
        std::fs::write(&boot_file, "boot-A").unwrap();
        Orb {
            orb: dir.join("orb"),
            project,
            dir,
            id,
            env: vec![("ORBD_BOOT_ID_FILE".into(), boot_file.to_string_lossy().into())],
            ups: 0,
        }
    }

    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(bin());
        c.arg("--orb").arg(&self.orb).args(args);
        for (k, v) in &self.env {
            c.env(k, v);
        }
        c
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(o.status.success(), "orbd {args:?} failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    pub fn create(&self) -> String {
        self.ok(&["create", "--project", self.project.to_str().unwrap(), "--id", &self.id])
    }

    /// Starts `orbd up` in the background with extra env; stderr goes to a log file.
    pub fn up_with(&mut self, extra: &[(&str, &str)]) -> Sup {
        self.ups += 1;
        let log = self.dir.join(format!("up-{}.log", self.ups));
        let f = std::fs::File::create(&log).unwrap();
        let mut c = self.cmd(&["up", "--drain-ms", "15000"]);
        for (k, v) in extra {
            c.env(k, v);
        }
        let child = c.stdout(Stdio::null()).stderr(f).spawn().unwrap();
        Sup { child, log }
    }

    pub fn up(&mut self) -> Sup {
        self.up_with(&[])
    }

    pub fn status(&self) -> Value {
        serde_json::from_str(&self.ok(&["status", "--json"])).unwrap()
    }

    pub fn submit(&self, payload: &str, timeout_ms: i64) -> i64 {
        self.ok(&["submit", payload, "--timeout-ms", &timeout_ms.to_string()]).trim().parse().unwrap()
    }

    pub fn task(&self, id: i64) -> Value {
        self.status()["tasks"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap().clone()
    }

    pub fn wait_task(&self, id: i64, states: &[&str], secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            let t = self.task(id);
            if states.contains(&t["state"].as_str().unwrap()) {
                return t;
            }
            assert!(Instant::now() < until, "task {id} stuck in {} (wanted {states:?})\n{}", t["state"], self.diag());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn wait_for(&self, what: &str, secs: u64, mut f: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(secs);
        while !f() {
            assert!(Instant::now() < until, "timed out waiting for {what}\n{}", self.diag());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn wait_active(&self, epoch: i64) {
        self.wait_for(&format!("activation epoch {epoch}"), 60, || {
            let s = self.status();
            s["orb"]["activation_state"] == "Active" && s["orb"]["activation_epoch"] == epoch && s["supervisor_running"] == true
        });
    }

    /// Lines in the worker's execution ledger for a task (one per started execution).
    pub fn executions(&self, task: i64) -> usize {
        std::fs::read_to_string(self.orb.join("spool/ledger/executions.log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.split_whitespace().next() == Some(&task.to_string()))
            .count()
    }

    pub fn containers(&self) -> Vec<String> {
        let o = Command::new("docker")
            .args(["ps", "-aq", "--no-trunc", "--filter", &format!("label=orbd.orb={}", self.id)])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect()
    }

    pub fn container_running(&self, id: &str) -> bool {
        let o = Command::new("docker").args(["inspect", "-f", "{{.State.Running}}", id]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim() == "true"
    }

    pub fn lines(&self, rel: &str) -> Vec<String> {
        std::fs::read_to_string(self.project.join(rel)).unwrap_or_default().lines().map(str::to_string).collect()
    }

    pub fn hook_runs(&self, kind: &str) -> Vec<Value> {
        self.status()["hook_runs"].as_array().unwrap().iter().filter(|h| h["kind"] == kind).cloned().collect()
    }

    pub fn service(&self, name: &str) -> Value {
        self.status()["services"].as_array().unwrap().iter().find(|s| s["name"] == name).cloned().unwrap_or(Value::Null)
    }

    pub fn http(&self, port: i64, path: &str) -> Option<String> {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port as u16)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        s.write_all(format!("GET {path} HTTP/1.0\r\nHost: x\r\n\r\n").as_bytes()).ok()?;
        let mut out = String::new();
        s.read_to_string(&mut out).ok()?;
        Some(out)
    }

    pub fn diag(&self) -> String {
        let mut s = String::new();
        if let Ok(o) = self.cmd(&["status"]).output() {
            s += &String::from_utf8_lossy(&o.stdout);
        }
        for i in 1..=self.ups {
            s += &format!("--- up-{i}.log\n{}", std::fs::read_to_string(self.dir.join(format!("up-{i}.log"))).unwrap_or_default());
        }
        s += &format!("--- worker.log\n{}", std::fs::read_to_string(self.orb.join("spool/worker/worker.log")).unwrap_or_default());
        s
    }

    pub fn set_boot_id(&self, v: &str) {
        std::fs::write(self.dir.join("boot_id"), v).unwrap();
    }
}

impl Drop for Orb {
    fn drop(&mut self) {
        // Kill any supervisor for this orb, the service process groups, and the containers.
        let _ = Command::new("pkill").args(["-KILL", "-f", &format!("orbd --orb {}", self.orb.display())]).status();
        if let Ok(o) = self.cmd(&["status", "--json"]).output() {
            if let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) {
                for s in v["services"].as_array().cloned().unwrap_or_default() {
                    if let Some(pid) = s["pid"].as_i64() {
                        unsafe { libc_kill(-(pid as i32), 9) };
                    }
                }
            }
        }
        for c in self.containers() {
            let _ = Command::new("docker").args(["rm", "-f", &c]).output();
        }
        if std::env::var("ORBD_KEEP_E2E").is_err() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

unsafe extern "C" {
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

pub struct Sup {
    pub child: Child,
    pub log: PathBuf,
}

impl Sup {
    pub fn sigkill(&mut self) {
        let _ = self.child.kill(); // SIGKILL
        let _ = self.child.wait();
    }

    /// Waits for the supervisor to exit on its own; returns (success, log).
    pub fn wait_exit(&mut self, secs: u64) -> (bool, String) {
        let until = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                return (st.success(), self.log_text());
            }
            assert!(Instant::now() < until, "supervisor did not exit:\n{}", self.log_text());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Sup {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub fn pid_alive(pid: i64) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    !stat.is_empty() && !stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z')
}

pub fn sha256(path: &Path) -> String {
    let o = Command::new("sha256sum").arg(path).output().unwrap();
    String::from_utf8_lossy(&o.stdout).split_whitespace().next().unwrap_or("").to_string()
}

pub fn write_payload(name: &str, content: &str, sleep_ms: u64) -> String {
    serde_json::json!({"steps": [
        {"op": "sleep", "ms": sleep_ms},
        {"op": "write", "name": name, "content": content},
    ]})
    .to_string()
}

/// Appends a row to the failure matrix evidence file.
pub fn matrix(row: &str) {
    use std::io::Write;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/failure-matrix.log");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    writeln!(f, "{row}").unwrap();
}

/// PIDs whose argv is exactly `argv` (no substring matching: a shell whose
/// command text merely mentions the command must not count).
pub fn pids_with_argv(argv: &[&str]) -> Vec<i32> {
    let want: Vec<u8> = argv.iter().flat_map(|a| a.bytes().chain(std::iter::once(0))).collect();
    std::fs::read_dir("/proc").unwrap().flatten().filter_map(|e| {
        let pid: i32 = e.file_name().to_string_lossy().parse().ok()?;
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        (cmd == want).then_some(pid)
    }).collect()
}

/// Like `pids_with_argv`, restricted to processes whose working directory is `cwd`
/// (other orbs, e.g. sandboxed ones, run the same command elsewhere).
pub fn pids_with_argv_in(argv: &[&str], cwd: &Path) -> Vec<i32> {
    let want = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    pids_with_argv(argv)
        .into_iter()
        .filter(|pid| std::fs::read_link(format!("/proc/{pid}/cwd")).map(|c| c == want).unwrap_or(false))
        .collect()
}
