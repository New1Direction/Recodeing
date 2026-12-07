//! `orbd agent`: the entrypoint of a sandboxed orb container (under tini).
//!
//! It is deliberately tiny. It owns no state; it (re)starts the real
//! supervisor (`orbd up`) when that dies, so a supervisor crash inside the
//! sandbox is a *reconnect* (worker and services survive), while a container
//! restart is a genuine *wake* (the tmpfs boot marker is gone).
use crate::db;
use crate::orb;
use crate::paths::OrbPaths;
use crate::util::{atomic_write, nonce, now_ms};
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static TERM: AtomicBool = AtomicBool::new(false);

extern "C" fn on_term(_: libc::c_int) {
    TERM.store(true, Ordering::SeqCst);
}

pub const PROVISION_ONLY: &str = "provision-only";

pub fn run(p: OrbPaths) -> Result<i32> {
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_term as *const () as libc::sighandler_t);
    }
    // Boot marker on tmpfs: survives supervisor restarts, not container restarts.
    let boot_file = PathBuf::from(
        std::env::var("ORBD_BOOT_ID_FILE").unwrap_or_else(|_| "/run/orb/boot_id".into()),
    );
    if !boot_file.exists() {
        std::fs::create_dir_all(boot_file.parent().unwrap())?;
        atomic_write(&boot_file, nonce().as_bytes())?;
    }
    unsafe { std::env::set_var("ORBD_BOOT_ID_FILE", &boot_file) };

    if !p.db().exists() {
        let project = PathBuf::from(
            std::env::var("ORB_PROJECT").unwrap_or_else(|_| "/workspace/project".into()),
        );
        let id = std::env::var("ORB_ID").ok();
        orb::create(&p, &project, id).context("create orb state")?;
        eprintln!("orbd-agent: created orb state at {}", p.root.display());
    }
    let conn = db::open(&p.db())?;
    if orb::row(&conn)?.provision_state != "Provisioned" {
        match std::env::var("ORBD_RESTORED_FROM")
            .ok()
            .filter(|s| !s.is_empty())
        {
            Some(key) => {
                orb::mark_restored(&conn, &key)?;
                eprintln!("orbd-agent: restored from snapshot {key}; setup not run");
            }
            None => {
                if let Err(e) = orb::provision(&conn, &p) {
                    eprintln!("orbd-agent: provisioning failed: {e:#}");
                    return Ok(3);
                }
                eprintln!("orbd-agent: provisioned (setup ran)");
            }
        }
    }
    let marker = p.root.join(PROVISION_ONLY);
    if marker.exists() {
        std::fs::remove_file(&marker)?;
        eprintln!("orbd-agent: provision-only boot complete");
        return Ok(0);
    }

    let exe = std::env::current_exe()?;
    let mut backoff = 500u64;
    loop {
        if TERM.load(Ordering::SeqCst) {
            return Ok(0);
        }
        let started = now_ms();
        let mut child = std::process::Command::new(&exe)
            .args([
                "--orb",
                &p.root.to_string_lossy(),
                "up",
                "--drain-ms",
                "30000",
            ])
            .spawn()
            .context("spawn supervisor")?;
        eprintln!("orbd-agent: supervisor pid {}", child.id());
        let mut asked = false;
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if TERM.load(Ordering::SeqCst) && !asked {
                eprintln!("orbd-agent: SIGTERM: requesting graceful deactivation");
                conn.execute("UPDATE orb SET desired_state = 'Inactive' WHERE id = 1", [])?;
                asked = true;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if status.success() {
            eprintln!("orbd-agent: supervisor exited after deactivation");
            return Ok(0);
        }
        eprintln!("orbd-agent: supervisor died ({status}); restarting (reconnect, not a wake)");
        if now_ms() - started > 30_000 {
            backoff = 500;
        }
        std::thread::sleep(Duration::from_millis(backoff));
        backoff = (backoff * 2).min(15_000);
    }
}
