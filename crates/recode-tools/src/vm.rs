//! A disposable x86-64 Linux test room backed by a trusted QEMU installation.
//!
//! The guest gets an in-memory archive of the selected project copy, no host mounts, no network
//! device, and a scrubbed environment. Commands run as an unprivileged guest user. The host QEMU,
//! kernel, BusyBox, firmware, and optional library directory are trusted inputs, not sandboxes
//! themselves. QEMU or kernel bugs can break isolation. The guest RAM limit is not a host cgroup;
//! the existing process runner enforces a wall-clock timeout. Model-written code is never run when
//! asset verification, VM startup, or the guest result protocol fails.

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
use ignore::WalkBuilder;
use recode_core::{Coded, Display, ToolOutput};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use recode_ffi::{NativeError, ProcessOptions};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::ffi::OsString;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
use std::fs;
use std::fs::File;
use std::io::Read;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::io::Write;
use std::path::{Component, Path, PathBuf};
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
use std::time::{Duration, Instant};

const FORMAT: &str = "recode-vm@v1";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
const MAX_FILE_BYTES: u64 = 256 * 1024;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
const MAX_PROJECT_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
const MAX_ENTRIES: usize = 10_000;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
const MAX_DEPTH: usize = 32;
#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
const PACK_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    path: PathBuf,
    sha256: String,
}

/// Additional explicitly trusted, pinned guest files (for example a small compiler).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestAsset {
    path: PathBuf,
    sha256: String,
    guest_path: String,
    executable: bool,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn kvm_available() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok()
}

/// Explicitly pinned, trusted VM components. Files are checked again before each launch.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmConfig {
    format: String,
    qemu: Asset,
    kernel: Asset,
    busybox: Asset,
    bios: Asset,
    linuxboot_dma: Asset,
    kvmvapic: Asset,
    /// Optional trusted host library directory for a locally extracted QEMU.
    library_dir: Option<PathBuf>,
    #[serde(default)]
    guest_files: Vec<GuestAsset>,
}

#[derive(Debug, thiserror::Error)]
pub enum VmError {
    #[error("the VM check was cancelled before it started")]
    CancelledBeforeStart,
    #[error("VM configuration or an asset cannot be read")]
    Io,
    #[error("invalid or unsupported VM configuration")]
    Config,
    #[error("a VM asset differs from its pinned SHA-256")]
    Digest,
    #[error("the VM project copy contains unsupported paths, files, or exceeds its limits")]
    Project,
    #[error(
        "the VM input contains a sensitive path or credential-like text; the check was not started"
    )]
    SensitiveInput,
    #[error("secure randomness is unavailable for the VM result protocol")]
    Random,
    #[error("the VM result was not received; the command outcome is unknown")]
    OutcomeUnknown,
}

impl Coded for VmError {
    fn code(&self) -> &'static str {
        match self {
            Self::CancelledBeforeStart => "cancelled_before_start",
            Self::Io => "vm_io",
            Self::Config => "vm_config",
            Self::Digest => "vm_digest",
            Self::Project => "vm_project",
            Self::SensitiveInput => "vm_sensitive_input",
            Self::Random => "vm_random",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }
}

impl VmConfig {
    /// Load a bounded configuration and verify every explicitly pinned asset.
    pub fn from_file(path: &Path) -> Result<Self, VmError> {
        let bytes = read_bounded(path, MAX_CONFIG_BYTES)?;
        let config: Self = serde_json::from_slice(&bytes).map_err(|_| VmError::Config)?;
        if config.format != FORMAT {
            return Err(VmError::Config);
        }
        config.verify()?;
        Ok(config)
    }

    fn verify(&self) -> Result<(), VmError> {
        read_asset(&self.qemu, 128 * 1024 * 1024)?;
        read_asset(&self.kernel, 64 * 1024 * 1024)?;
        read_asset(&self.busybox, 16 * 1024 * 1024)?;
        read_asset(&self.bios, 4 * 1024 * 1024)?;
        read_asset(&self.linuxboot_dma, 2 * 1024 * 1024)?;
        read_asset(&self.kvmvapic, 2 * 1024 * 1024)?;
        if self
            .library_dir
            .as_ref()
            .is_some_and(|path| !path.is_absolute() || !path.is_dir())
        {
            return Err(VmError::Config);
        }
        self.read_guest_files()?;
        Ok(())
    }

