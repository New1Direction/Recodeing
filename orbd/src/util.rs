use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(sha256_hex(&bytes))
}

/// 128-bit random hex nonce from the kernel CSPRNG.
pub fn nonce() -> String {
    let mut buf = [0u8; 16];
    let mut f = std::fs::File::open("/dev/urandom").expect("open /dev/urandom");
    std::io::Read::read_exact(&mut f, &mut buf).expect("read /dev/urandom");
    hex::encode(buf)
}

/// Write-to-temp, fsync, rename: readers see either the old file or the whole new one.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("no parent dir")?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name().unwrap().to_string_lossy(),
        nonce()
    ));
    {
        let mut f =
            std::fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Last `max` bytes of a file, lossily decoded.
pub fn file_tail(path: &Path, max: usize) -> String {
    match std::fs::read(path) {
        Ok(b) => {
            let start = b.len().saturating_sub(max);
            String::from_utf8_lossy(&b[start..]).into_owned()
        }
        Err(_) => String::new(),
    }
}

/// Kernel boot id. Overridable so tests can simulate a host reboot / orb wake.
pub fn boot_id() -> String {
    if let Ok(path) = std::env::var("ORBD_BOOT_ID_FILE") {
        return std::fs::read_to_string(path)
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".into());
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".into())
    }
    #[cfg(target_os = "macos")]
    {
        macos_boot_id().unwrap_or_else(|| "unknown".into())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        "unknown".into()
    }
}

#[cfg(target_os = "macos")]
fn macos_boot_id() -> Option<String> {
    let mut len: libc::size_t = 0;
    let name = c"kern.bootsessionuuid".as_ptr();
    if unsafe {
        libc::sysctlbyname(
            name,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || len == 0
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    if unsafe {
        libc::sysctlbyname(
            name,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let s = std::str::from_utf8(&buf[..len.min(buf.len())]).ok()?;
    let trimmed = s.trim_end_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Long-lived host daemons (portal, egress proxy) exit once their home's
/// host.db is gone, so a deleted home (e.g. a killed test run) cannot leave
/// a stale daemon holding a well-known port with an orphaned database.
pub fn exit_when_home_gone(home: &Path) {
    let db = home.join("host.db");
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if !db.exists() {
                eprintln!("orbd: {} is gone; exiting", db.display());
                std::process::exit(0);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static BOOT_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn boot_id_supports_native_and_override_file() {
        let _g = BOOT_ENV_LOCK.lock().unwrap();
        let prev = std::env::var_os("ORBD_BOOT_ID_FILE");
        unsafe { std::env::remove_var("ORBD_BOOT_ID_FILE") };

        let native = boot_id();
        assert!(!native.is_empty());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert_ne!(
            native, "unknown",
            "native boot_id must resolve on macOS/Linux"
        );

        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("orbd-boot-id-{}-{nanos}", std::process::id()));
        std::fs::write(&path, "test-boot-id-123\n").unwrap();
        unsafe { std::env::set_var("ORBD_BOOT_ID_FILE", &path) };
        assert_eq!(boot_id(), "test-boot-id-123");

        let _ = std::fs::remove_file(&path);
        match prev {
            Some(v) => unsafe { std::env::set_var("ORBD_BOOT_ID_FILE", v) },
            None => unsafe { std::env::remove_var("ORBD_BOOT_ID_FILE") },
        }
    }
}
