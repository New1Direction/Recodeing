//! Instant Linux sandbox backed by `pithings/unkernel` running in a Node.js 24+ worker.
//!
//! Host project files are staged into an owner-only temporary copy with `.git`, `.env`, keys,
//! and sensitive paths excluded before mounting read/write inside the guest at `/work`.

use crate::{private_tempdir, redact_complete_output};
use ignore::WalkBuilder;
use recode_core::ToolOutput;
use recode_core::paths::{Dirs, sensitive_project_path};
use recode_core::sandbox::{MountMode, SandboxDistro, SandboxPreset};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Workspace staging mechanism used to isolate sandbox file modifications from the host repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StagingBackend {
    OverlayFs,
    Reflink,
    HardlinkOrCopy,
}

struct TrackedStage {
    id: u64,
    tempdir_path: PathBuf,
    mount_point: Option<PathBuf>,
    mount_slot: Option<usize>,
}

static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(1);
static STAGE_REGISTRY: OnceLock<Mutex<Vec<TrackedStage>>> = OnceLock::new();

fn stage_registry() -> &'static Mutex<Vec<TrackedStage>> {
    STAGE_REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

/// Tear down any currently registered staged workspaces (best-effort cleanup on shutdown).
pub fn cleanup_all_staged_workspaces() {
    let entries: Vec<TrackedStage> = {
        let mut guard = stage_registry().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    for entry in entries {
        if let Some(mp) = &entry.mount_point {
            let _ = recode_ffi::unmount_overlayfs(mp);
        }
        if let Some(slot) = entry.mount_slot {
            recode_ffi::unregister_staged_mount(slot);
        }
        let _ = std::fs::remove_dir_all(&entry.tempdir_path);
    }
}

/// RAII handle for a host-isolated staged workspace directory.
pub struct StagedWorkspace {
    backend: StagingBackend,
    files_staged: usize,
    work_path: PathBuf,
    mount_point: Option<PathBuf>,
    mount_slot: Option<usize>,
    registry_id: u64,
    tempdir: Option<tempfile::TempDir>,
}

impl StagedWorkspace {
    pub fn path(&self) -> &Path {
        &self.work_path
    }

    pub fn backend(&self) -> StagingBackend {
        self.backend
    }

    pub fn files_staged(&self) -> usize {
        self.files_staged
    }

    /// Unmount any overlayfs view and delete temporary staging storage immediately.
    pub fn teardown(&mut self) {
        {
            let mut guard = stage_registry().lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|entry| entry.id != self.registry_id);
        }
        if let Some(mp) = self.mount_point.take() {
            let _ = recode_ffi::unmount_overlayfs(&mp);
        }
        if let Some(slot) = self.mount_slot.take() {
            recode_ffi::unregister_staged_mount(slot);
        }
        if let Some(dir) = self.tempdir.take() {
            let _ = dir.close();
        }
    }
}

impl Drop for StagedWorkspace {
    fn drop(&mut self) {
        self.teardown();
    }
}

const MAX_STAGE_FILE_BYTES: u64 = 256 * 1024;
const MAX_STAGE_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_STAGE_FILES: usize = 5_000;
const MAX_CMD_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_CHARS: usize = 48 * 1024;
const WORKER_VERSION: &str = "recode-sandbox-worker-v1";

const WORKER_JS: &str = r#"import { createRequire } from "node:module";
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

/// Runtime metadata for a running sandbox instance.
#[derive(Clone, Debug, Serialize)]
pub struct SandboxInfo {
    pub preset_id: String,
    pub preset_name: String,
    pub distro: SandboxDistro,
    pub network: bool,
    pub boot_ms: u64,
    pub staged_files: usize,
    pub running: bool,
}

/// Output of one command executed inside the Linux sandbox.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxExecResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub duration_ms: u64,
}

