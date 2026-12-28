//! Instant Linux sandbox backed by `pithings/unkernel` running in a Node.js 24+ worker.
//!
//! Host project files are staged into an owner-only temporary copy with `.git`, `.env`, keys,
//! and sensitive paths excluded before mounting read/write inside the guest at `/work`.

mod engine;
mod staging;
mod worker;

use crate::redact_complete_output;
use recode_core::ToolOutput;
use recode_core::paths::Dirs;
use recode_core::sandbox::{MountMode, SandboxDistro, SandboxPreset};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub use staging::{
    StagedWorkspace, StagingBackend, cleanup_all_staged_workspaces, stage_workspace,
    stage_workspace_with_limits,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use worker::{Life, WORKER_JS, WorkerProcess};

const MAX_CMD_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_CHARS: usize = 48 * 1024;
const WORKER_VERSION: &str = "recode-sandbox-worker-v1";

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

/// Handle to a running (or stopped) `unkernel` sandbox and its temporary workspace copy.
pub struct SandboxHandle {
    preset: SandboxPreset,
    boot_ms: u64,
    staged_files: usize,
    _staged: Option<StagedWorkspace>,
    _worker_tmp: tempfile::TempDir,
    worker: Mutex<WorkerProcess>,
    life: Life,
}

fn parse_node_major(version_stdout: &str) -> Option<u32> {
    let trimmed = version_stdout.trim();
    let rest = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let major = rest.split('.').next()?;
    major.parse::<u32>().ok()
}

fn node_major_version(bin: &Path) -> Option<u32> {
    let probe_tmp = crate::work_folder("recode-sandbox-probe-").ok();
    let mut cmd = Command::new(bin);
    cmd.arg("-v")
        .env("NODE_DISABLE_COMPILE_CACHE", "1")
        .env_remove("NODE_COMPILE_CACHE")
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = &probe_tmp {
        cmd.env("TMPDIR", dir.path());
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    parse_node_major(&text)
}

fn path_candidates(binary: &str, project: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join(binary);
            if crate::installed::is_out_of_reach_of_sandbox(&candidate, project) {
                out.push(candidate);
            }
        }
    }
    out
}

/// Locate any executable Node binary with version >= 24 (required by `unkernel`).
pub fn resolve_node24() -> Option<PathBuf> {
    resolve_node24_for(None).map(|(bin, _)| bin)
}

fn resolve_node24_for(project: Option<&Path>) -> Option<(PathBuf, bool)> {
    let mut candidates = Vec::new();
    if let Some(override_bin) = std::env::var_os("RECODE_NODE_BIN")
        && !override_bin.is_empty()
    {
        candidates.push((PathBuf::from(override_bin), true));
    }
    candidates.extend(
        path_candidates("node", project)
            .into_iter()
            .map(|p| (p, false)),
    );
    candidates.push((PathBuf::from("/opt/homebrew/bin/node"), false));
    candidates.push((PathBuf::from("/usr/local/bin/node"), false));

    for (candidate, explicit) in candidates {
        if candidate.is_file()
            && let Some(major) = node_major_version(&candidate)
            && major >= 24
        {
            return Some((candidate, explicit));
        }
    }
    None
}

#[cfg(test)]
fn resolve_any_node() -> Option<PathBuf> {
    resolve_any_node_for(None)
}

fn resolve_any_node_for(project: Option<&Path>) -> Option<PathBuf> {
    if let Some((node24, _)) = resolve_node24_for(project) {
        return Some(node24);
    }
    path_candidates("node", project)
        .into_iter()
        .find(|p| p.is_file())
}

fn resolve_npm_for_node(
    node_bin: &Path,
    explicit_node: bool,
    project: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = node_bin.parent() {
        let sibling = dir.join("npm");
        if sibling.is_file()
            && (explicit_node || crate::installed::is_out_of_reach_of_sandbox(&sibling, project))
        {
            return Some(sibling);
        }
    }
    path_candidates("npm", project)
        .into_iter()
        .find(|p| p.is_file())
}

