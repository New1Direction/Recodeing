//! Orb identity, provisioning (setup), and the supervisor lease.
use crate::config::Config;
use crate::hooks::{self, HookCall};
use crate::paths::OrbPaths;
use crate::procs;
use crate::snapshot::{self, ManifestOnlyStore, SnapshotStore};
use crate::util::{nonce, now_ms};
use crate::{db, docker, worker};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use std::fs::File;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct OrbRow {
    pub orb_id: String,
    pub project_dir: PathBuf,
    pub provision_state: String,
    pub activation_state: String,
    pub activation_epoch: i64,
    pub activation_boot_id: Option<String>,
    pub desired_state: String,
    pub provision_source: Option<String>,
    pub wake_seq: i64,
    pub handled_wake_seq: i64,
}

pub fn row(conn: &Connection) -> Result<OrbRow> {
    conn.query_row(
        "SELECT orb_id, project_dir, provision_state, activation_state, activation_epoch,
                activation_boot_id, desired_state, provision_source, wake_seq, handled_wake_seq
         FROM orb WHERE id = 1",
        [],
        |r| {
            Ok(OrbRow {
                orb_id: r.get(0)?,
                project_dir: PathBuf::from(r.get::<_, String>(1)?),
                provision_state: r.get(2)?,
                activation_state: r.get(3)?,
                activation_epoch: r.get(4)?,
                activation_boot_id: r.get(5)?,
                desired_state: r.get(6)?,
                provision_source: r.get(7)?,
                wake_seq: r.get(8)?,
                handled_wake_seq: r.get(9)?,
            })
        },
    )
    .context("orb not created (run `orbd create`)")
}

pub fn set_activation_state(conn: &Connection, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE orb SET activation_state = ?1, updated_at = ?2 WHERE id = 1",
        params![state, now_ms()],
    )?;
    Ok(())
}

pub fn open(p: &OrbPaths) -> Result<Connection> {
    if !p.db().exists() {
        bail!("no orb at {} (run `orbd create`)", p.root.display());
    }
    db::open(&p.db())
}

/// Supervisor lease: an flock for mutual exclusion (released by the kernel if
/// the holder dies, so SIGKILL never wedges recovery) plus a monotonically
/// increasing epoch in SQLite that fences every write by an older holder.
pub struct Lease {
    _lock: File,
    pub epoch: i64,
    pub nonce: String,
}

pub fn acquire_lease(conn: &Connection, p: &OrbPaths) -> Result<Lease> {
    let Some(lock) = procs::try_flock(&p.supervisor_lock())? else {
        bail!("another supervisor holds {}", p.supervisor_lock().display());
    };
    let n = nonce();
    let epoch: i64 = conn.query_row(
        "UPDATE supervisor_lease SET epoch = epoch + 1, owner_pid = ?1, owner_nonce = ?2, heartbeat_at = ?3
         WHERE id = 1 RETURNING epoch",
        params![std::process::id(), n, now_ms()],
        |r| r.get(0),
    )?;
    Ok(Lease {
        _lock: lock,
        epoch,
        nonce: n,
    })
}

pub fn renew_lease(conn: &Connection, lease: &Lease) -> Result<()> {
    let n = conn.execute(
        "UPDATE supervisor_lease SET heartbeat_at = ?1 WHERE id = 1 AND epoch = ?2 AND owner_nonce = ?3",
        params![now_ms(), lease.epoch, lease.nonce],
    )?;
    if n != 1 {
        return Err(crate::tasks::FencedError(format!("lease epoch {} lost", lease.epoch)).into());
    }
    Ok(())
}

pub fn supervisor_running(p: &OrbPaths) -> bool {
    procs::flock_held(&p.supervisor_lock()).unwrap_or(false)
}

pub fn create(p: &OrbPaths, project: &Path, orb_id: Option<String>) -> Result<Connection> {
    if p.db().exists() {
        bail!("orb already exists at {}", p.root.display());
    }
    let project = project
        .canonicalize()
        .with_context(|| format!("project {}", project.display()))?;
    Config::load(&project)?; // fail before creating anything
    p.ensure()?;
    let conn = db::open(&p.db())?;
    let id = orb_id.unwrap_or_else(|| nonce()[..10].to_string());
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        bail!("orb id must be alphanumeric/hyphen");
    }
    conn.execute(
        "INSERT INTO orb (id, orb_id, project_dir, created_at, updated_at) VALUES (1, ?1, ?2, ?3, ?3)",
        params![id, project.to_string_lossy(), now_ms()],
    )?;
    worker::install_code(p)?;
    Ok(conn)
}