    fn read_guest_files(&self) -> Result<Vec<(String, bool, Vec<u8>)>, VmError> {
        if self.guest_files.len() > 256 {
            return Err(VmError::Config);
        }
        let mut names = BTreeSet::new();
        let mut total = 0usize;
        let mut result = Vec::new();
        for file in &self.guest_files {
            let path = Path::new(&file.guest_path);
            let parts: Vec<_> = path.components().collect();
            if parts.len() < 2
                || !matches!(parts[0], Component::Normal(name) if matches!(name.to_str(), Some("usr" | "lib" | "lib64" | "opt")))
                || parts
                    .iter()
                    .any(|part| !matches!(part, Component::Normal(_)))
                || file.guest_path.len() > 1024
                || file.guest_path.chars().any(char::is_control)
                || !names.insert(file.guest_path.clone())
            {
                return Err(VmError::Config);
            }
            let bytes = read_asset(
                &Asset {
                    path: file.path.clone(),
                    sha256: file.sha256.clone(),
                },
                16 * 1024 * 1024,
            )?;
            total = total.checked_add(bytes.len()).ok_or(VmError::Config)?;
            if total > 64 * 1024 * 1024 {
                return Err(VmError::Config);
            }
            result.push((file.guest_path.clone(), file.executable, bytes));
        }
        if names.iter().any(|name| {
            let mut parent = Path::new(name).parent();
            while let Some(path) = parent {
                if names.contains(path.to_str().unwrap_or("")) {
                    return true;
                }
                parent = path.parent();
            }
            false
        }) {
            return Err(VmError::Config);
        }
        Ok(result)
    }
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, VmError> {
    if !path.is_absolute() {
        return Err(VmError::Config);
    }
    let file = File::open(path).map_err(|_| VmError::Io)?;
    let metadata = file.metadata().map_err(|_| VmError::Io)?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(VmError::Io);
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| VmError::Io)?;
    if bytes.len() as u64 > limit {
        return Err(VmError::Io);
    }
    Ok(bytes)
}

fn read_asset(asset: &Asset, limit: u64) -> Result<Vec<u8>, VmError> {
    if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(VmError::Config);
    }
    let bytes = read_bounded(&asset.path, limit)?;
    if !hex::encode(recode_ffi::sha256(&bytes)).eq_ignore_ascii_case(&asset.sha256) {
        return Err(VmError::Digest);
    }
    Ok(bytes)
}

/// Run one user-requested command without host mounts or a network device.
pub fn run_vm_check(config: &VmConfig, root: &Path, command: &str, timeout_ms: u64) -> ToolOutput {
    run(config, root, root, command, timeout_ms, None)
}

pub(crate) fn run(
    config: &VmConfig,
    root: &Path,
    cwd: &Path,
    command: &str,
    timeout_ms: u64,
    cancel: Option<&recode_core::CancellationToken>,
) -> ToolOutput {
    match execute(config, root, cwd, command, timeout_ms, cancel) {
        Ok((code, stdout, dropped)) => completed_result(command, code, &stdout, dropped),
        Err(error) => ToolOutput::error(format!("VM check did not complete: {error}")).with_data(
            json!({"booth":"vm","outcome_unknown":matches!(error, VmError::OutcomeUnknown)}),
        ),
    }
}

fn completed_result(command: &str, code: i32, stdout: &str, dropped: u64) -> ToolOutput {
    let incomplete = dropped > 0;
    let safe = crate::command::safe_captured_output(stdout, incomplete);
    let text = format!(
        "disposable VM (no host mount or network device)\nexit code {code}\n--- output ---\n{safe}"
    );
    let output = if code == 0 {
        ToolOutput::ok(text)
    } else {
        ToolOutput::error(text)
    };
    output
        .with_display(Display::Command {
            command: command.into(),
            exit_code: Some(code),
            background_pid: None,
            timed_out: false,
        })
        .with_data(json!({"booth":"vm","exit_code":code,"stdout_dropped":dropped,"output_omitted":incomplete}))
}