/// Plain-English runtime readiness status for UI banners.
pub fn node_runtime_status() -> (bool, String) {
    node_runtime_status_for(None)
}

/// Plain-English runtime readiness status, filtering `PATH` against `project` as well as temp folders.
pub fn node_runtime_status_for(project: Option<&Path>) -> (bool, String) {
    if let Some(driver) = std::env::var_os("RECODE_SANDBOX_DRIVER")
        && Path::new(&driver).is_file()
    {
        return (true, "Custom sandbox driver configured.".into());
    }
    match resolve_node24_for(project) {
        Some((bin, _)) => (true, format!("Ready (Node {})", bin.display())),
        None => (
            false,
            "Needs Node.js 24 or newer once to run the sandbox (macOS: `brew install node`)."
                .into(),
        ),
    }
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

struct RuntimeInfo {
    node_bin: PathBuf,
    script_path: PathBuf,
    runtime_dir: PathBuf,
    cache_dir: PathBuf,
    work_dir: PathBuf,
}

fn ensure_runtime_with_script(
    project_root: &Path,
    script_override: Option<&Path>,
) -> Result<RuntimeInfo, String> {
    let dirs = Dirs::from_env().map_err(|err| {
        format!("Could not determine Recodeing data directory for sandbox runtime: {err}")
    })?;
    let runtime_dir = dirs.sandbox_runtime_dir();
    let cache_dir = dirs.sandbox_images_dir();
    let work_dir = dirs.work_dir();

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
        let node_bin = resolve_any_node_for(Some(project_root))
            .ok_or_else(|| "Node.js is required to run the sandbox driver.".to_string())?;
        return Ok(RuntimeInfo {
            node_bin,
            script_path,
            runtime_dir,
            cache_dir,
            work_dir,
        });
    }

    let (node_bin, explicit_node) = resolve_node24_for(Some(project_root)).ok_or_else(|| {
        "Instant Sandbox needs Node.js 24 or newer (macOS: `brew install node`).".to_string()
    })?;
    let npm_bin = resolve_npm_for_node(&node_bin, explicit_node, Some(project_root))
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

    engine::ensure_installed(
        &npm_bin,
        &node_bin,
        &runtime_dir,
        &work_dir,
        Some(project_root),
    )?;

    Ok(RuntimeInfo {
        node_bin,
        script_path: worker_script,
        runtime_dir,
        cache_dir,
        work_dir,
    })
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
        let root_held = crate::HeldFolder::open(project_root)?;
        Self::start_held(&root_held, preset, script_override)
    }

    fn start_held(
        root_held: &crate::HeldFolder,
        preset: &SandboxPreset,
        script_override: Option<&Path>,
    ) -> Result<Self, String> {
        let preset = preset.clone().validate_and_normalize()?;
        let runtime = ensure_runtime_with_script(root_held.path(), script_override)?;
        let RuntimeInfo {
            node_bin,
            script_path,
            runtime_dir,
            cache_dir,
            work_dir,
        } = runtime;

        let worker_tmp = recode_gate::work_folder(&work_dir, "recode-sandbox-tmp-")
            .map_err(|err| format!("Could not create sandbox temp directory: {err}"))?;

        let (staged_ws, staged_files) = match preset.mount {
            MountMode::Copy => {
                let ws = staging::stage_held_workspace(
                    root_held,
                    staging::MAX_STAGE_FILES,
                    staging::MAX_STAGE_FILE_BYTES,
                    staging::MAX_STAGE_TOTAL_BYTES,
                )
                .map_err(|err| err.to_string())?;
                let count = ws.files_staged();
                (Some(ws), count)
            }
            MountMode::None => (None, 0),
        };

        let mut cmd = Command::new(&node_bin);
        cmd.arg(&script_path)
            .env("TMPDIR", worker_tmp.path())
            .env("NODE_DISABLE_COMPILE_CACHE", "1")
            .env_remove("NODE_COMPILE_CACHE")
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if runtime_dir.exists() {
            cmd.current_dir(&runtime_dir);
        } else {
            cmd.current_dir(worker_tmp.path());
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Could not start sandbox runtime: {err}"))?;
        if let Some(mut stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            });
        }

        let mut worker = WorkerProcess::of(child)?;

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
        worker
            .tell(&boot_req)
            .map_err(|err| format!("Failed sending boot command to sandbox: {err}"))?;

        let resp = worker.answer()?;
        if !resp.ok {
            let detail = resp.error.unwrap_or_else(|| "Sandbox boot failed.".into());
            return Err(detail);
        }

        Ok(Self {
            preset,
            boot_ms: resp.boot_ms.unwrap_or(0),
            staged_files,
            _staged: staged_ws,
            _worker_tmp: worker_tmp,
            life: worker.life(),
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
        if !self.life.is_running() {
            return Err("Sandbox has stopped. Start or reset it first.".into());
        }

        let id = guard.next_id();
        let req = json!({
            "op": "exec",
            "id": id,
            "command": command,
            "workdir": workdir.unwrap_or("/work"),
            "timeout_ms": timeout_ms.clamp(1000, 300_000),
        });
        guard.tell(&req).map_err(|err| {
            self.life.is_over();
            format!("Failed sending command to sandbox: {err}")
        })?;

        let resp = guard.answer()?;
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

    /// Stops the worker. While a command runs there, it is not asked first: the command holds its pipes.
    pub fn stop(&self) {
        if !self.life.is_over() {
            return;
        }
        if let Ok(mut worker) = self.worker.try_lock() {
            let _ = worker.tell(&json!({ "op": "stop" }));
            if self.life.has_ended_soon() {
                return;
            }
        }
        self.life.kill();
    }

    /// Snapshot runtime metadata.
    pub fn info(&self) -> SandboxInfo {
        SandboxInfo {
            preset_id: self.preset.id.clone(),
            preset_name: self.preset.name.clone(),
            distro: self.preset.distro,
            network: self.preset.network,
            boot_ms: self.boot_ms,
            staged_files: self.staged_files,
            running: self.life.is_running(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PoolKey {
    #[cfg(unix)]
    root_id: (u64, u64),
    #[cfg(not(unix))]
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
        for entry in guard.values() {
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
const VM_EXEC_HELD_BACK: &str = "this project sandbox preset's setup commands were not run: vm_exec never runs the setup commands of a preset that came with the project. The person can start that preset themselves once they trust its file, for example from the terminal UI.";

/// Execute `vm_exec` for the AI agent, reusing a warm sandbox for `(root, preset, network)`.
pub fn run_pooled_exec(
    root: &Path,
    command: &str,
    preset_id: Option<&str>,
    network: bool,
    timeout_ms: u64,
) -> ToolOutput {
    let root_held = match crate::HeldFolder::open(root) {
        Ok(held) => held,
        Err(err) => return ToolOutput::error(err.to_string()),
    };
    #[cfg(unix)]
    let root_id = match root_held.identity() {
        Ok(id) => id,
        Err(err) => return ToolOutput::error(format!("Cannot inspect project folder: {err}")),
    };
    // This tool does not read the person's trust, so a project preset's setup commands never
    // run here (the call decides the network), and the result says so.
    let (mut preset, held_back) = match Dirs::from_env() {
        Ok(dirs) => {
            let set = recode_ext::sandboxes::discover(
                &dirs,
                Some(root_held.as_ref()),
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

    let key = PoolKey {
        #[cfg(unix)]
        root_id,
        #[cfg(not(unix))]
        root: root_held.path().to_path_buf(),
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
        None => match SandboxHandle::start_held(&root_held, &preset, None) {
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
mod tests;