#[derive(Debug, Deserialize)]
struct WorkerResponse {
    ok: bool,
    #[serde(default)]
    boot_ms: Option<u64>,
    #[serde(default)]
    stdout: Option<String>,
    #[serde(default)]
    stderr: Option<String>,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

struct WorkerProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    running: bool,
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        self.running = false;
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Handle to a running (or stopped) `unkernel` sandbox and its temporary workspace copy.
pub struct SandboxHandle {
    preset: SandboxPreset,
    boot_ms: u64,
    staged_files: usize,
    _staged: Option<StagedWorkspace>,
    worker: Mutex<WorkerProcess>,
}

fn parse_node_major(version_stdout: &str) -> Option<u32> {
    let trimmed = version_stdout.trim();
    let rest = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let major = rest.split('.').next()?;
    major.parse::<u32>().ok()
}

fn node_major_version(bin: &Path) -> Option<u32> {
    let out = Command::new(bin)
        .arg("-v")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    parse_node_major(&text)
}

fn path_candidates(binary: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            out.push(dir.join(binary));
        }
    }
    out
}

/// Locate any executable Node binary with version >= 24 (required by `unkernel`).
pub fn resolve_node24() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(override_bin) = std::env::var_os("RECODE_NODE_BIN")
        && !override_bin.is_empty()
    {
        candidates.push(PathBuf::from(override_bin));
    }
    candidates.extend(path_candidates("node"));
    candidates.push(PathBuf::from("/opt/homebrew/bin/node"));
    candidates.push(PathBuf::from("/usr/local/bin/node"));

    for candidate in candidates {
        if candidate.is_file()
            && let Some(major) = node_major_version(&candidate)
            && major >= 24
        {
            return Some(candidate);
        }
    }
    None
}

fn resolve_any_node() -> Option<PathBuf> {
    if let Some(node24) = resolve_node24() {
        return Some(node24);
    }
    path_candidates("node").into_iter().find(|p| p.is_file())
}

