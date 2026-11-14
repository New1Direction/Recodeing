//! Process identity and supervision primitives (Linux).
use anyhow::{bail, Result};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Start time of a process in clock ticks since boot (field 22 of /proc/pid/stat).
/// (pid, start_time) identifies a process without PID-reuse ambiguity.
pub fn start_time(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm may contain spaces/parens; fields resume after the last ')'.
    let rest = &stat[stat.rfind(')')? + 2..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // rest starts at field 3 (state); field 22 is index 19.
    if fields.first() == Some(&"Z") {
        return None; // zombie: already dead
    }
    fields.get(19)?.parse().ok()
}

fn stat_fields(pid: i32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    Some(rest.split_whitespace().map(str::to_string).collect())
}

/// Live (non-zombie) processes in session `sid`. Hooks and services run as
/// session leaders, so this catches descendants that left the process group
/// (e.g. `set -m` job control) as long as they did not create a new session.
pub fn session_members(sid: i32) -> Vec<i32> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir("/proc") else { return out };
    for e in rd.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
        if let Some(f) = stat_fields(pid) {
            // f[0]=state, f[3]=session
            if f.first().map(String::as_str) != Some("Z") && f.get(3).and_then(|x| x.parse().ok()) == Some(sid) {
                out.push(pid);
            }
        }
    }
    out
}

/// SIGTERM the whole session, wait `grace_ms`, SIGKILL survivors, and return
/// only once no live member remains (bounded at ~2s after SIGKILL).
/// Child owners retain responsibility for waiting and collecting exit statuses.
pub fn terminate_session(sid: i32, grace_ms: u64) -> Vec<i32> {
    if sid <= 1 {
        return vec![];
    }
    let signal_all = |sig| {
        kill_group(sid, sig);
        for pid in session_members(sid) {
            unsafe {
                libc::kill(pid, sig);
            }
        }
    };
    signal_all(libc::SIGTERM);
    let until = std::time::Instant::now() + std::time::Duration::from_millis(grace_ms);
    while std::time::Instant::now() < until {
        if session_members(sid).is_empty() {
            return vec![];
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    for _ in 0..80 {
        signal_all(libc::SIGKILL);
        if session_members(sid).is_empty() {
            return vec![];
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    session_members(sid)
}

pub fn is_same_process(pid: i32, start: u64) -> bool {
    start_time(pid) == Some(start)
}

pub fn pgroup_alive(pgid: i32) -> bool {
    unsafe { libc::kill(-pgid, 0) == 0 }
}

pub fn kill_group(pgid: i32, sig: i32) {
    if pgid > 1 {
        unsafe {
            libc::kill(-pgid, sig);
        }
    }
}

/// Reap any exited children so they don't linger as zombies.
pub fn reap_any() {
    loop {
        let mut status = 0;
        let r = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if r <= 0 {
            break;
        }
    }
}

/// Exclusive non-blocking flock. Ok(Some(file)) = we hold it; Ok(None) = held elsewhere.
pub fn try_flock(path: &Path) -> Result<Option<File>> {
    let f = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(path)?;
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if r == 0 {
        return Ok(Some(f));
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
        return Ok(None);
    }
    bail!("flock {}: {err}", path.display())
}

/// Snapshot of flock ownership, without acquiring a competing lock. Admission
/// must still use try_flock: observation cannot grant or reserve ownership.
pub fn flock_held(path: &Path) -> Result<bool> {
    let metadata = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let identity = format!("{:02x}:{:02x}:{}", libc::major(metadata.dev()), libc::minor(metadata.dev()), metadata.ino());
    Ok(std::fs::read_to_string("/proc/locks")?.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next(); // Entry number; a blocked waiter has "->" next, not FLOCK.
        fields.next() == Some("FLOCK") && fields.nth(3) == Some(identity.as_str())
    }))
}
