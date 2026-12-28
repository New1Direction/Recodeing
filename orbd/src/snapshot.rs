//! Future snapshot contract (Spike 001D). Defines the content-addressed
//! environment cache key and the store API; no snapshot data is captured yet.
//!
//! A *prepared environment* is what `.agents/setup` produces from a clean base:
//! installed toolchains, dependency trees, generated files. It may be reused
//! across orbs and users, so it must be a pure function of its inputs and must
//! never contain workspace data or credentials. See docs/snapshot-contract.md.
use crate::paths::OrbPaths;
use crate::util::{now_ms, sha256_file, sha256_hex};
use anyhow::{Context, Result, bail};
use recode_tape::checkout::git_command;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const KEY_SCHEMA: &str = "orbd-env-key/v2-isolated";
pub const SNAPSHOT_TTL_MS: i64 = 72 * 3600 * 1000;

/// Dependency lockfiles that determine what setup installs.
pub const LOCKFILES: &[&str] = &[
    "bun.lock",
    "bun.lockb",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "npm-shrinkwrap.json",
    "Cargo.lock",
    "go.sum",
    "uv.lock",
    "poetry.lock",
    "Pipfile.lock",
    "requirements.txt",
    "Gemfile.lock",
    "composer.lock",
    "mix.lock",
    "flake.lock",
];
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", ".amp", ".venv", "vendor"];