fn hook_config_text(cfg: &Config) -> String {
    format!("{:?}", cfg.hooks)
}

/// Initial provisioning: runs `.agents/setup` exactly until it succeeds once.
/// Never invoked by task execution or supervisor restart; an already
/// provisioned orb returns immediately without running setup.
pub fn provision(conn: &Connection, p: &OrbPaths) -> Result<String> {
    let orb = row(conn)?;
    if orb.provision_state == "Provisioned" {
        return Ok("Provisioned (setup already succeeded; not re-run)".into());
    }
    let _lease = acquire_lease(conn, p)?; // no supervisor may run concurrently with setup
    hooks::recover(conn)?;
    let cfg = Config::load(&orb.project_dir)?;
    conn.execute(
        "UPDATE orb SET provision_state = 'Provisioning', updated_at = ?1",
        [now_ms()],
    )?;

    // Environment key before setup runs: the key names the *inputs*. In a
    // sandboxed orb (local worker mode) the host computes the key and owns
    // snapshots, and there is no Docker inside the sandbox.
    let key = if worker::local_mode() {
        None
    } else {
        let image =
            std::env::var("ORBD_WORKER_IMAGE").unwrap_or_else(|_| worker::DEFAULT_IMAGE.into());
        let (pinned, image_id) = docker::resolve_image(&image)?;
        conn.execute(
            "UPDATE worker SET image = coalesce(image, ?1) WHERE id = 1",
            [&pinned],
        )?;
        Some(snapshot::compute(
            &orb.project_dir,
            &image_id,
            &hook_config_text(&cfg),
        )?)
    };

    let res = hooks::run(
        conn,
        p,
        &orb.project_dir,
        HookCall {
            kind: "setup",
            epoch: None,
            timeout_ms: (cfg.hooks.setup.timeout_secs * 1000.0) as i64,
            // Deliberately no secrets: setup output may become a shared snapshot.
            extra_env: vec![("ORB_ID".into(), orb.orb_id.clone())],
        },
    )?;
    let ok = res.ok() || !cfg.hooks.setup.required;
    if !ok {
        conn.execute(
            "UPDATE orb SET provision_state = 'ProvisionFailed', updated_at = ?1",
            [now_ms()],
        )?;
        bail!(
            "setup {} (exit {:?}); orb fails closed — see `orbd status`",
            res.status,
            res.exit_code
        );
    }
    let setup_digest = snapshot::setup_digest(&orb.project_dir)?;
    conn.execute(
        "UPDATE orb SET provision_state = 'Provisioned', provision_source = 'setup', setup_digest = ?1,
           env_key = ?2, updated_at = ?3",
        params![setup_digest, key.as_ref().map(|k| k.key.clone()), now_ms()],
    )?;
    let Some(key) = key else {
        return Ok(format!("Provisioned (setup {})", res.status));
    };
    let manifest = snapshot::plan_manifest(&key, &orb.project_dir);
    let store = ManifestOnlyStore { conn };
    let note = match snapshot::check_not_inside(&manifest, p)
        .and_then(|_| store.publish(&key, &manifest))
    {
        Ok(()) => format!("snapshot manifest planned for {}", key.key),
        Err(e) => format!("no snapshot planned: {e}"),
    };
    Ok(format!("Provisioned (setup {}); {note}", res.status))
}

/// Provisioning satisfied by a restored snapshot: setup is not run.
pub fn mark_restored(conn: &Connection, env_key: &str) -> Result<()> {
    conn.execute(
        "UPDATE orb SET provision_state = 'Provisioned', provision_source = ?1, env_key = ?2, updated_at = ?3
         WHERE provision_state <> 'Provisioned'",
        params![format!("snapshot:{env_key}"), env_key, now_ms()],
    )?;
    Ok(())
}

/// Ask the running supervisor for a warm wake (new activation epoch).
pub fn request_wake(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "UPDATE orb SET wake_seq = wake_seq + 1, updated_at = ?1 WHERE id = 1 RETURNING wake_seq",
        [now_ms()],
        |r| r.get(0),
    )?)
}