fn execute(
    config: &VmConfig,
    root: &Path,
    cwd: &Path,
    command: &str,
    timeout_ms: u64,
    cancel: Option<&recode_core::CancellationToken>,
) -> Result<(i32, String, u64), VmError> {
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        let _ = (config, root, cwd, command, timeout_ms, cancel);
        Err(VmError::Config)
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        if timeout_ms == 0
            || command.is_empty()
            || command.len() > 256 * 1024
            || command.contains('\0')
        {
            return Err(VmError::Config);
        }
        let root = root.canonicalize().map_err(|_| VmError::Project)?;
        if cwd.canonicalize().map_err(|_| VmError::Project)? != root {
            return Err(VmError::Project);
        }
        config.verify()?;
        let busybox = read_asset(&config.busybox, 16 * 1024 * 1024)?;
        let guest_files = config.read_guest_files()?;
        let boot = read_asset(&config.linuxboot_dma, 2 * 1024 * 1024)?;
        let vapic = read_asset(&config.kvmvapic, 2 * 1024 * 1024)?;
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| VmError::Random)?;
        let marker = format!("RECODE_VM_RESULT_{}", hex::encode(nonce));
        let temporary = crate::private_tempdir("recode-vm-", None).map_err(|_| VmError::Io)?;
        let firmware = temporary.path().join("firmware");
        fs::create_dir(&firmware).map_err(|_| VmError::Io)?;
        fs::write(firmware.join("linuxboot_dma.bin"), boot).map_err(|_| VmError::Io)?;
        fs::write(firmware.join("kvmvapic.bin"), vapic).map_err(|_| VmError::Io)?;
        let initrd = temporary.path().join("guest.cpio");
        let archive = build_archive(&root, &busybox, command, &marker, &guest_files)?;
        let mut file = File::create(&initrd).map_err(|_| VmError::Io)?;
        file.write_all(&archive).map_err(|_| VmError::Io)?;
        file.sync_all().map_err(|_| VmError::Io)?;
        let mut argv = vec![config.qemu.path.as_os_str().to_os_string()];
        let use_kvm = kvm_available();
        let machine = if use_kvm {
            "pc,accel=kvm:tcg"
        } else {
            "pc,accel=tcg"
        };
        let cpu = if use_kvm { "host" } else { "max" };
        for item in [
            "-L",
            firmware.to_str().ok_or(VmError::Config)?,
            "-machine",
            machine,
            "-cpu",
            cpu,
            "-m",
            "256",
            "-smp",
            "1",
            "-sandbox",
            "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
            "-no-user-config",
            "-nodefaults",
            "-display",
            "none",
            "-monitor",
            "none",
            "-serial",
            "stdio",
            "-nic",
            "none",
            "-no-reboot",
            "-bios",
        ] {
            argv.push(OsString::from(item));
        }
        argv.push(config.bios.path.as_os_str().to_os_string());
        argv.push("-kernel".into());
        argv.push(config.kernel.path.as_os_str().to_os_string());
        argv.push("-initrd".into());
        argv.push(initrd.as_os_str().to_os_string());
        argv.push("-append".into());
        argv.push("console=ttyS0 quiet loglevel=1 panic=-1".into());
        let mut env = vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("LANG".into(), "C".into()),
        ];
        if let Some(library_dir) = &config.library_dir {
            env.push((
                "LD_LIBRARY_PATH".into(),
                library_dir.as_os_str().to_os_string(),
            ));
        }
        let options = ProcessOptions {
            argv,
            env,
            cwd: temporary.path().to_path_buf(),
            timeout_ms,
        };
        let result = match cancel {
            Some(cancel) => recode_ffi::run_cancellable(&options, &|| cancel.is_cancelled()),
            None => recode_ffi::run(&options),
        }
        .map_err(|error| match error {
            NativeError::CancelledBeforeStart => VmError::CancelledBeforeStart,
            NativeError::OutcomeUnknown { .. } => VmError::OutcomeUnknown,
            _ => VmError::Io,
        })?;
        if result.cancelled
            || result.timed_out
            || result.spawn_errno.is_some()
            || result.exit_code != Some(0)
        {
            return Err(VmError::OutcomeUnknown);
        }
        let (code, output) =
            parse_result(&result.stdout, &marker).ok_or(VmError::OutcomeUnknown)?;
        Ok((code, output, result.stdout_dropped))
    }
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn parse_result(output: &str, marker: &str) -> Option<(i32, String)> {
    let needle = format!("{marker}:");
    let position = output.rfind(&needle)?;
    let code = output[position + needle.len()..]
        .lines()
        .next()?
        .trim()
        .parse::<i32>()
        .ok()?;
    if !(0..=255).contains(&code) {
        return None;
    }
    Some((code, output[..position].trim_end().to_string()))
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
struct Cpio {
    bytes: Vec<u8>,
    inode: u32,
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
impl Cpio {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            inode: 0,
        }
    }

    fn add(&mut self, name: &str, mode: u32, uid: u32, data: &[u8]) -> Result<(), VmError> {
        if name.is_empty() || name.contains('\0') || name.len() > 2048 {
            return Err(VmError::Project);
        }
        self.inode = self.inode.checked_add(1).ok_or(VmError::Project)?;
        let size = u32::try_from(data.len()).map_err(|_| VmError::Project)?;
        let namesize = u32::try_from(name.len() + 1).map_err(|_| VmError::Project)?;
        let fields = [
            self.inode, mode, uid, uid, 1, 0, size, 0, 0, 0, 0, namesize, 0,
        ];
        self.bytes.extend_from_slice(b"070701");
        for value in fields {
            self.bytes
                .extend_from_slice(format!("{value:08x}").as_bytes());
        }
        self.bytes.extend_from_slice(name.as_bytes());
        self.bytes.push(0);
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
        self.bytes.extend_from_slice(data);
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
        Ok(())
    }
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn same_project_directory(path: &Path, opened: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    fs::symlink_metadata(path).is_ok_and(|current| {
        opened.is_dir()
            && current.is_dir()
            && !current.file_type().is_symlink()
            && current.dev() == opened.dev()
            && current.ino() == opened.ino()
            && current.mode() == opened.mode()
            && current.uid() == opened.uid()
            && current.gid() == opened.gid()
            && current.mtime() == opened.mtime()
            && current.mtime_nsec() == opened.mtime_nsec()
            && current.ctime() == opened.ctime()
            && current.ctime_nsec() == opened.ctime_nsec()
    })
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn same_project_file(first: &fs::Metadata, second: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    first.is_file()
        && second.is_file()
        && first.nlink() == 1
        && second.nlink() == 1
        && first.dev() == second.dev()
        && first.ino() == second.ino()
        && first.mode() == second.mode()
        && first.uid() == second.uid()
        && first.gid() == second.gid()
        && first.len() == second.len()
        && first.mtime() == second.mtime()
        && first.mtime_nsec() == second.mtime_nsec()
        && first.ctime() == second.ctime()
        && first.ctime_nsec() == second.ctime_nsec()
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn open_project_directory(root: &File, relative: &Path) -> Result<File, VmError> {
    let mut current = root.try_clone().map_err(|_| VmError::Project)?;
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(VmError::Project);
        };
        current = recode_ffi::open_child_directory(&current, name).map_err(|_| VmError::Project)?;
    }
    Ok(current)
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn credential_like(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    !recode_tape::redact::scan(&serde_json::Value::String(text.into_owned())).is_empty()
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn build_archive(
    root: &Path,
    busybox: &[u8],
    command: &str,
    marker: &str,
    guest_files: &[(String, bool, Vec<u8>)],
) -> Result<Vec<u8>, VmError> {
    build_archive_with_hooks(root, busybox, command, marker, guest_files, |_| {}, |_| {})
}

#[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
fn build_archive_with_hooks(
    root: &Path,
    busybox: &[u8],
    command: &str,
    marker: &str,
    guest_files: &[(String, bool, Vec<u8>)],
    mut before_open: impl FnMut(&Path),
    mut after_metadata: impl FnMut(&Path),
) -> Result<Vec<u8>, VmError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if credential_like(command.as_bytes()) {
        return Err(VmError::SensitiveInput);
    }
    let root_directory = recode_ffi::open_directory(root).map_err(|_| VmError::Project)?;
    let root_metadata = root_directory.metadata().map_err(|_| VmError::Project)?;
    if !same_project_directory(root, &root_metadata) {
        return Err(VmError::Project);
    }
    let mut archive = Cpio::new();
    for name in ["bin", "dev", "proc", "sys", "tmp", "etc"] {
        archive.add(name, 0o040755, 0, b"")?;
    }
    archive.add("work", 0o040755, 1000, b"")?;
    archive.add("bin/busybox", 0o100755, 0, busybox)?;
    archive.add("bin/sh", 0o120777, 0, b"busybox")?;
    let mut directories = BTreeSet::new();
    for (name, _, _) in guest_files {
        let mut parent = Path::new(name).parent();
        while let Some(path) = parent {
            if path.as_os_str().is_empty() {
                break;
            }
            directories.insert(path.to_str().ok_or(VmError::Config)?.to_owned());
            parent = path.parent();
        }
    }
    for directory in directories {
        archive.add(&directory, 0o040755, 0, b"")?;
    }
    for (name, executable, bytes) in guest_files {
        archive.add(
            name,
            if *executable { 0o100555 } else { 0o100444 },
            0,
            bytes,
        )?;
    }
    archive.add(
        "etc/passwd",
        0o100644,
        0,
        b"root:x:0:0:root:/root:/bin/sh\nrecode:x:1000:1000:recode:/work:/bin/sh\n",
    )?;
    archive.add("etc/group", 0o100644, 0, b"root:x:0:\nrecode:x:1000:\n")?;
    archive.add("check", 0o100444, 0, command.as_bytes())?;
    let init = format!(
        "#!/bin/sh\n/bin/busybox --install -s /bin\nmount -t devtmpfs devtmpfs /dev || poweroff -f\nmount -t proc proc /proc || poweroff -f\nchmod 600 /dev/ttyS0 /dev/console\nchmod 1777 /tmp\nsu -s /bin/sh recode -c 'cd /work; ulimit -f 2048; export PATH=/usr/bin:/bin; exec /bin/sh /check' > /tmp/recode-output 2>&1\nstatus=$?\ncat /tmp/recode-output\nprintf '\\n{marker}:%s\\n' \"$status\"\npoweroff -f\n"
    );
    archive.add("init", 0o100700, 0, init.as_bytes())?;
    let started = Instant::now();
    let mut entries = 0usize;
    let mut total = 0u64;
    let mut observed_directories = Vec::new();
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(false)
        .follow_links(false)
        .max_depth(Some(MAX_DEPTH + 1))
        .sort_by_file_path(|a, b| a.cmp(b));
    for entry in walk.build() {
        if started.elapsed() >= PACK_DEADLINE {
            return Err(VmError::Project);
        }
        let entry = entry.map_err(|_| VmError::Project)?;
        if entry.depth() == 0 {
            continue;
        }
        entries += 1;
        if entries > MAX_ENTRIES || entry.depth() > MAX_DEPTH {
            return Err(VmError::Project);
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| VmError::Project)?;
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(VmError::Project);
        }
        if recode_core::paths::sensitive_project_path(relative) {
            return Err(VmError::SensitiveInput);
        }
        let name = relative.to_str().ok_or(VmError::Project)?;
        if name.chars().any(char::is_control) || name.len() > 1024 {
            return Err(VmError::Project);
        }
        if credential_like(name.as_bytes()) {
            return Err(VmError::SensitiveInput);
        }
        let guest = format!("work/{name}");
        let ty = entry.file_type().ok_or(VmError::Project)?;
        if ty.is_dir() {
            let directory = open_project_directory(&root_directory, relative)?;
            let metadata = directory.metadata().map_err(|_| VmError::Project)?;
            if !same_project_directory(entry.path(), &metadata) {
                return Err(VmError::Project);
            }
            observed_directories.push((entry.path().to_path_buf(), metadata));
            archive.add(&guest, 0o040755, 1000, b"")?;
        } else if ty.is_file() {
            before_open(relative);
            let mut file = recode_ffi::open_regular_beneath(&root_directory, relative)
                .map_err(|_| VmError::Project)?;
            let metadata = file.metadata().map_err(|_| VmError::Project)?;
            if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > MAX_FILE_BYTES {
                return Err(VmError::Project);
            }
            after_metadata(relative);
            let mut bytes = Vec::new();
            (&mut file)
                .take(MAX_FILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| VmError::Project)?;
            let after = file.metadata().map_err(|_| VmError::Project)?;
            let reopened = recode_ffi::open_regular_beneath(&root_directory, relative)
                .map_err(|_| VmError::Project)?;
            let current = reopened.metadata().map_err(|_| VmError::Project)?;
            if bytes.len() as u64 != metadata.len()
                || !same_project_file(&metadata, &after)
                || !same_project_file(&metadata, &current)
            {
                return Err(VmError::Project);
            }
            if credential_like(&bytes) {
                return Err(VmError::SensitiveInput);
            }
            total = total
                .checked_add(bytes.len() as u64)
                .ok_or(VmError::Project)?;
            if total > MAX_PROJECT_BYTES {
                return Err(VmError::Project);
            }
            let executable = metadata.permissions().mode() & 0o111 != 0;
            archive.add(
                &guest,
                if executable { 0o100755 } else { 0o100644 },
                1000,
                &bytes,
            )?;
        } else {
            return Err(VmError::Project);
        }
    }
    if !same_project_directory(root, &root_metadata) {
        return Err(VmError::Project);
    }
    for (path, metadata) in &observed_directories {
        if started.elapsed() >= PACK_DEADLINE || !same_project_directory(path, metadata) {
            return Err(VmError::Project);
        }
    }
    archive.add("TRAILER!!!", 0o100000, 0, b"")?;
    Ok(archive.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_discards_truncated_output_before_it_can_expose_a_secret_fragment() {
        let result = completed_result("check", 0, "ghp_0000", 42);
        assert!(!result.is_error);
        assert!(!result.text().contains("ghp_0000"));
        assert!(result.text().contains("output omitted"));
        assert_eq!(result.data["output_omitted"], true);
        let complete = completed_result("check", 0, "ordinary output", 0);
        assert!(complete.text().contains("ordinary output"));
    }

    #[test]
    fn guest_result_requires_the_exact_random_marker() {
        assert_eq!(
            parse_result("hello\r\nMARK:7\r\n", "MARK"),
            Some((7, "hello".into()))
        );
        assert!(parse_result("hello\nWRONG:0\n", "MARK").is_none());
        assert!(parse_result("MARK:999\n", "MARK").is_none());
    }

    #[test]
    fn archive_refuses_project_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", temp.path().join("link")).unwrap();
        assert!(matches!(
            build_archive(temp.path(), b"busybox", "true", "MARK", &[]),
            Err(VmError::Project)
        ));
    }

    #[test]
    fn archive_refuses_hardlinked_project_files() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "outside data").unwrap();
        fs::hard_link(&outside, project.join("file")).unwrap();
        assert!(matches!(
            build_archive(&project, b"busybox", "true", "MARK", &[]),
            Err(VmError::Project)
        ));
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside data");
    }

    #[test]
    fn archive_refuses_a_file_swapped_for_a_symlink_before_opening() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file"), "inside data").unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "outside data").unwrap();
        let result = build_archive_with_hooks(
            &project,
            b"busybox",
            "true",
            "MARK",
            &[],
            |relative| {
                if relative == Path::new("file") {
                    fs::remove_file(project.join(relative)).unwrap();
                    std::os::unix::fs::symlink(&outside, project.join(relative)).unwrap();
                }
            },
            |_| {},
        );
        assert!(matches!(result, Err(VmError::Project)));
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside data");
    }

    #[test]
    fn archive_refuses_a_directory_swapped_for_a_symlink_before_opening() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let outside = temp.path().join("outside");
        fs::create_dir_all(project.join("dir")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(project.join("dir/file"), "inside data").unwrap();
        fs::write(outside.join("file"), "outside data").unwrap();
        let result = build_archive_with_hooks(
            &project,
            b"busybox",
            "true",
            "MARK",
            &[],
            |relative| {
                if relative == Path::new("dir/file") {
                    fs::rename(project.join("dir"), temp.path().join("original-dir")).unwrap();
                    std::os::unix::fs::symlink(&outside, project.join("dir")).unwrap();
                }
            },
            |_| {},
        );
        assert!(matches!(result, Err(VmError::Project)));
        assert_eq!(
            fs::read_to_string(outside.join("file")).unwrap(),
            "outside data"
        );
    }

    #[test]
    fn archive_refuses_a_file_changed_during_read() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("file"), "before").unwrap();
        let result = build_archive_with_hooks(
            temp.path(),
            b"busybox",
            "true",
            "MARK",
            &[],
            |_| {},
            |relative| {
                if relative == Path::new("file") {
                    fs::write(temp.path().join(relative), "changed data").unwrap();
                }
            },
        );
        assert!(matches!(result, Err(VmError::Project)));
    }

    #[test]
    fn archive_refuses_a_project_root_swapped_during_the_copy() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let outside = temp.path().join("outside");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(project.join("file"), "inside data").unwrap();
        fs::write(outside.join("file"), "outside data").unwrap();
        let result = build_archive_with_hooks(
            &project,
            b"busybox",
            "true",
            "MARK",
            &[],
            |relative| {
                if relative == Path::new("file") {
                    fs::rename(&project, temp.path().join("original-project")).unwrap();
                    std::os::unix::fs::symlink(&outside, &project).unwrap();
                }
            },
            |_| {},
        );
        assert!(matches!(result, Err(VmError::Project)));
        assert_eq!(
            fs::read_to_string(outside.join("file")).unwrap(),
            "outside data"
        );
    }

    #[test]
    fn archive_refuses_a_file_replaced_after_it_was_opened() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file"), "same contents").unwrap();
        let result = build_archive_with_hooks(
            &project,
            b"busybox",
            "true",
            "MARK",
            &[],
            |_| {},
            |relative| {
                if relative == Path::new("file") {
                    fs::rename(project.join(relative), temp.path().join("original")).unwrap();
                    fs::write(project.join(relative), "same contents").unwrap();
                }
            },
        );
        assert!(matches!(result, Err(VmError::Project)));
    }

    #[test]
    fn archive_keeps_regular_binary_data_and_executable_mode() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("nested")).unwrap();
        let file = temp.path().join("nested/file");
        let bytes = [0, 255, 66, 17];
        fs::write(&file, bytes).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(temp.path().join("public.crt"), "public certificate fixture").unwrap();
        let archive = build_archive(temp.path(), b"busybox", "true", "MARK", &[]).unwrap();
        let name = b"work/nested/file\0";
        let position = archive
            .windows(name.len())
            .position(|window| window == name)
            .unwrap();
        let header = position.checked_sub(110).unwrap();
        let mode = u32::from_str_radix(
            std::str::from_utf8(&archive[header + 14..header + 22]).unwrap(),
            16,
        )
        .unwrap();
        assert_eq!(mode, 0o100755);
        assert!(archive.windows(bytes.len()).any(|window| window == bytes));
        assert!(
            archive
                .windows(b"work/public.crt\0".len())
                .any(|window| window == b"work/public.crt\0")
        );
    }

    #[test]
    fn archive_refuses_credential_like_project_text_and_binary() {
        let fake_secret = format!("ghp_{}", "a".repeat(36));
        for binary in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut bytes = if binary { vec![0, 255] } else { Vec::new() };
            bytes.extend_from_slice(fake_secret.as_bytes());
            fs::write(temp.path().join("file"), bytes).unwrap();
            assert!(matches!(
                build_archive(temp.path(), b"busybox", "true", "MARK", &[]),
                Err(VmError::SensitiveInput)
            ));
        }
    }

    #[test]
    fn archive_refuses_credential_like_path_and_command() {
        let fake_secret = format!("ghp_{}", "a".repeat(36));
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(format!("file-{fake_secret}")), "safe").unwrap();
        assert!(matches!(
            build_archive(temp.path(), b"busybox", "true", "MARK", &[]),
            Err(VmError::SensitiveInput)
        ));
        fs::remove_file(temp.path().join(format!("file-{fake_secret}"))).unwrap();
        assert!(matches!(
            build_archive(
                temp.path(),
                b"busybox",
                &format!("echo {fake_secret}"),
                "MARK",
                &[]
            ),
            Err(VmError::SensitiveInput)
        ));
    }

    #[test]
    fn archive_refuses_known_sensitive_paths_without_recognized_credentials() {
        for name in [
            ".env",
            ".ENV.local",
            ".env.example",
            "credentials.json",
            "keys/service.key",
            ".ssh/config",
            ".aws/config",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "short value").unwrap();
            assert!(
                matches!(
                    build_archive(temp.path(), b"busybox", "true", "MARK", &[]),
                    Err(VmError::SensitiveInput)
                ),
                "accepted {name}"
            );
        }
    }

    #[test]
    fn archive_refuses_contextual_credential_stores_but_keeps_ordinary_config() {
        for name in [
            ".docker/config.json",
            ".cargo/credentials.toml",
            ".gem/credentials",
            ".config/gh/hosts.yml",
            ".config/gcloud/application_default_credentials.json",
            ".git/config",
            ".git/config.worktree",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "short value").unwrap();
            assert!(
                matches!(
                    build_archive(temp.path(), b"busybox", "true", "MARK", &[]),
                    Err(VmError::SensitiveInput)
                ),
                "accepted {name}"
            );
        }
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".cargo")).unwrap();
        fs::write(
            temp.path().join(".cargo/config.toml"),
            "[build]\njobs = 2\n",
        )
        .unwrap();
        assert!(build_archive(temp.path(), b"busybox", "true", "MARK", &[]).is_ok());
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn credential_like_project_content_stops_before_qemu_starts() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir(&project).unwrap();
        let fake_secret = format!("ghp_{}", "a".repeat(36));
        fs::write(project.join("file"), &fake_secret).unwrap();
        let sentinel = temp.path().join("qemu-started");
        let quoted = format!("'{}'", sentinel.to_string_lossy().replace('\'', "'\\''"));
        let qemu = temp.path().join("fake-qemu");
        fs::write(
            &qemu,
            format!("#!/bin/sh\nprintf invoked > {quoted}\nexit 0\n"),
        )
        .unwrap();
        fs::set_permissions(&qemu, fs::Permissions::from_mode(0o755)).unwrap();
        let dummy = temp.path().join("asset");
        fs::write(&dummy, "test-only asset").unwrap();
        let asset = |path: &Path| {
            json!({"path":path,
            "sha256":hex::encode(recode_ffi::sha256(&fs::read(path).unwrap()))})
        };
        let config = json!({"format":"recode-vm@v1", "qemu":asset(&qemu),
            "kernel":asset(&dummy), "busybox":asset(&dummy), "bios":asset(&dummy),
            "linuxboot_dma":asset(&dummy), "kvmvapic":asset(&dummy)});
        let config_path = temp.path().join("vm.json");
        fs::write(&config_path, config.to_string()).unwrap();
        let config = VmConfig::from_file(&config_path).unwrap();
        let result = run_vm_check(&config, &project, "true", 1000);
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], false);
        assert!(result.text().contains("credential-like"));
        assert!(!result.text().contains(&fake_secret));
        assert!(!sentinel.exists());
        fs::remove_file(project.join("file")).unwrap();
        fs::write(project.join(".env"), "short value").unwrap();
        let sensitive_path = run_vm_check(&config, &project, "true", 1000);
        assert!(sensitive_path.is_error);
        assert_eq!(sensitive_path.data["outcome_unknown"], false);
        assert!(sensitive_path.text().contains("sensitive path"));
        assert!(!sentinel.exists());
    }

    #[test]
    fn configuration_rejects_tampering_and_guest_paths_that_replace_controls() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("asset");
        fs::write(&path, b"trusted").unwrap();
        let asset = json!({"path":path, "sha256":hex::encode(recode_ffi::sha256(b"trusted"))});
        let mut config = json!({"format":"recode-vm@v1", "qemu":asset, "kernel":asset,
            "busybox":asset, "bios":asset, "linuxboot_dma":asset, "kvmvapic":asset});
        let config_path = temp.path().join("config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(VmConfig::from_file(&config_path).is_ok());
        config["guest_files"] = json!([{ "path":path, "sha256":hex::encode(recode_ffi::sha256(b"trusted")),
            "guest_path":"init", "executable":true }]);
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(matches!(
            VmConfig::from_file(&config_path),
            Err(VmError::Config)
        ));
        config.as_object_mut().unwrap().remove("guest_files");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        fs::write(&path, b"modified").unwrap();
        assert!(matches!(
            VmConfig::from_file(&config_path),
            Err(VmError::Digest)
        ));
    }
}