fn resolve_npm_for_node(node_bin: &Path) -> Option<PathBuf> {
    if let Some(dir) = node_bin.parent() {
        let sibling = dir.join("npm");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    path_candidates("npm").into_iter().find(|p| p.is_file())
}

/// Plain-English runtime readiness status for UI banners.
pub fn node_runtime_status() -> (bool, String) {
    if let Some(driver) = std::env::var_os("RECODE_SANDBOX_DRIVER")
        && Path::new(&driver).is_file()
    {
        return (true, "Custom sandbox driver configured.".into());
    }
    match resolve_node24() {
        Some(bin) => (true, format!("Ready (Node {})", bin.display())),
        None => (
            false,
            "Needs Node.js 24 or newer once to run the sandbox (macOS: `brew install node`)."
                .into(),
        ),
    }
}

/// Stage a safe copy of `root` using the fastest safe backend for the current OS.
pub fn stage_workspace(root: &Path) -> Result<StagedWorkspace, String> {
    stage_workspace_with_limits(
        root,
        MAX_STAGE_FILES,
        MAX_STAGE_FILE_BYTES,
        MAX_STAGE_TOTAL_BYTES,
    )
}

/// Stage a workspace with explicit file-count and byte limits (for testing and benchmarking).
pub fn stage_workspace_with_limits(
    root: &Path,
    max_files: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<StagedWorkspace, String> {
    #[cfg(target_os = "linux")]
    if let Ok(ws) = try_stage_overlayfs(root, max_files) {
        return Ok(ws);
    }
    stage_walk_copy(root, max_files, max_file_bytes, max_total_bytes)
}

fn register_staged_workspace(
    tempdir: tempfile::TempDir,
    work_path: PathBuf,
    mount_point: Option<PathBuf>,
    mount_slot: Option<usize>,
    backend: StagingBackend,
    files_staged: usize,
) -> StagedWorkspace {
    let registry_id = NEXT_STAGE_ID.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = stage_registry().lock().unwrap_or_else(|e| e.into_inner());
        guard.push(TrackedStage {
            id: registry_id,
            tempdir_path: tempdir.path().to_path_buf(),
            mount_point: mount_point.clone(),
            mount_slot,
        });
    }
    StagedWorkspace {
        backend,
        files_staged,
        work_path,
        mount_point,
        mount_slot,
        registry_id,
        tempdir: Some(tempdir),
    }
}

#[cfg(target_os = "linux")]
fn try_stage_overlayfs(root: &Path, max_files: usize) -> Result<StagedWorkspace, String> {
    let root = root
        .canonicalize()
        .map_err(|err| format!("Cannot resolve workspace root: {err}"))?;
    let tempdir = private_tempdir("recode-sandbox-work-", None)
        .map_err(|err| format!("Could not create overlay staging dir: {err}"))?;
    let upper = tempdir.path().join("upper");
    let work = tempdir.path().join("work");
    let merged = tempdir.path().join("merged");
    std::fs::create_dir_all(&upper)
        .and_then(|_| std::fs::create_dir_all(&work))
        .and_then(|_| std::fs::create_dir_all(&merged))
        .map_err(|err| format!("Could not initialize overlayfs dirs: {err}"))?;

    let slot = recode_ffi::register_staged_mount(&merged);
    if let Err(err) = recode_ffi::mount_overlayfs(&root, &upper, &work, &merged) {
        if let Some(s) = slot {
            recode_ffi::unregister_staged_mount(s);
        }
        return Err(format!("overlayfs mount failed: {err}"));
    }

    let cleanup_mount = || {
        let _ = recode_ffi::unmount_overlayfs(&merged);
        if let Some(s) = slot {
            recode_ffi::unregister_staged_mount(s);
        }
    };

    // Hide `.git` inside the overlay view (whiteout in `upper` without touching `root`).
    if root.join(".git").symlink_metadata().is_ok()
        && let Err(err) = remove_overlay_entry(&merged.join(".git"))
    {
        cleanup_mount();
        return Err(format!("Could not whiteout .git in overlay: {err}"));
    }

    let mut files_staged = 0usize;
    let mut builder = WalkBuilder::new(&root);
    builder
        .hidden(false)
        .git_ignore(true)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git");

    for item in builder.build() {
        let entry = match item {
            Ok(e) => e,
            Err(_) => continue,
        };
        let src_path = entry.path();
        if src_path == root {
            continue;
        }
        let Ok(rel) = src_path.strip_prefix(&root) else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(src_path) else {
            continue;
        };
        if sensitive_project_path(rel) || meta.file_type().is_symlink() {
            if let Err(err) = remove_overlay_entry(&merged.join(rel)) {
                cleanup_mount();
                return Err(format!("Could not mask protected entry in overlay: {err}"));
            }
            continue;
        }
        if meta.is_file() {
            files_staged = files_staged.saturating_add(1);
            if files_staged >= max_files {
                break;
            }
        }
    }

    Ok(register_staged_workspace(
        tempdir,
        merged.clone(),
        Some(merged),
        slot,
        StagingBackend::OverlayFs,
        files_staged,
    ))
}

#[cfg(target_os = "linux")]
fn remove_overlay_entry(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn stage_walk_copy(
    root: &Path,
    max_files: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<StagedWorkspace, String> {
    let staged = private_tempdir("recode-sandbox-work-", None)
        .map_err(|err| format!("Could not create sandbox workspace copy: {err}"))?;
    let mut files_copied = 0usize;
    let mut total_bytes = 0u64;
    let mut try_reflink = cfg!(target_os = "linux");
    let mut used_cow = false;

    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(true)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git");

    for item in builder.build() {
        let entry = match item {
            Ok(e) => e,
            Err(_) => continue,
        };
        let src_path = entry.path();
        if src_path == root {
            continue;
        }
        let Ok(rel) = src_path.strip_prefix(root) else {
            continue;
        };
        if sensitive_project_path(rel) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(src_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let dst_path = staged.path().join(rel);
        if meta.is_dir() {
            let _ = std::fs::create_dir_all(&dst_path);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        if len > max_file_bytes || total_bytes.saturating_add(len) > max_total_bytes {
            continue;
        }
        if files_copied >= max_files {
            break;
        }
        if let Some(parent) = dst_path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            continue;
        }
        let staged_ok = if try_reflink {
            match recode_ffi::reflink_file(src_path, &dst_path) {
                Ok(()) => {
                    used_cow = true;
                    true
                }
                Err(_) => {
                    try_reflink = false;
                    std::fs::copy(src_path, &dst_path).is_ok()
                }
            }
        } else if cfg!(target_os = "macos") {
            let ok = recode_ffi::clone_or_copy_file(src_path, &dst_path).is_ok();
            if ok {
                used_cow = true;
            }
            ok
        } else {
            std::fs::copy(src_path, &dst_path).is_ok()
        };
        if staged_ok {
            files_copied += 1;
            total_bytes = total_bytes.saturating_add(len);
        }
    }

    let backend = if used_cow {
        StagingBackend::Reflink
    } else {
        StagingBackend::HardlinkOrCopy
    };
    let work_path = staged.path().to_path_buf();
    Ok(register_staged_workspace(
        staged,
        work_path,
        None,
        None,
        backend,
        files_copied,
    ))
}

#[cfg(test)]
fn stage_safe_workspace_copy(root: &Path) -> Result<(StagedWorkspace, usize), String> {
    let ws = stage_workspace(root)?;
    let count = ws.files_staged();
    Ok((ws, count))
}

fn write_if_changed(path: &Path, contents: &str) -> Result<(), String> {
    if let Ok(existing) = std::fs::read_to_string(path)
        && existing == contents
    {
        return Ok(());
    }
    std::fs::write(path, contents)
        .map_err(|err| format!("Could not write {}: {err}", path.display()))
}

enum RuntimeTarget {
    DriverOverride {
        node_bin: PathBuf,
        script_path: PathBuf,
        runtime_dir: PathBuf,
        cache_dir: PathBuf,
    },
    UnkernelManaged {
        node_bin: PathBuf,
        script_path: PathBuf,
        runtime_dir: PathBuf,
        cache_dir: PathBuf,
    },
}

fn ensure_runtime_with_script(script_override: Option<&Path>) -> Result<RuntimeTarget, String> {
    let dirs = Dirs::from_env().ok();
    let runtime_dir = dirs
        .as_ref()
        .map(Dirs::sandbox_runtime_dir)
        .unwrap_or_else(|| std::env::temp_dir().join("recode-sandbox-runtime"));
    let cache_dir = dirs
        .as_ref()
        .map(Dirs::sandbox_images_dir)
        .unwrap_or_else(|| std::env::temp_dir().join("recode-sandbox-images"));

    let override_path = script_override
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("RECODE_SANDBOX_DRIVER").map(PathBuf::from));

    if let Some(script_path) = override_path {
        if !script_path.is_file() {
            return Err(format!(
                "Sandbox driver does not point to a file: {}",
                script_path.display()
            ));
        }
        let node_bin = resolve_any_node()
            .ok_or_else(|| "Node.js is required to run the sandbox driver.".to_string())?;
        return Ok(RuntimeTarget::DriverOverride {
            node_bin,
            script_path,
            runtime_dir,
            cache_dir,
        });
    }

    let node_bin = resolve_node24().ok_or_else(|| {
        "Instant Sandbox needs Node.js 24 or newer (macOS: `brew install node`).".to_string()
    })?;
    let npm_bin = resolve_npm_for_node(&node_bin)
        .ok_or_else(|| "Could not locate `npm` alongside Node.js 24+.".to_string())?;

    std::fs::create_dir_all(&runtime_dir)
        .map_err(|err| format!("Could not create sandbox runtime directory: {err}"))?;
    std::fs::create_dir_all(&cache_dir)
        .map_err(|err| format!("Could not create sandbox cache directory: {err}"))?;

    let pkg_json = runtime_dir.join("package.json");
    if !pkg_json.exists() {
        write_if_changed(
            &pkg_json,
            r#"{"name":"recode-sandbox-runtime","private":true,"type":"module","version":"0.0.1"}"#,
        )?;
    }

    let worker_script = runtime_dir.join(format!("{WORKER_VERSION}.mjs"));
    write_if_changed(&worker_script, WORKER_JS)?;

    let installed_pkg = runtime_dir
        .join("node_modules")
        .join("unkernel")
        .join("package.json");
    if !installed_pkg.exists() {
        static INSTALL_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = INSTALL_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .map_err(|_| "Sandbox setup lock interrupted.".to_string())?;

        if !installed_pkg.exists() {
            let mut cmd = Command::new(&npm_bin);
            cmd.args([
                "install",
                "--no-audit",
                "--no-fund",
                "--loglevel=error",
                "unkernel",
            ])
            .current_dir(&runtime_dir)
            .stdin(Stdio::null());

            if let Some(node_dir) = node_bin.parent() {
                let mut paths: Vec<PathBuf> = vec![node_dir.to_path_buf()];
                if let Some(existing) = std::env::var_os("PATH") {
                    paths.extend(std::env::split_paths(&existing));
                }
                if let Ok(joined) = std::env::join_paths(paths) {
                    cmd.env("PATH", joined);
                }
            }

            let out = cmd
                .output()
                .map_err(|err| format!("Failed to install sandbox engine (`unkernel`): {err}"))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return Err(format!(
                    "Could not set up the Linux sandbox engine (internet needed on first setup): {}",
                    stderr.trim()
                ));
            }
        }
    }

    Ok(RuntimeTarget::UnkernelManaged {
        node_bin,
        script_path: worker_script,
        runtime_dir,
        cache_dir,
    })
}

fn read_response_line(worker: &mut WorkerProcess) -> Result<WorkerResponse, String> {
    let mut line = String::new();
    match worker.stdout.read_line(&mut line) {
        Ok(0) => {
            worker.running = false;
            Err("Sandbox worker stopped unexpectedly.".into())
        }
        Ok(_) => serde_json::from_str::<WorkerResponse>(line.trim())
            .map_err(|err| format!("Unexpected response from sandbox worker: {err}")),
        Err(err) => {
            worker.running = false;
            Err(format!("Failed reading sandbox output: {err}"))
        }
    }
}

impl SandboxHandle {
    /// Start a fresh isolated Linux sandbox for `project_root` using `preset`.
    pub fn start(project_root: &Path, preset: &SandboxPreset) -> Result<Self, String> {
        Self::start_with_script(project_root, preset, None)
    }

    pub(crate) fn start_with_script(
        project_root: &Path,
        preset: &SandboxPreset,
        script_override: Option<&Path>,
    ) -> Result<Self, String> {
        let preset = preset.clone().validate_and_normalize()?;
        let runtime = ensure_runtime_with_script(script_override)?;
        let (node_bin, script_path, runtime_dir, cache_dir) = match runtime {
            RuntimeTarget::DriverOverride {
                node_bin,
                script_path,
                runtime_dir,
                cache_dir,
            }
            | RuntimeTarget::UnkernelManaged {
                node_bin,
                script_path,
                runtime_dir,
                cache_dir,
            } => (node_bin, script_path, runtime_dir, cache_dir),
        };

        let (staged_ws, staged_files) = match preset.mount {
            MountMode::Copy => {
                let ws = stage_workspace(project_root)?;
                let count = ws.files_staged();
                (Some(ws), count)
            }
            MountMode::None => (None, 0),
        };

        let mut cmd = Command::new(&node_bin);
        cmd.arg(&script_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if runtime_dir.exists() {
            cmd.current_dir(&runtime_dir);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Could not start sandbox runtime: {err}"))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Sandbox stdin pipe unavailable.".into());
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Sandbox stdout pipe unavailable.".into());
        };
        if let Some(mut stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            });
        }

        let mut worker = WorkerProcess {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            running: true,
        };

        let boot_req = json!({
            "op": "boot",
            "distro": preset.distro.as_str(),
            "mem_mb": preset.mem_mb,
            "network": preset.network,
            "mount_dir": staged_ws.as_ref().map(|d| d.path().display().to_string()),
            "runtime_dir": runtime_dir.display().to_string(),
            "cache_dir": cache_dir.display().to_string(),
            "setup_commands": preset.setup_commands,
        });
        writeln!(worker.stdin, "{boot_req}")
            .and_then(|_| worker.stdin.flush())
            .map_err(|err| format!("Failed sending boot command to sandbox: {err}"))?;

        let resp = read_response_line(&mut worker)?;
        if !resp.ok {
            let detail = resp.error.unwrap_or_else(|| "Sandbox boot failed.".into());
            return Err(detail);
        }

        Ok(Self {
            preset,
            boot_ms: resp.boot_ms.unwrap_or(0),
            staged_files,
            _staged: staged_ws,
            worker: Mutex::new(worker),
        })
    }

    /// Execute one shell command inside the running sandbox.
    pub fn exec(
        &self,
        command: &str,
        workdir: Option<&str>,
        timeout_ms: u64,
    ) -> Result<SandboxExecResult, String> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return Err("Command must not be empty.".into());
        }
        if trimmed.len() > MAX_CMD_BYTES {
            return Err(format!("Command exceeds {MAX_CMD_BYTES}-byte limit."));
        }

        let mut guard = self
            .worker
            .lock()
            .map_err(|_| "Sandbox worker lock poisoned.".to_string())?;
        if !guard.running {
            return Err("Sandbox has stopped. Start or reset it first.".into());
        }

        let id = guard.next_id;
        guard.next_id += 1;
        let req = json!({
            "op": "exec",
            "id": id,
            "command": command,
            "workdir": workdir.unwrap_or("/work"),
            "timeout_ms": timeout_ms.clamp(1000, 300_000),
        });
        writeln!(guard.stdin, "{req}")
            .and_then(|_| guard.stdin.flush())
            .map_err(|err| {
                guard.running = false;
                format!("Failed sending command to sandbox: {err}")
            })?;

        let resp = read_response_line(&mut guard)?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "Sandbox command failed.".into()));
        }

        Ok(SandboxExecResult {
            stdout: resp.stdout.unwrap_or_default(),
            stderr: resp.stderr.unwrap_or_default(),
            exit_code: resp.exit_code.unwrap_or(0),
            duration_ms: resp.duration_ms.unwrap_or(0),
        })
    }

    /// Stop the sandbox worker cleanly.
    pub fn stop(&self) {
        if let Ok(mut guard) = self.worker.lock()
            && guard.running
        {
            guard.running = false;
            let _ = writeln!(guard.stdin, r#"{{"op":"stop"}}"#);
            let _ = guard.stdin.flush();
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(250) {
                if let Ok(Some(_)) = guard.child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = guard.child.kill();
            let _ = guard.child.wait();
        }
    }

    /// Snapshot runtime metadata.
    pub fn info(&self) -> SandboxInfo {
        let running = self.worker.lock().is_ok_and(|g| g.running);
        SandboxInfo {
            preset_id: self.preset.id.clone(),
            preset_name: self.preset.name.clone(),
            distro: self.preset.distro,
            network: self.preset.network,
            boot_ms: self.boot_ms,
            staged_files: self.staged_files,
            running,
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PoolKey {
    root: PathBuf,
    preset_id: String,
    network: bool,
}

const SANDBOX_IDLE_TTL: Duration = Duration::from_secs(300);

struct PooledSandbox {
    handle: Arc<SandboxHandle>,
    last_used: Instant,
}

static SANDBOX_POOL: OnceLock<Mutex<BTreeMap<PoolKey, PooledSandbox>>> = OnceLock::new();

fn pool() -> &'static Mutex<BTreeMap<PoolKey, PooledSandbox>> {
    SANDBOX_POOL.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn evict_stale_pooled(guard: &mut BTreeMap<PoolKey, PooledSandbox>) {
    let now = Instant::now();
    let stale: Vec<PoolKey> = guard
        .iter()
        .filter(|(_, entry)| {
            now.saturating_duration_since(entry.last_used) >= SANDBOX_IDLE_TTL
                || !entry.handle.info().running
        })
        .map(|(k, _)| k.clone())
        .collect();
    for key in stale {
        if let Some(entry) = guard.remove(&key) {
            entry.handle.stop();
        }
    }
}

/// Stop every cached agent-session sandbox.
pub fn stop_pooled_sandboxes() {
    if let Ok(mut guard) = pool().lock() {
        for (_, entry) in guard.iter() {
            entry.handle.stop();
        }
        guard.clear();
    }
}

fn clip_redacted(text: &str) -> String {
    let redacted = redact_complete_output(text).unwrap_or_else(|_| "[output redacted]".into());
    if redacted.len() <= MAX_OUTPUT_CHARS {
        return redacted;
    }
    let mut end = MAX_OUTPUT_CHARS;
    while end > 0 && !redacted.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n...[output truncated]", &redacted[..end])
}

/// Added to a `vm_exec` result when the preset came with the project and asked for setup commands.
const VM_EXEC_HELD_BACK: &str = "this project sandbox preset's setup commands were not run: vm_exec never runs the setup commands of a preset that came with the project. The person can start that preset from the dashboard or the terminal UI once they trust its file.";

/// Execute `vm_exec` for the AI agent, reusing a warm sandbox for `(root, preset, network)`.
pub fn run_pooled_exec(
    root: &Path,
    command: &str,
    preset_id: Option<&str>,
    network: bool,
    timeout_ms: u64,
) -> ToolOutput {
    // This tool does not read the person's trust, so a project preset's setup commands never
    // run here (the call decides the network), and the result says so.
    let (mut preset, held_back) = match Dirs::from_env() {
        Ok(dirs) => {
            let set = recode_ext::sandboxes::discover(
                &dirs,
                Some(root),
                &recode_ext::sandboxes::no_trust,
            );
            let held_back = set
                .held_back(preset_id)
                .is_some_and(|held| held.setup_commands > 0);
            (set.resolve(preset_id), held_back)
        }
        Err(_) => (
            recode_core::sandbox::builtin_sandboxes()
                .into_iter()
                .find(|p| Some(p.id.as_str()) == preset_id)
                .unwrap_or_else(SandboxPreset::builtin_default),
            false,
        ),
    };
    preset.network = network;

    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let key = PoolKey {
        root: canonical_root.clone(),
        preset_id: preset.id.clone(),
        network,
    };

    let existing = pool().lock().ok().and_then(|mut guard| {
        evict_stale_pooled(&mut guard);
        guard.get_mut(&key).map(|entry| {
            entry.last_used = Instant::now();
            entry.handle.clone()
        })
    });

    let handle = match existing {
        Some(h) => h,
        None => match SandboxHandle::start(&canonical_root, &preset) {
            Ok(started) => {
                let arc = Arc::new(started);
                if let Ok(mut guard) = pool().lock() {
                    evict_stale_pooled(&mut guard);
                    if guard.len() >= 4
                        && let Some((_, old)) = guard.pop_first()
                    {
                        old.handle.stop();
                    }
                    guard.insert(
                        key.clone(),
                        PooledSandbox {
                            handle: arc.clone(),
                            last_used: Instant::now(),
                        },
                    );
                }
                arc
            }
            Err(err) => return ToolOutput::error(err),
        },
    };

    let res = match handle.exec(command, Some("/work"), timeout_ms) {
        Ok(r) => r,
        Err(err) => {
            if let Ok(mut guard) = pool().lock() {
                guard.remove(&key);
            }
            return ToolOutput::error(err);
        }
    };

    let stdout = clip_redacted(&res.stdout);
    let stderr = clip_redacted(&res.stderr);
    let mut body = format!(
        "sandbox={} distro={} exit_code={} duration_ms={}",
        preset.id,
        preset.distro.as_str(),
        res.exit_code,
        res.duration_ms
    );
    if !stdout.is_empty() {
        body.push_str("\n\nstdout:\n");
        body.push_str(&stdout);
    }
    if !stderr.is_empty() {
        body.push_str("\n\nstderr:\n");
        body.push_str(&stderr);
    }
    if held_back {
        body.push_str("\n\nnote: ");
        body.push_str(VM_EXEC_HELD_BACK);
    }
    if res.exit_code == 0 {
        ToolOutput::ok(body)
    } else {
        ToolOutput::error(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn parses_node_major_versions() {
        assert_eq!(parse_node_major("v26.10.0\n"), Some(26));
        assert_eq!(parse_node_major("v22.22.3"), Some(22));
        assert_eq!(parse_node_major("bad"), None);
    }

    #[test]
    fn staged_workspace_copy_skips_sensitive_files_and_symlinks() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(root.join("app.py"), "print('ok')\n").unwrap();
        fs::write(root.join(".env"), "SECRET=supersecret\n").unwrap();
        fs::create_dir_all(root.join(".ssh")).unwrap();
        fs::write(root.join(".ssh/id_rsa"), "PRIVATE").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "[core]").unwrap();

        let (staged, count) = stage_safe_workspace_copy(root).unwrap();
        assert_eq!(count, 1);
        assert!(staged.path().join("app.py").exists());
        assert_eq!(
            fs::read_to_string(staged.path().join("app.py")).unwrap(),
            "print('ok')\n"
        );
        // Modifying staged copy must not affect host original (APFS CoW isolation).
        fs::write(staged.path().join("app.py"), "print('changed')\n").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("app.py")).unwrap(),
            "print('ok')\n"
        );
        assert!(!staged.path().join(".env").exists());
        assert!(!staged.path().join(".ssh/id_rsa").exists());
        assert!(!staged.path().join(".git/config").exists());
    }

    #[test]
    fn mock_driver_boots_execs_and_stops_cleanly() {
        if resolve_any_node().is_none() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path().join("project");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("hello.txt"), "hi\n").unwrap();
        fs::write(proj.join(".env"), "SECRET=bad\n").unwrap();
        let driver = tmp.path().join("mock_driver.mjs");
        fs::write(
            &driver,
            r#"import readline from "node:readline";
import fs from "node:fs";
let mountDir = null;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  const req = JSON.parse(line);
  if (req.op === "boot") {
    mountDir = req.mount_dir;
    process.stdout.write(JSON.stringify({ ok: true, event: "ready", boot_ms: 4 }) + "\n");
  } else if (req.op === "exec") {
    const files = mountDir ? fs.readdirSync(mountDir).sort().join(",") : "";
    process.stdout.write(JSON.stringify({ ok: true, id: req.id, stdout: `cmd=${req.command} files=${files}`, stderr: "", exit_code: 0, duration_ms: 2 }) + "\n");
  } else if (req.op === "stop") {
    process.stdout.write(JSON.stringify({ ok: true, id: req.id, stopped: true }) + "\n");
    process.exit(0);
  }
});
"#,
        )
        .unwrap();

        let preset = SandboxPreset::builtin_default();
        let handle = SandboxHandle::start_with_script(&proj, &preset, Some(&driver)).unwrap();
        assert_eq!(handle.info().staged_files, 1);
        let out = handle.exec("ls -la", None, 5000).unwrap();
        assert_eq!(out.exit_code, 0);
        assert!(out.stdout.contains("files=hello.txt"));
        assert!(!out.stdout.contains(".env"));
        handle.stop();
        assert!(!handle.info().running);
    }

    #[test]
    fn staged_workspace_teardown_and_registry_cleanup_leave_no_temp_dirs() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        fs::write(root.join("keep.txt"), "hello").unwrap();
        let link_path = root.join("symlink.txt");
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("keep.txt"), &link_path).unwrap();

        let staged = stage_workspace(root).unwrap();
        let staged_path = staged.path().to_path_buf();
        assert!(staged_path.exists());
        assert!(staged_path.join("keep.txt").exists());
        #[cfg(unix)]
        assert!(!staged_path.join("symlink.txt").exists());

        #[cfg(target_os = "macos")]
        assert_eq!(staged.backend(), StagingBackend::Reflink);

        // Verify host isolation and RAII Drop cleanup.
        fs::write(staged_path.join("keep.txt"), "mutated-in-stage").unwrap();
        assert_eq!(fs::read_to_string(root.join("keep.txt")).unwrap(), "hello");
        drop(staged);
        assert!(
            !staged_path.exists(),
            "staged tempdir must be removed on drop"
        );

        // Verify global registry cleanup also tears down any remaining registered workspaces.
        let staged2 = stage_workspace(root).unwrap();
        let path2 = staged2.path().to_path_buf();
        cleanup_all_staged_workspaces();
        assert!(
            !path2.exists(),
            "cleanup_all_staged_workspaces must remove tempdirs"
        );
        drop(staged2);
    }

    #[test]
    #[cfg(not(target_os = "linux"))]
    fn non_linux_overlay_and_reflink_primitives_fail_cleanly_as_unsupported() {
        let tmp = TempDir::new().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::write(&a, "x").unwrap();
        let err = recode_ffi::reflink_file(&a, &b).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        let merr = recode_ffi::mount_overlayfs(tmp.path(), tmp.path(), tmp.path(), &b).unwrap_err();
        assert_eq!(merr.kind(), std::io::ErrorKind::Unsupported);
        let uerr = recode_ffi::unmount_overlayfs(&b).unwrap_err();
        assert_eq!(uerr.kind(), std::io::ErrorKind::Unsupported);
    }

    #[test]
    fn worker_js_handles_stdin_close_and_signals() {
        assert!(WORKER_JS.contains(r#"rl.on("close""#));
        assert!(WORKER_JS.contains(r#"process.stdin.on("end""#));
        assert!(WORKER_JS.contains("SIGTERM"));
        assert!(WORKER_JS.contains("SIGINT"));
    }

    #[test]
    #[cfg(unix)]
    fn dropping_worker_process_terminates_child() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let worker = WorkerProcess {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            running: true,
        };
        drop(worker);

        let alive = Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(
            !alive,
            "worker child pid {pid} should be terminated on Drop"
        );
    }
}
