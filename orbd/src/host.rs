//! Host control plane (Spike 002): many sandboxed orbs on one machine.
//!
//! * Each orb is one Docker container built from a base template image (or a
//!   snapshot of one), with resource limits, on a private bridge network.
//! * Inside, `orbd agent` runs the per-orb supervisor (`orbd up`) with the
//!   worker as a local process. The orb's durable task state stays in its own
//!   SQLite file on a host bind mount, so the host can read it and it never
//!   enters a snapshot.
//! * Snapshots are `docker commit`s of a stopped orb right after a successful
//!   `.agents/setup`, before resume or any credential, keyed by the
//!   content-addressed environment key.
//! * Lifecycle: create, start, stop (cold), suspend (freeze), wake, destroy.
use crate::agent::PROVISION_ONLY;
use crate::config::Config;
use crate::crash;
use crate::docker::{self, docker};
use crate::paths::OrbPaths;
use crate::procs;
use crate::snapshot;
use crate::util::{atomic_write, nonce, now_ms};
use crate::{db, orb, tasks};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::fs::File;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const HOST_MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_host",
        include_str!("../migrations/host/0001_host.sql"),
    ),
    (
        "0002_agent",
        include_str!("../migrations/host/0002_agent.sql"),
    ),
    (
        "0003_validation",
        include_str!("../migrations/host/0003_validation.sql"),
    ),
    (
        "0004_runners",
        include_str!("../migrations/host/0004_runners.sql"),
    ),
    (
        "0005_threads",
        include_str!("../migrations/host/0005_threads.sql"),
    ),
    (
        "0006_services",
        include_str!("../migrations/host/0006_services.sql"),
    ),
    (
        "0007_engines",
        include_str!("../migrations/host/0007_engines.sql"),
    ),
    (
        "0008_knowledge",
        include_str!("../migrations/host/0008_knowledge.sql"),
    ),
    (
        "0009_projects_proof",
        include_str!("../migrations/host/0009_projects_proof.sql"),
    ),
    (
        "0010_pilot",
        include_str!("../migrations/host/0010_pilot.sql"),
    ),
    (
        "0011_steering",
        include_str!("../migrations/host/0011_steering.sql"),
    ),
    (
        "0012_model_retry",
        include_str!("../migrations/host/0012_model_retry.sql"),
    ),
    (
        "0013_isolation",
        include_str!("../migrations/host/0013_isolation.sql"),
    ),
    (
        "0014_workbench_commands",
        include_str!("../migrations/host/0014_workbench_commands.sql"),
    ),
    (
        "0015_goals",
        include_str!("../migrations/host/0015_goals.sql"),
    ),
    (
        "0016_workbench_setup",
        include_str!("../migrations/host/0016_workbench_setup.sql"),
    ),
    (
        "0017_installation",
        include_str!("../migrations/host/0017_installation.sql"),
    ),
];
pub const NETWORK: &str = crate::isolation::NETWORK;
/// Model-provider credentials: host-only, used by the gateway, never sent to orbs.
pub const HOST_CREDENTIALS: &[&str] =
    &["OPENROUTER_API_KEY", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"];
pub const SNAPSHOT_REPO: &str = "orbd-snapshot";

/// Orb base template. Built per host uid/gid so bind-mounted state stays
/// owned by the host user; passwordless sudo like an Amp orb.
pub const BASE_DOCKERFILE: &str = r#"FROM oven/bun:1-debian
ARG ORB_UID=1000
ARG ORB_GID=1000
RUN apt-get update \
 && apt-get install -y --no-install-recommends sudo git ca-certificates curl procps \
 && rm -rf /var/lib/apt/lists/* \
 && (getent group "$ORB_GID" >/dev/null || groupadd -g "$ORB_GID" orb) \
 && useradd -o -u "$ORB_UID" -g "$ORB_GID" -d /home/orb -M -s /bin/bash orb \
 && mkdir -p /home/orb /workspace/project /orb/state /run/orb /opt/orbd \
 && chown "$ORB_UID:$ORB_GID" /home/orb /workspace /workspace/project /orb \
 && echo 'ALL ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/orb && chmod 0440 /etc/sudoers.d/orb
ENV HOME=/home/orb
WORKDIR /workspace/project
"#;

#[derive(Debug, Clone, Copy)]
pub struct Size {
    pub name: &'static str,
    pub cpus: &'static str,
    pub memory: &'static str,
    pub pids: &'static str,
}

pub const SIZES: &[Size] = &[
    Size {
        name: "small",
        cpus: "1",
        memory: "1g",
        pids: "512",
    },
    Size {
        name: "medium",
        cpus: "2",
        memory: "2g",
        pids: "1024",
    },
    Size {
        name: "large",
        cpus: "4",
        memory: "4g",
        pids: "2048",
    },
];

pub fn size(name: &str) -> Result<Size> {
    SIZES
        .iter()
        .copied()
        .find(|s| s.name == name)
        .with_context(|| {
            format!(
                "unknown size {name}; one of {:?}",
                SIZES.iter().map(|s| s.name).collect::<Vec<_>>()
            )
        })
}

pub struct Host {
    pub home: PathBuf,
    pub conn: Connection,
    pending_source_url: std::cell::RefCell<Option<String>>,
    pending_project: std::cell::RefCell<Option<String>>,
}

pub fn is_url(s: &str) -> bool {
    s.contains("://") || (s.starts_with("git@") && s.contains(':'))
}

pub fn idle_stop_secs_from_env() -> Option<u64> {
    std::env::var("ORBD_IDLE_STOP_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
}

#[derive(Debug, Clone, Serialize)]
pub struct OrbRec {
    pub name: String,
    pub orb_id: String,
    pub state: String,
    pub step: String,
    pub size: String,
    pub repo: String,
    pub repo_commit: Option<String>,
    pub image: Option<String>,
    pub env_key: Option<String>,
    pub env_cacheable: Option<bool>,
    pub restored_from: Option<String>,
    pub container_name: String,
    pub container_id: Option<String>,
    pub state_dir: String,
    pub source_url: Option<String>,
    #[serde(skip)]
    pub portal_token: String,
    pub error: Option<String>,
}

fn rec(r: &rusqlite::Row) -> rusqlite::Result<OrbRec> {
    Ok(OrbRec {
        name: r.get("name")?,
        orb_id: r.get("orb_id")?,
        state: r.get("state")?,
        step: r.get("step")?,
        size: r.get("size")?,
        repo: r.get("repo")?,
        repo_commit: r.get("repo_commit")?,
        image: r.get("image")?,
        env_key: r.get("env_key")?,
        env_cacheable: r.get::<_, Option<i64>>("env_cacheable")?.map(|v| v != 0),
        restored_from: r.get("restored_from")?,
        container_name: r.get("container_name")?,
        container_id: r.get("container_id")?,
        state_dir: r.get("state_dir")?,
        source_url: r.get("source_url")?,
        portal_token: r.get("portal_token")?,
        error: r.get("error")?,
    })
}

pub fn validate_name(name: &str) -> Result<()> {
    crate::config::validate_service_name(name).map_err(|_| {
        anyhow::anyhow!("invalid orb name {name:?}: lowercase letters, digits, hyphens; start alphanumeric; max 32")
    })?;
    if name.contains("--") {
        bail!("orb names may not contain '--' (reserved for portal host names)");
    }
    Ok(())
}

/// Holds a per-orb lifecycle lock; released when dropped (or if we die).
pub struct OrbLock(#[allow(dead_code)] File);

impl Host {
    pub fn default_home() -> PathBuf {
        std::env::var("ORBD_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".orbd")
            })
    }

    pub fn open(home: &Path) -> Result<Host> {
        std::fs::create_dir_all(home.join("orbs"))?;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))?;
        let conn = db::open_with(&home.join("host.db"), HOST_MIGRATIONS)?;
        Ok(Host {
            home: home.to_path_buf(),
            conn,
            pending_source_url: std::cell::RefCell::new(None),
            pending_project: std::cell::RefCell::new(None),
        })
    }

    pub fn event(&self, orb: &str, event: &str, detail: &str) {
        let _ = self.conn.execute(
            "INSERT INTO host_events (at, orb, event, detail) VALUES (?1, ?2, ?3, ?4)",
            params![now_ms(), orb, event, detail],
        );
    }

    pub fn get(&self, name: &str) -> Result<Option<OrbRec>> {
        Ok(self
            .conn
            .query_row("SELECT * FROM orbs WHERE name = ?1", [name], rec)
            .optional()?)
    }

    pub fn must(&self, name: &str) -> Result<OrbRec> {
        self.get(name)?
            .with_context(|| format!("no orb named {name}"))
    }

    pub fn list(&self) -> Result<Vec<OrbRec>> {
        let mut st = self
            .conn
            .prepare("SELECT * FROM orbs ORDER BY created_at")?;
        let v = st
            .query_map([], rec)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    fn set(&self, name: &str, col: &str, val: &dyn rusqlite::ToSql) -> Result<()> {
        self.conn.execute(
            &format!("UPDATE orbs SET {col} = ?1, updated_at = ?2 WHERE name = ?3"),
            params![val, now_ms(), name],
        )?;
        Ok(())
    }

    pub fn lock(&self, name: &str) -> Result<OrbLock> {
        let path = self.home.join("orbs").join(format!("{name}.lock"));
        let deadline = now_ms() + 120_000;
        loop {
            if let Some(f) = procs::try_flock(&path)? {
                return Ok(OrbLock(f));
            }
            if now_ms() > deadline {
                bail!("orb {name} is locked by another lifecycle operation");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn orb_paths(&self, r: &OrbRec) -> OrbPaths {
        OrbPaths::new(&r.state_dir)
    }

    /// Opens the orb's own SQLite state (shared with the in-sandbox supervisor).
    pub fn orb_db(&self, r: &OrbRec) -> Result<Connection> {
        orb::open(&self.orb_paths(r))
    }

    // -----------------------------------------------------------------------
    // Templates

    pub fn ensure_network(&self) -> Result<()> {
        crate::isolation::ensure()?;
        Ok(())
    }

    /// Builds (once) and returns (tag, immutable image id) of the base template.
    pub fn ensure_base_image(&self) -> Result<(String, String)> {
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        let digest = crate::util::sha256_hex(format!("{BASE_DOCKERFILE}{uid}:{gid}").as_bytes());
        let tag = format!("orbd-base:{}", &digest[..12]);
        if docker(&["image", "inspect", &tag]).is_err() {
            eprintln!("orbd: building base template {tag} (first use only)");
            let mut child = Command::new("docker")
                .args(["build", "-q", "-t", &tag, "--label", "orbd.base=1"])
                .arg(format!("--build-arg=ORB_UID={uid}"))
                .arg(format!("--build-arg=ORB_GID={gid}"))
                .arg("-")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?;
            std::io::Write::write_all(
                &mut child.stdin.take().unwrap(),
                BASE_DOCKERFILE.as_bytes(),
            )?;
            if !child.wait()?.success() {
                bail!("base image build failed");
            }
        }
        let id = docker(&["image", "inspect", "--format", "{{.Id}}", &tag])?;
        Ok((tag, id))
    }

    // -----------------------------------------------------------------------
    // Snapshots

    pub fn lookup_snapshot(&self, key: &str) -> Result<Option<(String, String)>> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT image, image_id FROM snapshots WHERE env_key = ?1 AND expires_at > ?2",
                params![key, now_ms()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        // The registry row is only valid while the image still exists.
        Ok(row.filter(|(image, _)| docker(&["image", "inspect", image]).is_ok()))
    }

    fn publish_snapshot(&self, r: &OrbRec, key: &snapshot::EnvKey) -> Result<String> {
        let cid = r.container_id.as_deref().context("no container")?;
        let tag = format!(
            "{SNAPSHOT_REPO}:{}",
            &key.key.trim_start_matches("sha256:")[..16]
        );
        docker(&[
            "commit",
            "--change",
            &format!("LABEL orbd.snapshot={}", key.key),
            "--change",
            "LABEL orbd.orb=",
            cid,
            &tag,
        ])?;
        if let Err(e) = audit_image(&tag) {
            let _ = docker(&["rmi", &tag]);
            bail!("snapshot rejected by credential audit: {e:#}");
        }
        let image_id = docker(&["image", "inspect", "--format", "{{.Id}}", &tag])?;
        self.conn.execute(
            "INSERT INTO snapshots (env_key, image, image_id, source_orb, components, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(env_key) DO UPDATE SET image = ?2, image_id = ?3, source_orb = ?4, created_at = ?6, expires_at = ?7",
            params![key.key, tag, image_id, r.name, serde_json::to_string(&key.components)?, now_ms(),
                    now_ms() + snapshot::SNAPSHOT_TTL_MS],
        )?;
        Ok(tag)
    }

    pub fn delete_snapshot(&self, key_or_prefix: &str) -> Result<usize> {
        let mut st = self.conn.prepare(
            "SELECT env_key, image FROM snapshots WHERE env_key LIKE ?1 || '%' OR image = ?1",
        )?;
        let rows: Vec<(String, String)> = st
            .query_map([key_or_prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (key, image) in &rows {
            let _ = docker(&["rmi", image]);
            self.conn
                .execute("DELETE FROM snapshots WHERE env_key = ?1", [key])?;
        }
        Ok(rows.len())
    }

    pub fn gc_snapshots(&self) -> Result<usize> {
        let mut st = self
            .conn
            .prepare("SELECT env_key FROM snapshots WHERE expires_at <= ?1")?;
        let keys: Vec<String> = st
            .query_map([now_ms()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for k in &keys {
            self.delete_snapshot(k)?;
        }
        Ok(keys.len())
    }

    /// Stop `Running` orbs that have had no activity for at least `idle_secs` and no active runs.
    pub fn stop_idle_orbs(&self, idle_secs: u64) -> Result<usize> {
        let cutoff = now_ms() - (idle_secs as i64).saturating_mul(1000);
        let mut st = self.conn.prepare(
            "SELECT o.name FROM orbs o
             WHERE o.state = 'Running'
               AND o.updated_at <= ?1
               AND NOT EXISTS (
                   SELECT 1 FROM agent_runs r
                   WHERE r.orb = o.name
                     AND (r.state IN ('Running','AwaitingApproval','Verifying','Paused') OR r.updated_at > ?1)
               )",
        )?;
        let names: Vec<String> = st
            .query_map([cutoff], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(st);
        let mut stopped = 0usize;
        for name in names {
            if self.stop(&name).is_ok() {
                self.event(&name, "idle_stopped", &format!("idle>{idle_secs}s"));
                stopped += 1;
            }
        }
        Ok(stopped)
    }

    // -----------------------------------------------------------------------
    // Lifecycle

    /// Create (or resume an interrupted create of) an orb. Every step is
    /// recorded before moving on, so a crash at any point resumes here.
    /// Create from a local path or a git URL (https://github.com/..., git@..., file://...).
    /// URLs are cloned into a host cache first; the orb's `origin` is the URL.
    pub fn create_from(
        &self,
        name: &str,
        source: &str,
        git_ref: Option<&str>,
        size_name: &str,
        use_snapshots: bool,
        allow_egress: &[String],
    ) -> Result<OrbRec> {
        if !is_url(source) {
            return self.create(
                name,
                Path::new(source),
                size_name,
                use_snapshots,
                allow_egress,
            );
        }
        validate_name(name)?;
        let cache = self.home.join("repos").join(
            &crate::util::sha256_hex(format!("{source}#{}", git_ref.unwrap_or("")).as_bytes())
                [..16],
        );
        if cache.join(".git").exists() {
            let st = Command::new("git")
                .arg("-C")
                .arg(&cache)
                .args(["fetch", "-q", "origin"])
                .status()?;
            if !st.success() {
                bail!("git fetch {source} failed");
            }
            let target = git_ref
                .map(|r| format!("origin/{r}"))
                .unwrap_or_else(|| "origin/HEAD".into());
            let st = Command::new("git")
                .arg("-C")
                .arg(&cache)
                .args(["reset", "-q", "--hard", &target])
                .status()?;
            if !st.success() {
                bail!("git reset to {target} failed");
            }
        } else {
            std::fs::create_dir_all(cache.parent().unwrap())?;
            let mut c = Command::new("git");
            c.args(["clone", "-q"]);
            if let Some(r) = git_ref {
                c.args(["--branch", r]);
            }
            let st = c
                .arg(source)
                .arg(&cache)
                .env("GIT_TERMINAL_PROMPT", "0")
                .status()?;
            if !st.success() {
                bail!("git clone {source} failed");
            }
        }
        self.pending_source_url.replace(Some(source.to_string()));
        let r = self.create(name, &cache, size_name, use_snapshots, allow_egress);
        self.pending_source_url.replace(None);
        r
    }

    pub fn create(
        &self,
        name: &str,
        repo: &Path,
        size_name: &str,
        use_snapshots: bool,
        allow_egress: &[String],
    ) -> Result<OrbRec> {
        validate_name(name)?;
        let sz = size(size_name)?;
        let _lock = self.lock(name)?;
        let repo = repo
            .canonicalize()
            .with_context(|| format!("repo {}", repo.display()))?;
        let r = match self.get(name)? {
            Some(r) if r.step == "Started" => bail!("orb {name} already exists ({})", r.state),
            Some(r) if r.state == "Failed" => bail!(
                "orb {name} failed ({}); destroy it first",
                r.error.unwrap_or_default()
            ),
            Some(r) => {
                eprintln!(
                    "orbd: resuming interrupted create of {name} at step {}",
                    r.step
                );
                r
            }
            None => {
                let state_dir = self.home.join("orbs").join(name).join("state");
                self.conn.execute(
                    "INSERT INTO orbs (name, orb_id, state, step, size, repo, container_name, state_dir, portal_token,
                       created_at, updated_at) VALUES (?1, ?2, 'Creating', 'Registered', ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![name, format!("{name}-{}", &nonce()[..6]), sz.name, repo.to_string_lossy(),
                            format!("orbd-{name}"), state_dir.to_string_lossy(), nonce(), now_ms()],
                )?;
                let url = self.pending_source_url.borrow().clone();
                self.conn.execute(
                    "UPDATE orbs SET source_url = ?1, project = ?2 WHERE name = ?3",
                    params![url, self.pending_project.borrow().clone(), name],
                )?;
                self.event(
                    name,
                    "registered",
                    &url.unwrap_or_else(|| repo.to_string_lossy().into_owned()),
                );
                self.must(name)?
            }
        };
        // A killed create may have provisioned successfully without withdrawing
        // its setup grant. Retire it on recovery before any snapshot/start.
        self.conn.execute("UPDATE egress_grants SET state = 'Revoked' WHERE orb = ?1 AND granted_by = 'setup' AND state = 'Active'", [name])?;
        crate::egress::withdraw(self, &r)?;
        let mut r = r;
        if r.step == "Registered" {
            self.step_create_container(&r, &repo, sz, use_snapshots)?;
            crash::point("host.after_container_create");
            r = self.must(name)?;
        }
        if r.step == "ContainerCreated" {
            if r.restored_from.is_none() {
                self.copy_source(&r, &repo)?;
            }
            self.set(name, "step", &"SourceCopied")?;
            r = self.must(name)?;
        }
        if r.step == "SourceCopied" {
            let grant = if allow_egress.is_empty() {
                None
            } else {
                Some(crate::egress::grant(
                    self,
                    name,
                    None,
                    allow_egress,
                    Some("setup"),
                    "setup",
                    3600,
                )?)
            };
            let result = self.step_provision(&r);
            if result.is_ok() {
                crash::point("host.after_provision");
            }
            if let Some(id) = grant {
                crate::egress::revoke(self, &id)?;
            }
            crate::egress::withdraw(self, &r)?;
            result?;
            r = self.must(name)?;
        }
        if r.step == "Provisioned" {
            let note = if r.restored_from.is_some() {
                "restored from snapshot; nothing to publish".to_string()
            } else if r.env_cacheable == Some(true) && use_snapshots {
                let key = self.env_key_for(&repo, self.project_setup(name, &repo)?.as_deref())?;
                match self.publish_snapshot(&r, &key) {
                    Ok(tag) => format!("published snapshot {tag}"),
                    Err(e) => format!("snapshot not published: {e:#}"),
                }
            } else {
                "environment not cacheable (dirty tree) or snapshots disabled".to_string()
            };
            self.event(name, "snapshot", &note);
            eprintln!("orbd: {note}");
            self.set(name, "step", &"Snapshotted")?;
            r = self.must(name)?;
        }
        if r.step == "Snapshotted" {
            self.start_locked(&r)?;
            // Its own branch, and a record of the instructions it started with.
            let c = crate::contract::init_workspace(self, name)?;
            self.event(
                name,
                "contract",
                &format!(
                    "branch={} digest={} problems={}",
                    c["branch"].as_str().unwrap_or(""),
                    c["digest"].as_str().unwrap_or(""),
                    c["problems"].as_array().map_or(0, |p| p.len())
                ),
            );
            self.set(name, "step", &"Started")?;
        }
        self.must(name)
    }

    fn env_key_for(&self, repo: &Path, project_setup: Option<&str>) -> Result<snapshot::EnvKey> {
        let (_, base_id) = self.ensure_base_image()?;
        let cfg = Config::load(repo)?;
        // A registry-supplied setup is an input of the environment like the
        // repo's own: it is part of the key, so its snapshot is its own.
        let hooks = match project_setup {
            Some(s) => format!(
                "{:?}|project-setup:{}",
                cfg.hooks,
                crate::util::sha256_hex(s.as_bytes())
            ),
            None => format!("{:?}", cfg.hooks),
        };
        snapshot::compute(repo, &base_id, &hooks)
    }

    /// Create an orb for a registered project: its URL and default branch,
    /// and its registry setup when the repository has no `.agents/setup`.
    pub fn create_for_project(
        &self,
        name: &str,
        spec: &crate::projects::Spec,
        git_ref: Option<&str>,
        size_name: &str,
        use_snapshots: bool,
    ) -> Result<OrbRec> {
        if spec.restrictions.network != "restricted" {
            bail!("project requires networking unavailable in the hardened profile");
        }
        self.pending_project.replace(Some(spec.id.clone()));
        let r = self.create_from(
            name,
            &spec.url,
            Some(git_ref.unwrap_or(&spec.default_branch)),
            size_name,
            use_snapshots,
            &spec.restrictions.allow_egress,
        );
        self.pending_project.replace(None);
        r
    }

    /// The registry setup that provisions this orb, if any.
    fn project_setup(&self, name: &str, repo: &Path) -> Result<Option<String>> {
        if repo.join(".agents/setup").exists() {
            return Ok(None);
        }
        let project: Option<String> = self
            .conn
            .query_row("SELECT project FROM orbs WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        let Some(p) = project else { return Ok(None) };
        Ok(crate::projects::get(&self.conn, &p)?
            .and_then(|(s, _)| s.setup)
            .filter(|s| !s.trim().is_empty()))
    }

    fn step_create_container(
        &self,
        r: &OrbRec,
        repo: &Path,
        sz: Size,
        use_snapshots: bool,
    ) -> Result<()> {
        self.ensure_network()?;
        let (base_tag, _) = self.ensure_base_image()?;
        let project_setup = self.project_setup(&r.name, repo)?;
        let key = self.env_key_for(repo, project_setup.as_deref())?;
        let hit = if use_snapshots && key.cacheable {
            self.lookup_snapshot(&key.key)?
        } else {
            None
        };
        let image = hit.as_ref().map(|(img, _)| img.clone()).unwrap_or(base_tag);
        let restored = hit.as_ref().map(|_| key.key.clone());
        let p = OrbPaths::new(&r.state_dir);
        p.ensure()?;
        if let Some(setup) = &project_setup {
            // Runs as the setup hook during provisioning (src/hooks.rs), from
            // the orb's state dir: the workspace stays a clean checkout.
            let path = p.runtime().join("project-setup");
            atomic_write(&path, format!("#!/usr/bin/env bash\n# registry setup for project (orbd host project)\nset -euo pipefail\n{setup}\n").as_bytes())?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
        let exe = std::env::current_exe()?.canonicalize()?;
        let existing = docker::inspect(&r.container_name)?;
        let cid = match existing {
            Some(c) if c.labels.get("orbd.orb").map(String::as_str) == Some(&r.name) => {
                eprintln!(
                    "orbd: adopting container {} created before a crash",
                    &c.id[..12]
                );
                c.id
            }
            Some(c) => bail!(
                "container name {} is taken by an unrelated container {}",
                r.container_name,
                c.id
            ),
            None => {
                let uid = unsafe { libc::getuid() };
                let gid = unsafe { libc::getgid() };
                let mut args: Vec<String> = crate::isolation::container_args()
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                args.insert(0, "create".into());
                args.extend(
                    [
                        "--name",
                        &r.container_name,
                        "--label",
                        &format!("orbd.orb={}", r.name),
                        "--label",
                        "orbd.host=1",
                        "--hostname",
                        &r.name,
                        "--init",
                        "--user",
                        &format!("{uid}:{gid}"),
                        "--network",
                        NETWORK,
                        "--cpus",
                        sz.cpus,
                        "--memory",
                        sz.memory,
                        "--pids-limit",
                        sz.pids,
                        "--tmpfs",
                        "/run/orb:mode=1777",
                        "-v",
                        &format!("{}:/orb/state", p.root.canonicalize()?.display()),
                        "-v",
                        &format!("{}:/opt/orbd/orbd:ro", exe.display()),
                        // Never secrets here: container env is baked into `docker commit` images.
                        "-e",
                        &format!("ORB_NAME={}", r.name),
                        "-e",
                        &format!("ORB_ID={}", r.orb_id),
                        "-e",
                        "ORBD_ORB=/orb/state",
                        "-e",
                        "ORBD_WORKER_MODE=local",
                        "-e",
                        "ORBD_SECRETS_FILE=/orb/state/runtime/secrets.env",
                        "-e",
                        "ORBD_BOOT_ID_FILE=/run/orb/boot_id",
                        "-e",
                        &format!(
                            "ORBD_RESTORED_FROM={}",
                            restored.clone().unwrap_or_default()
                        ),
                        "-e",
                        "HOME=/home/orb",
                        &image,
                        "/opt/orbd/orbd",
                        "agent",
                    ]
                    .into_iter()
                    .map(str::to_string),
                );
                docker(&args.iter().map(String::as_str).collect::<Vec<_>>())?
            }
        };
        crate::isolation::verify_container(&cid, NETWORK)?;
        let commit = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["rev-parse", "HEAD"])
            .output()?;
        self.conn.execute(
            "UPDATE orbs SET step = 'ContainerCreated', container_id = ?1, image = ?2, env_key = ?3, env_cacheable = ?4,
               restored_from = ?5, repo_commit = ?6, updated_at = ?7 WHERE name = ?8",
            params![cid, image, key.key, key.cacheable as i64, restored,
                    String::from_utf8_lossy(&commit.stdout).trim(), now_ms(), r.name],
        )?;
        if let Some(k) = &restored {
            self.conn.execute(
                "UPDATE snapshots SET uses = uses + 1 WHERE env_key = ?1",
                [k],
            )?;
        }
        self.event(
            &r.name,
            "container_created",
            &format!("image={image} restored={}", restored.is_some()),
        );
        Ok(())
    }

    /// Copies a clean clone of the repository's committed HEAD (with .git) into
    /// the sandbox. Uncommitted host changes are deliberately not copied.
    fn copy_source(&self, r: &OrbRec, repo: &Path) -> Result<()> {
        let cid = r.container_id.as_deref().unwrap();
        let tmp = self.home.join("orbs").join(&r.name).join("clone");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        let st = Command::new("git")
            .args(["clone", "-q", "--no-hardlinks"])
            .arg(repo)
            .arg(tmp.join("project"))
            .status()?;
        if !st.success() {
            bail!("git clone {} failed", repo.display());
        }
        let url: Option<String> = self.conn.query_row(
            "SELECT source_url FROM orbs WHERE name = ?1",
            [&r.name],
            |row| row.get(0),
        )?;
        if let Some(url) = url {
            Command::new("git")
                .arg("-C")
                .arg(tmp.join("project"))
                .args(["remote", "set-url", "origin", &url])
                .status()?;
        }
        let mut tar = Command::new("tar")
            .arg("-C")
            .arg(&tmp)
            .args(["-cf", "-", "project"])
            .stdout(Stdio::piped())
            .spawn()?;
        let cp = Command::new("docker")
            .args(["cp", "-", &format!("{cid}:/workspace/")])
            .stdin(tar.stdout.take().unwrap())
            .output()?;
        tar.wait()?;
        if !cp.status.success() {
            bail!("docker cp: {}", String::from_utf8_lossy(&cp.stderr));
        }
        std::fs::remove_dir_all(&tmp)?;
        self.event(&r.name, "source_copied", &r.repo);
        Ok(())
    }

    /// First boot in provision-only mode: the agent creates the orb state, runs
    /// `.agents/setup` (or records the restored snapshot) and exits, leaving a
    /// stopped container that is safe to commit.
    fn step_provision(&self, r: &OrbRec) -> Result<()> {
        ensure_orb_isolation(r)?;
        crate::egress::deliver(self, r)?;
        let cid = r.container_id.as_deref().unwrap();
        let p = self.orb_paths(r);
        let running = docker::inspect(cid)?.is_some_and(|c| c.running);
        if !running {
            atomic_write(&p.root.join(PROVISION_ONLY), b"")?;
            docker(&["start", cid])?;
        }
        let out = Command::new("docker").args(["wait", cid]).output()?;
        let code = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let conn = self.orb_db(r).context("orb state was not created")?;
        let o = orb::row(&conn)?;
        if o.provision_state != "Provisioned" {
            let why = format!(
                "provisioning failed (agent exit {code}); see `orbd host status {}`",
                r.name
            );
            self.set(&r.name, "state", &"Failed")?;
            self.set(&r.name, "error", &why)?;
            self.event(&r.name, "provision_failed", &why);
            bail!("{why}");
        }
        self.set(&r.name, "step", &"Provisioned")?;
        self.event(
            &r.name,
            "provisioned",
            o.provision_source.as_deref().unwrap_or(""),
        );
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Secrets: a host-only store (0600) delivered to an orb's resume hook on
    // every start and wake, whichever process (CLI or portal) performs it.

    fn secrets_path(&self) -> PathBuf {
        self.home.join("secrets.env")
    }

    pub fn secret_name(name: &str) -> Result<String> {
        let full = if name.starts_with(crate::hooks::SECRET_PREFIX) {
            name.to_string()
        } else {
            format!("{}{name}", crate::hooks::SECRET_PREFIX)
        };
        if !full
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            bail!("secret names are UPPER_SNAKE_CASE");
        }
        Ok(full)
    }

    pub fn secrets(&self) -> Vec<(String, String)> {
        std::fs::read_to_string(self.secrets_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                l.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect()
    }

    fn save_secrets(&self, v: &[(String, String)]) -> Result<()> {
        let body: String = v.iter().map(|(k, val)| format!("{k}={val}\n")).collect();
        atomic_write(&self.secrets_path(), body.as_bytes())?;
        std::fs::set_permissions(self.secrets_path(), std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }

    pub fn set_secret(&self, name: &str, value: &str) -> Result<String> {
        let k = Self::secret_name(name)?;
        let bare = k.trim_start_matches(crate::hooks::SECRET_PREFIX);
        if HOST_CREDENTIALS.contains(&bare) {
            bail!(
                "{bare} is a model-provider key; orb secrets are delivered into sandboxes. Use `orbd host credential set {bare}` (host only)"
            );
        }
        if value.contains('\n') {
            bail!("secret values may not contain newlines");
        }
        let mut v: Vec<_> = self
            .secrets()
            .into_iter()
            .filter(|(e, _)| *e != k)
            .collect();
        v.push((k.clone(), value.to_string()));
        self.save_secrets(&v)?;
        Ok(k)
    }

    pub fn unset_secret(&self, name: &str) -> Result<bool> {
        let k = Self::secret_name(name)?;
        let before = self.secrets();
        let v: Vec<_> = before.iter().filter(|(e, _)| *e != k).cloned().collect();
        self.save_secrets(&v)?;
        Ok(v.len() != before.len())
    }

    // -----------------------------------------------------------------------
    // Host credentials (model provider keys). Never delivered to any orb.

    fn credentials_path(&self) -> PathBuf {
        self.home.join("credentials.env")
    }

    pub fn credential(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.credentials_path())
            .ok()?
            .lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string())
    }

    pub fn credential_names(&self) -> Vec<String> {
        std::fs::read_to_string(self.credentials_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, _)| k.to_string()))
            .collect()
    }

    pub fn set_credential(&self, name: &str, value: Option<&str>) -> Result<()> {
        if !HOST_CREDENTIALS.contains(&name) {
            bail!("unknown host credential {name}; one of {HOST_CREDENTIALS:?}");
        }
        if value.is_some_and(|v| v.contains('\n') || v.is_empty()) {
            bail!("credential values must be a single non-empty line");
        }
        let mut lines: Vec<String> = std::fs::read_to_string(self.credentials_path())
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with(&format!("{name}=")))
            .map(str::to_string)
            .collect();
        if let Some(v) = value {
            lines.push(format!("{name}={v}"));
        }
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        atomic_write(&self.credentials_path(), body.as_bytes())?;
        std::fs::set_permissions(
            self.credentials_path(),
            std::fs::Permissions::from_mode(0o600),
        )?;
        Ok(())
    }

    fn write_secrets(&self, r: &OrbRec) -> Result<()> {
        let p = self.orb_paths(r);
        // Store first, then the caller's ORB_SECRET_* environment overrides.
        let mut all = self.secrets();
        for (k, v) in std::env::vars().filter(|(k, _)| k.starts_with(crate::hooks::SECRET_PREFIX)) {
            all.retain(|(e, _)| *e != k);
            all.push((k, v));
        }
        all.retain(|(k, _)| {
            !HOST_CREDENTIALS.contains(&k.trim_start_matches(crate::hooks::SECRET_PREFIX))
        });
        let body: String = all.into_iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let path = p.runtime().join("secrets.env");
        atomic_write(&path, body.as_bytes())?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }

    fn clear_secrets(&self, r: &OrbRec) {
        let _ = std::fs::remove_file(self.orb_paths(r).runtime().join("secrets.env"));
    }

    fn wait_active(&self, r: &OrbRec, after_epoch: i64, secs: u64) -> Result<i64> {
        let cid = r.container_id.as_deref().unwrap();
        let until = now_ms() + secs as i64 * 1000;
        while now_ms() < until {
            if let Ok(conn) = self.orb_db(r) {
                let o = orb::row(&conn)?;
                if o.activation_state == "Active" && o.activation_epoch > after_epoch {
                    return Ok(o.activation_epoch);
                }
            }
            if !docker::inspect(cid)?.is_some_and(|c| c.running) {
                bail!(
                    "orb container exited during activation; see `orbd host status {}`",
                    r.name
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("orb {} did not become active within {secs}s", r.name)
    }

    fn epoch(&self, r: &OrbRec) -> i64 {
        self.orb_db(r)
            .and_then(|c| orb::row(&c))
            .map(|o| o.activation_epoch)
            .unwrap_or(0)
    }

    fn start_locked(&self, r: &OrbRec) -> Result<()> {
        ensure_orb_isolation(r)?;
        crate::egress::deliver(self, r)?;
        let cid = r.container_id.as_deref().context("no container")?;
        let c = docker::inspect(cid)?.context("orb container is gone")?;
        if c.paused {
            self.set(&r.name, "state", &"Suspended")?;
            return self.wake_locked(&self.must(&r.name)?);
        }
        if c.running {
            return Ok(());
        }
        let before = self.epoch(r);
        if let Ok(conn) = self.orb_db(r) {
            conn.execute("UPDATE orb SET desired_state = 'Active' WHERE id = 1", [])?;
        }
        self.write_secrets(r)?;
        docker(&["start", cid])?;
        match self.wait_active(r, before, 120) {
            Ok(epoch) => {
                self.set(&r.name, "state", &"Running")?;
                self.set(&r.name, "error", &rusqlite::types::Null)?;
                self.event(&r.name, "started", &format!("epoch {epoch}"));
                let _ = crate::orbservices::reconcile(self, &r.name);
                Ok(())
            }
            Err(e) => {
                self.set(&r.name, "error", &format!("{e:#}"))?;
                Err(e)
            }
        }
    }

    pub fn start(&self, name: &str) -> Result<()> {
        let _l = self.lock(name)?;
        let r = self.must(name)?;
        match r.state.as_str() {
            "Suspended" => self.wake_locked(&r),
            "Running" | "Stopped" => self.start_locked(&r),
            other => bail!("cannot start orb in state {other}"),
        }
    }

    /// Cold stop: graceful deactivation inside (drain, stop services and
    /// worker), then the container stops. Processes do not survive.
    pub fn stop(&self, name: &str) -> Result<()> {
        let _l = self.lock(name)?;
        let r = self.must(name)?;
        let cid = r.container_id.as_deref().context("no container")?;
        if let Some(c) = docker::inspect(cid)?.filter(|c| c.running) {
            ensure_orb_isolation(&r)?;
            if c.paused {
                docker(&["unpause", cid])?;
            }
            if let Ok(conn) = self.orb_db(&r) {
                conn.execute("UPDATE orb SET desired_state = 'Inactive' WHERE id = 1", [])?;
            }
            docker(&["stop", "-t", "90", cid])?;
        }
        self.clear_secrets(&r);
        crate::egress::withdraw(self, &r)?;
        // Dynamic services die with the container; mark them stopped (desired kept).
        self.conn.execute(
            "UPDATE orb_services SET state = 'Stopped', updated_at = ?1 WHERE orb = ?2",
            params![now_ms(), name],
        )?;
        self.set(name, "state", &"Stopped")?;
        self.event(name, "stopped", "");
        Ok(())
    }

    /// Suspend: freeze every process in the sandbox (cgroup freezer). Memory,
    /// worker and services are kept; runtime credentials are withdrawn.
    pub fn suspend(&self, name: &str) -> Result<()> {
        let _l = self.lock(name)?;
        let r = self.must(name)?;
        if r.state != "Running" {
            bail!("only a Running orb can be suspended (is {})", r.state);
        }
        docker(&["pause", r.container_id.as_deref().unwrap()])?;
        self.clear_secrets(&r);
        crate::egress::withdraw(self, &r)?;
        self.set(name, "state", &"Suspended")?;
        self.conn.execute(
            "UPDATE orb_services SET state = 'Stopped', updated_at = ?1 WHERE orb = ?2",
            params![now_ms(), name],
        )?;
        self.event(name, "suspended", "");
        Ok(())
    }

    fn wake_locked(&self, r: &OrbRec) -> Result<()> {
        ensure_orb_isolation(r)?;
        if r.state == "Stopped" {
            return self.start_locked(r);
        }
        if r.state != "Suspended" {
            return Ok(());
        }
        let before = self.epoch(r);
        self.write_secrets(r)?;
        crate::egress::deliver(self, r)?;
        docker(&["unpause", r.container_id.as_deref().unwrap()])?;
        let conn = self.orb_db(r)?;
        orb::request_wake(&conn)?;
        let epoch = self.wait_active(r, before, 60)?;
        self.set(&r.name, "state", &"Running")?;
        let _ = crate::orbservices::reconcile(self, &r.name);
        self.event(&r.name, "woke", &format!("epoch {epoch}"));
        Ok(())
    }

    pub fn wake(&self, name: &str) -> Result<()> {
        let _l = self.lock(name)?;
        let r = self.must(name)?;
        self.wake_locked(&r)
    }

    pub fn destroy(&self, name: &str) -> Result<()> {
        let _l = self.lock(name)?;
        let r = self.must(name)?;
        crate::egress::withdraw(self, &r)?;
        self.conn.execute(
            "UPDATE egress_grants SET state = 'Revoked' WHERE orb = ?1 AND state = 'Active'",
            [name],
        )?;
        let _ = docker(&["rm", "-f", &r.container_name]);
        if let Some(cid) = &r.container_id {
            let _ = docker(&["rm", "-f", cid]);
        }
        let dir = self.home.join("orbs").join(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("remove {}", dir.display()))?;
        }
        self.conn
            .execute("DELETE FROM orb_services WHERE orb = ?1", [name])?;
        self.conn
            .execute("DELETE FROM orbs WHERE name = ?1", [name])?;
        self.event(name, "destroyed", "");
        Ok(())
    }

    pub fn submit(&self, name: &str, payload: &str, timeout_ms: i64) -> Result<i64> {
        let r = self.must(name)?;
        ensure_orb_isolation(&r)?;
        let conn = self.orb_db(&r)?;
        tasks::submit(&conn, payload, timeout_ms)
    }

    /// Bridge-network address of a running orb.
    pub fn orb_ip(&self, r: &OrbRec) -> Result<String> {
        let cid = r.container_id.as_deref().context("no container")?;
        let ip = docker(&[
            "inspect",
            "-f",
            &format!(
                "{{{{with index .NetworkSettings.Networks \"{NETWORK}\"}}}}{{{{.IPAddress}}}}{{{{end}}}}"
            ),
            cid,
        ])?;
        if !ip.is_empty() && ip != "<no value>" {
            return Ok(ip);
        }
        bail!("orb {} has no address (not running?)", r.name)
    }
}

/// Refuse to publish a snapshot that carries credential material.
///
/// Key-shaped files (`*.pem`, `id_*`, `.env`) inside public package caches
/// (`~/.cargo/registry`, `~/.cargo/git`, `node_modules`) are exempt: they are
/// verbatim registry downloads (crate test vectors and the like), and setup
/// never has secrets. Credential stores (.ssh, .netrc, git/gh/aws/docker
/// credentials, npm auth tokens) are refused everywhere.
pub fn audit_image(image: &str) -> Result<()> {
    let script = r#"find /home /root /workspace -xdev \( \
        -path '*/.ssh/*' -o -name '.netrc' -o -name '.git-credentials' -o -name '.pypirc' \
        -o -path '*/.aws/credentials' -o -path '*/.docker/config.json' -o -path '*/.config/gh/hosts.yml' \
        -o \( \( -name '.env' -o -name '*.pem' -o -name 'id_rsa*' -o -name 'id_ed25519*' \) \
               -a -not \( -path '*/.cargo/registry/*' -o -path '*/.cargo/git/*' -o -path '*/node_modules/*' \) \) \
        -o \( -name '.npmrc' -a -exec grep -q '_authToken' {} \; \) \
      \) -print 2>/dev/null | grep -v '^/workspace/project/.git/' | head -20"#;
    let mut args = vec!["run", "--rm", "--network", "none"];
    args.extend(crate::isolation::container_args());
    args.extend(["--entrypoint", "sh", image, "-c", script]);
    let out = Command::new("docker").args(args).output()?;
    if !out.status.success() {
        bail!(
            "audit could not run: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let found = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !found.is_empty() {
        bail!(
            "credential-like files in image: {}",
            found.replace('\n', ", ")
        );
    }
    Ok(())
}

/// Reconcile the mandatory boundary, quarantining a running Orb on failure.
pub fn ensure_orb_isolation(r: &OrbRec) -> Result<()> {
    let cid = r.container_id.as_deref().context("no container")?;
    let result =
        crate::isolation::ensure().and_then(|_| crate::isolation::verify_container(cid, NETWORK));
    if result.is_err() && docker::inspect(cid)?.is_some_and(|c| c.running && !c.paused) {
        // Quarantine an already-running container if reconciliation fails.
        // Never continue dispatching into a boundary we cannot establish.
        docker(&["pause", cid]).context("failed to quarantine orb after isolation failure")?;
    }
    result
}
