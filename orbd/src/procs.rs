//! Process identity and supervision primitives.
use anyhow::{bail, Result};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Start time of a process (clock ticks since boot on Linux; epoch microseconds on macOS).
/// (pid, start_time) identifies a process without PID-reuse ambiguity.
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "macos")]
pub fn start_time(pid: i32) -> Option<u64> {
    if pid <= 0 {
        return None;
    }
    let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut bsd).cast(),
            size,
        )
    };
    if ret != size || bsd.pbi_status == libc::SZOMB {
        return None;
    }
    Some(
        bsd.pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(bsd.pbi_start_tvusec),
    )
}

#[cfg(target_os = "linux")]
fn stat_fields(pid: i32) -> Option<Vec<String>> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    Some(rest.split_whitespace().map(str::to_string).collect())
}

/// Live (non-zombie) processes in session `sid`. Hooks and services run as
/// session leaders, so this catches descendants that left the process group
/// (e.g. `set -m` job control) as long as they did not create a new session.
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "macos")]
pub fn session_members(sid: i32) -> Vec<i32> {
    if sid <= 0 {
        return vec![];
    }
    let est_count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if est_count <= 0 {
        return vec![];
    }
    let mut cap = (est_count as usize).saturating_add(256);
    let mut pids: Vec<libc::pid_t>;
    let actual_count = loop {
        pids = vec![0 as libc::pid_t; cap];
        let buf_bytes = (pids.len().saturating_mul(std::mem::size_of::<libc::pid_t>()))
            .min(libc::c_int::MAX as usize) as libc::c_int;
        let ret = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), buf_bytes) };
        if ret <= 0 {
            return vec![];
        }
        let n = ret as usize;
        if n < pids.len() || cap >= 1_048_576 {
            break n.min(pids.len());
        }
        cap = cap.saturating_mul(2);
    };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let mut out = Vec::new();
    for &pid in &pids[..actual_count] {
        if pid <= 0 {
            continue;
        }
        if unsafe { libc::getsid(pid) } != sid {
            continue;
        }
        let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let ret = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut bsd).cast(),
                size,
            )
        };
        if ret == size && bsd.pbi_status != libc::SZOMB {
            out.push(pid);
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
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "macos")]
pub fn flock_held(path: &Path) -> Result<bool> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK;
    fl.l_whence = libc::SEEK_SET as libc::c_short;
    fl.l_start = 0;
    fl.l_len = 0;
    let r = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut fl) };
    if r < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(fl.l_type != libc::F_UNLCK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    fn temp_lock_path(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("orbd-procs-{tag}-{}-{nanos}.lock", std::process::id()))
    }

    #[test]
    fn flock_held_tracks_unlocked_same_process_readonly_and_cross_process() {
        let path = temp_lock_path("flock");
        assert!(!flock_held(&path).unwrap(), "missing file must not be held");

        // Same-process lock + read-only 0o444 file + release on drop.
        {
            let lock = try_flock(&path).unwrap().expect("initial lock succeeds");
            assert!(try_flock(&path).unwrap().is_none(), "competing try_flock must fail");
            assert!(flock_held(&path).unwrap(), "same-process flock must be observed");

            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
            assert!(flock_held(&path).unwrap(), "flock_held must work on 0o444 read-only file");
            drop(lock);
        }
        // Sibling unit tests running in parallel may briefly hold a duplicated fd across
        // fork() -> execve() before O_CLOEXEC closes it; wait briefly if needed.
        let release_until = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while flock_held(&path).unwrap() && std::time::Instant::now() < release_until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!flock_held(&path).unwrap(), "lock must be released after drop");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        // Cross-process lock via python3 or flock-holding child (pure POSIX python/sh? No, use a child running a tiny python3 script or `flock`? Wait: stock macOS has no `flock` CLI, python3 is in /usr/bin/python3!).
        let mut child = Command::new("/usr/bin/python3")
            .arg("-c")
            .arg("import fcntl, sys, time; f=open(sys.argv[1],'a+'); fcntl.flock(f, fcntl.LOCK_EX|fcntl.LOCK_NB); sys.stdout.write('locked\\n'); sys.stdout.flush(); time.sleep(30)")
            .arg(&path)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut buf = [0u8; 16];
        let n = std::io::Read::read(child.stdout.as_mut().unwrap(), &mut buf).unwrap();
        assert!(std::str::from_utf8(&buf[..n]).unwrap().contains("locked"));

        assert!(flock_held(&path).unwrap(), "cross-process flock must be observed");
        assert!(try_flock(&path).unwrap().is_none(), "try_flock must see cross-process lock");

        let _ = child.kill();
        let _ = child.wait();
        assert!(!flock_held(&path).unwrap(), "lock must be released after child exits");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn start_time_and_is_same_process_reject_killed_child() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let started = start_time(pid).expect("live child must have start_time");
        assert!(started > 0);
        assert!(is_same_process(pid, started));
        assert!(!is_same_process(pid, started.saturating_add(1)));

        let _ = child.kill();
        let _ = child.wait();
        assert!(start_time(pid).is_none(), "reaped child must have no start_time");
        assert!(!is_same_process(pid, started));
    }

    #[test]
    fn session_members_and_terminate_session_exclude_zombies_and_kill_pgroup_escapes() {
        let mut cmd = Command::new("bash");
        cmd.args(["-c", "set -m\nsleep 30 &\nsleep 30"]);
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut leader = cmd.spawn().unwrap();
        let sid = leader.id() as i32;

        // Wait briefly for bash to spawn background child in its own pgid.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut members = Vec::new();
        while std::time::Instant::now() < until {
            members = session_members(sid);
            if members.len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(members.contains(&sid), "session_members must include leader {sid}: {members:?}");

        let survivors = terminate_session(sid, 500);
        assert!(survivors.is_empty(), "terminate_session left survivors: {survivors:?}");
        // Even before calling leader.wait() (zombie state), session_members must be empty.
        assert!(session_members(sid).is_empty(), "zombies must not appear in session_members");
        let _ = leader.wait();
    }
}
