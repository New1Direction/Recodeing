//! The Node process that holds the sandbox: what it is told, what it answers, and its end.

use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the worker may take to end after it was told to.
const TO_STOP: Duration = Duration::from_millis(250);
const LOOK_AGAIN: Duration = Duration::from_millis(25);

pub(super) const WORKER_JS: &str = r#"import { createRequire } from "node:module";
import readline from "node:readline";
import path from "node:path";

let vm = null;
let shuttingDown = false;

function respond(obj) {
  process.stdout.write(JSON.stringify(obj) + "\n");
}

async function shutdown(code = 0) {
  if (shuttingDown) return;
  shuttingDown = true;
  const forceTimer = setTimeout(() => process.exit(code), 1500);
  forceTimer.unref();
  try {
    if (vm && typeof vm.stop === "function") {
      await vm.stop();
    }
  } catch {
    // Best-effort cleanup during exit.
  }
  vm = null;
  process.exit(code);
}

function cap(str, limit = 65536) {
  if (typeof str !== "string") return "";
  return str.length > limit ? str.slice(0, limit) + "\n...[output clipped]" : str;
}

async function handleBoot(req) {
  const start = Date.now();
  if (req.cache_dir) {
    process.env.UNKERNEL_CACHE_DIR = req.cache_dir;
  }
  const runtimeDir = req.runtime_dir || process.cwd();
  const reqPkg = path.join(runtimeDir, "package.json");
  const require = createRequire(reqPkg);
  const pkgPath = require.resolve("unkernel");
  const sdk = await import(pkgPath);

  const distroName = req.distro === "debian" ? "debian" : req.distro === "none" ? null : "alpine";
  const opts = {
    log: () => {},
  };
  if (distroName) {
    opts.distro = await sdk.fetchDistro(distroName);
  }
  if (typeof req.mem_mb === "number" && req.mem_mb >= 48) {
    opts.memoryMiB = req.mem_mb;
  }
  if (req.network === true && typeof sdk.directBackend === "function") {
    opts.net = sdk.directBackend();
  }
  if (req.mount_dir && typeof sdk.nodeFs === "function") {
    opts.mounts = { "/work": sdk.nodeFs(req.mount_dir) };
  }

  vm = await sdk.createKernel(opts);
  if (Array.isArray(req.setup_commands)) {
    for (const cmd of req.setup_commands) {
      if (typeof cmd === "string" && cmd.trim().length > 0) {
        const res = await vm.exec("/bin/sh", ["-c", cmd], { cwd: req.mount_dir ? "/work" : "/" });
        if ((res?.exitCode ?? 0) !== 0) {
          throw new Error(`Setup step failed (${cmd}): ${cap(res?.stderr || res?.stdout, 512)}`);
        }
      }
    }
  }
  respond({
    ok: true,
    event: "ready",
    boot_ms: Date.now() - start,
    distro: req.distro || "alpine",
  });
}

async function handleExec(req) {
  if (!vm) {
    respond({ ok: false, id: req.id, error: "Sandbox is not running." });
    return;
  }
  const start = Date.now();
  const timeoutMs = Math.max(1000, Math.min(300000, Number(req.timeout_ms) || 60000));
  const cwd = typeof req.workdir === "string" && req.workdir.length > 0 ? req.workdir : "/work";

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await vm.exec("/bin/sh", ["-c", String(req.command || "")], {
      cwd,
      signal: controller.signal,
    });
    respond({
      ok: true,
      id: req.id,
      stdout: cap(res?.stdout || ""),
      stderr: cap(res?.stderr || ""),
      exit_code: typeof res?.exitCode === "number" ? res.exitCode : 0,
      duration_ms: Date.now() - start,
    });
  } catch (err) {
    const timedOut = controller.signal.aborted;
    respond({
      ok: false,
      id: req.id,
      error: timedOut
        ? `Command timed out after ${Math.round(timeoutMs / 1000)}s.`
        : String(err?.message || err),
    });
  } finally {
    clearTimeout(timer);
  }
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let req;
  try {
    req = JSON.parse(trimmed);
  } catch {
    respond({ ok: false, error: "Invalid request JSON." });
    return;
  }
  try {
    if (req.op === "boot") {
      await handleBoot(req);
    } else if (req.op === "exec") {
      await handleExec(req);
    } else if (req.op === "stop") {
      if (vm && typeof vm.stop === "function") {
        await vm.stop();
      }
      vm = null;
      respond({ ok: true, id: req.id, stopped: true });
      void shutdown(0);
    } else {
      respond({ ok: false, id: req.id, error: `Unknown op: ${req.op}` });
    }
  } catch (err) {
    respond({ ok: false, id: req.id, error: String(err?.message || err) });
  }
});