/// Never part of a prepared environment, regardless of what setup touched.
pub const EXCLUDE: &[&str] = &[
    ".git/config",
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "id_rsa*",
    "id_ed25519*",
    ".ssh/",
    ".aws/",
    ".config/gh/",
    ".docker/config.json",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".amp/in/",
    ".amp/portals/",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyComponents {
    pub schema: String,
    /// Git tree id of HEAD: content-addressed, unlike the commit id which also
    /// covers author/time/message.
    pub repo_tree: String,
    pub repo_commit: String,
    /// Uncommitted changes make the environment non-reproducible.
    pub repo_dirty: bool,
    /// sha256 over the setup script bytes plus its mode bits; "absent" if none.
    pub setup_digest: String,
    /// Path (relative to repo root) -> sha256, sorted.
    pub lockfiles: BTreeMap<String, String>,
    /// Immutable image id of the worker base image (sha256:...).
    pub base_image_digest: String,
    /// Digest of the `[hooks]` configuration that shapes setup.
    pub hook_config_digest: String,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvKey {
    pub key: String,
    pub components: KeyComponents,
    pub cacheable: bool,
}

impl KeyComponents {
    /// Canonical encoding: serde_json over a struct with fixed field order and
    /// BTreeMaps, so equal inputs give byte-identical encodings.
    pub fn key(&self) -> String {
        format!("sha256:{}", sha256_hex(&serde_json::to_vec(self).unwrap()))
    }
}

fn git(project: &Path, args: &[&str]) -> Result<String> {
    let out = git_command().arg("-C").arg(project).args(args).output()?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn setup_digest(project: &Path) -> Result<String> {
    let path = project.join(".agents/setup");
    if !path.exists() {
        return Ok("absent".into());
    }
    let mode = std::fs::metadata(&path)?.permissions().mode() & 0o777;
    Ok(sha256_hex(
        format!("{}:{mode:o}", sha256_file(&path)?).as_bytes(),
    ))
}

pub fn find_lockfiles(project: &Path) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![project.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let ft = e.file_type()?;
            if ft.is_dir() && !SKIP_DIRS.contains(&name.as_str()) {
                stack.push(e.path());
            } else if ft.is_file() && LOCKFILES.contains(&name.as_str()) {
                let rel = e
                    .path()
                    .strip_prefix(project)?
                    .to_string_lossy()
                    .into_owned();
                out.insert(rel, sha256_file(&e.path())?);
            }
        }
    }
    Ok(out)
}

pub fn compute(project: &Path, base_image_digest: &str, hook_config: &str) -> Result<EnvKey> {
    let (tree, commit, dirty) = match git(project, &["rev-parse", "HEAD^{tree}"]) {
        Ok(tree) => {
            let commit = git(project, &["rev-parse", "HEAD"])?;
            let status = git(
                project,
                &["status", "--porcelain", "--untracked-files=normal"],
            )?;
            (tree, commit, !status.is_empty())
        }
        Err(_) => ("none".into(), "none".into(), true),
    };
    let components = KeyComponents {
        schema: KEY_SCHEMA.into(),
        repo_tree: tree,
        repo_commit: commit,
        repo_dirty: dirty,
        setup_digest: setup_digest(project)?,
        lockfiles: find_lockfiles(project)?,
        base_image_digest: base_image_digest.into(),
        hook_config_digest: sha256_hex(hook_config.as_bytes()),
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    };
    // The commit id is recorded for humans but excluded from the key: two
    // commits with the same tree prepare the same environment.
    let mut keyed = components.clone();
    keyed.repo_commit = String::new();
    Ok(EnvKey {
        key: keyed.key(),
        cacheable: !dirty && components.repo_tree != "none",
        components,
    })
}

// ---------------------------------------------------------------------------
// Store API (contract only).

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SnapshotManifest {
    pub env_key: String,
    pub components: KeyComponents,
    /// Roots captured from the prepared orb (project checkout, toolchain dirs).
    pub include: Vec<String>,
    /// Patterns never captured (credentials, workspace and control-plane state).
    pub exclude: Vec<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

pub trait SnapshotStore {
    /// Snapshot whose key matches and is unexpired.
    fn lookup(&self, key: &EnvKey) -> Result<Option<SnapshotManifest>>;
    /// Capture a prepared environment. Callers must only publish after setup
    /// succeeded on a clean tree, from a process holding no runtime secrets.
    fn publish(&self, key: &EnvKey, manifest: &SnapshotManifest) -> Result<()>;
    /// Materialise a snapshot into a fresh orb before resume runs.
    fn restore(&self, manifest: &SnapshotManifest, target: &Path) -> Result<()>;
    fn invalidate(&self, key: &str) -> Result<()>;
}

/// Records manifests in SQLite so the contract can be exercised end to end;
/// `publish` stores intent only and `restore` is deliberately unimplemented.
pub struct ManifestOnlyStore<'a> {
    pub conn: &'a Connection,
}

impl SnapshotStore for ManifestOnlyStore<'_> {
    fn lookup(&self, key: &EnvKey) -> Result<Option<SnapshotManifest>> {
        let m: Option<String> = self
            .conn
            .query_row(
                "SELECT manifest FROM env_snapshots WHERE env_key = ?1 AND state = 'Published' AND expires_at > ?2",
                params![key.key, now_ms()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(m.map(|m| serde_json::from_str(&m)).transpose()?)
    }

    fn publish(&self, key: &EnvKey, manifest: &SnapshotManifest) -> Result<()> {
        if !key.cacheable {
            bail!(
                "environment key {} is not cacheable (dirty or unversioned tree)",
                key.key
            );
        }
        check_manifest(manifest)?;
        self.conn.execute(
            "INSERT INTO env_snapshots (env_key, components, manifest, state, created_at, expires_at)
             VALUES (?1, ?2, ?3, 'Planned', ?4, ?5)
             ON CONFLICT(env_key) DO UPDATE SET manifest = ?3, created_at = ?4, expires_at = ?5",
            params![key.key, serde_json::to_string(&key.components)?, serde_json::to_string(manifest)?,
                    manifest.created_at, manifest.expires_at],
        )?;
        Ok(())
    }

    fn restore(&self, _m: &SnapshotManifest, _target: &Path) -> Result<()> {
        bail!("snapshot restore is not implemented in Spike 001 (contract only)")
    }

    fn invalidate(&self, key: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE env_snapshots SET state = 'Invalidated' WHERE env_key = ?1",
            [key],
        )?;
        Ok(())
    }
}

pub fn plan_manifest(key: &EnvKey, project: &Path) -> SnapshotManifest {
    let now = now_ms();
    SnapshotManifest {
        env_key: key.key.clone(),
        components: key.components.clone(),
        include: vec![project.to_string_lossy().into_owned()],
        exclude: EXCLUDE.iter().map(|s| s.to_string()).collect(),
        created_at: now,
        expires_at: now + SNAPSHOT_TTL_MS,
    }
}

/// A manifest may not include control-plane state (tasks, artifacts, runtime
/// credentials) and must carry every mandatory credential exclusion.
pub fn check_manifest(m: &SnapshotManifest) -> Result<()> {
    for e in EXCLUDE {
        if !m.exclude.iter().any(|x| x == e) {
            bail!("manifest is missing mandatory exclusion {e}");
        }
    }
    for inc in &m.include {
        let p = PathBuf::from(inc);
        if p.join("orb.db").exists() || p.join("supervisor.lock").exists() {
            bail!("manifest includes orb control-plane state at {inc}");
        }
        if inc.contains("/.ssh") || inc.contains("/runtime") {
            bail!("manifest includes credential path {inc}");
        }
    }
    Ok(())
}

pub fn check_not_inside(m: &SnapshotManifest, orb: &OrbPaths) -> Result<()> {
    let root = orb.root.canonicalize().context("orb root")?;
    for inc in &m.include {
        let p = PathBuf::from(inc)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(inc));
        if p.starts_with(&root) || root.starts_with(&p) {
            bail!(
                "manifest include {inc} overlaps orb state {}",
                root.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn repo() -> PathBuf {
        let d = std::env::temp_dir().join(format!("orbd-snap-{}", crate::util::nonce()));
        std::fs::create_dir_all(d.join(".agents")).unwrap();
        std::fs::create_dir_all(d.join("app/node_modules/x")).unwrap();
        std::fs::write(d.join(".agents/setup"), "#!/bin/sh\necho hi\n").unwrap();
        std::fs::set_permissions(
            d.join(".agents/setup"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(d.join("app/bun.lock"), "lock-v1").unwrap();
        std::fs::write(d.join("app/node_modules/x/package-lock.json"), "ignored").unwrap();
        let g = |a: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&d)
                    .args(a)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        g(&["init", "-q"]);
        g(&["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"]);
        g(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "x",
        ]);
        d
    }

    #[test]
    fn env_key_is_deterministic_and_sensitive_to_each_input() {
        let d = repo();
        std::fs::write(d.join(".gitignore"), "node_modules\n").unwrap();
        let commit = |m: &str| {
            Command::new("git")
                .arg("-C")
                .arg(&d)
                .args([
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "user.name=t",
                    "commit",
                    "-qam",
                    m,
                ])
                .output()
                .unwrap();
        };
        Command::new("git")
            .arg("-C")
            .arg(&d)
            .args(["add", ".gitignore"])
            .output()
            .unwrap();
        commit("ignore");
        let a = compute(&d, "sha256:img1", "cfg").unwrap();
        let b = compute(&d, "sha256:img1", "cfg").unwrap();
        assert_eq!(a, b);
        assert!(a.cacheable);
        assert_eq!(
            a.components.lockfiles.keys().collect::<Vec<_>>(),
            vec!["app/bun.lock"]
        );
        assert_ne!(
            a.key,
            compute(&d, "sha256:img2", "cfg").unwrap().key,
            "base image"
        );
        assert_ne!(
            a.key,
            compute(&d, "sha256:img1", "cfg2").unwrap().key,
            "hook config"
        );

        // An empty commit changes the commit id but not the tree: same key.
        Command::new("git")
            .arg("-C")
            .arg(&d)
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "e",
            ])
            .output()
            .unwrap();
        let c = compute(&d, "sha256:img1", "cfg").unwrap();
        assert_ne!(a.components.repo_commit, c.components.repo_commit);
        assert_eq!(a.key, c.key);

        // Lockfile change: dirty first (not cacheable), then a new key once committed.
        std::fs::write(d.join("app/bun.lock"), "lock-v2").unwrap();
        let dirty = compute(&d, "sha256:img1", "cfg").unwrap();
        assert!(!dirty.cacheable);
        commit("lock");
        let e = compute(&d, "sha256:img1", "cfg").unwrap();
        assert!(e.cacheable);
        assert_ne!(a.components.lockfiles, e.components.lockfiles);

        // Setup digest covers the executable bit too.
        let before = setup_digest(&d).unwrap();
        std::fs::set_permissions(
            d.join(".agents/setup"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_ne!(before, setup_digest(&d).unwrap());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn manifests_must_exclude_credentials_and_orb_state() {
        let d = repo();
        let k = compute(&d, "sha256:i", "c").unwrap();
        let mut m = plan_manifest(&k, &d);
        check_manifest(&m).unwrap();
        m.exclude.retain(|e| e != ".env");
        assert!(check_manifest(&m).is_err());
        let mut m = plan_manifest(&k, &d);
        m.include.push("/home/user/.ssh".into());
        assert!(check_manifest(&m).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