rl.on("close", () => {
  void shutdown(0);
});
process.stdin.on("end", () => {
  void shutdown(0);
});
process.on("SIGTERM", () => {
  void shutdown(0);
});
process.on("SIGINT", () => {
  void shutdown(0);
});
"#;

#[derive(Debug, Deserialize)]
pub(super) struct WorkerResponse {
    pub(super) ok: bool,
    #[serde(default)]
    pub(super) boot_ms: Option<u64>,
    #[serde(default)]
    pub(super) stdout: Option<String>,
    #[serde(default)]
    pub(super) stderr: Option<String>,
    #[serde(default)]
    pub(super) exit_code: Option<i32>,
    #[serde(default)]
    pub(super) duration_ms: Option<u64>,
    #[serde(default)]
    pub(super) error: Option<String>,
}

/// Whether the worker goes on. Apart from its pipes, because a command holds those for as long as it runs.
#[derive(Clone)]
pub(super) struct Life {
    child: Arc<Mutex<Child>>,
    is_running: Arc<AtomicBool>,
}

impl Life {
    pub(super) fn is_running(&self) -> bool {
        self.is_running.load(Ordering::SeqCst)
    }

    /// Notes that it has ended or is to end. Answers whether it was running until now.
    pub(super) fn is_over(&self) -> bool {
        self.is_running.swap(false, Ordering::SeqCst)
    }

    /// Whether it ends by itself within [`TO_STOP`].
    pub(super) fn has_ended_soon(&self) -> bool {
        let until = Instant::now() + TO_STOP;
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child().try_wait() {
                return true;
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        false
    }

    pub(super) fn kill(&self) {
        self.is_over();
        let mut child = self.child();
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn child(&self) -> std::sync::MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The worker's pipes. It ends with them.
pub(super) struct WorkerProcess {
    life: Life,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl WorkerProcess {
    /// Takes `child` with its pipes. A child without them is ended.
    pub(super) fn of(mut child: Child) -> Result<WorkerProcess, String> {
        let pipes = (child.stdin.take(), child.stdout.take());
        let life = Life {
            child: Arc::new(Mutex::new(child)),
            is_running: Arc::new(AtomicBool::new(true)),
        };
        let (Some(stdin), Some(stdout)) = pipes else {
            life.kill();
            return Err("Sandbox pipes unavailable.".into());
        };
        Ok(WorkerProcess {
            life,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
    }

    pub(super) fn life(&self) -> Life {
        self.life.clone()
    }

    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub(super) fn tell(&mut self, request: &Value) -> std::io::Result<()> {
        writeln!(self.stdin, "{request}")?;
        self.stdin.flush()
    }

    pub(super) fn answer(&mut self) -> Result<WorkerResponse, String> {
        let mut line = String::new();
        match self.stdout.read_line(&mut line) {
            // Whoever stopped it noted that first.
            Ok(0) if !self.life.is_over() => Err("The sandbox was stopped.".into()),
            Ok(0) => Err("Sandbox worker stopped unexpectedly.".into()),
            Ok(_) => serde_json::from_str::<WorkerResponse>(line.trim())
                .map_err(|err| format!("Unexpected response from sandbox worker: {err}")),
            Err(err) => {
                self.life.is_over();
                Err(format!("Failed reading sandbox output: {err}"))
            }
        }
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.life.kill();
    }
}
