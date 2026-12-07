use std::path::{Path, PathBuf};

/// On-disk layout of one orb's control-plane state. Everything here is
/// workspace/runtime data and is excluded from reusable prepared environments.
#[derive(Clone, Debug)]
pub struct OrbPaths {
    pub root: PathBuf,
}

impl OrbPaths {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }
    pub fn db(&self) -> PathBuf {
        self.root.join("orb.db")
    }
    pub fn supervisor_lock(&self) -> PathBuf {
        self.root.join("supervisor.lock")
    }
    pub fn spool(&self) -> PathBuf {
        self.root.join("spool")
    }
    pub fn inbox(&self) -> PathBuf {
        self.spool().join("inbox")
    }
    pub fn claimed(&self) -> PathBuf {
        self.spool().join("claimed")
    }
    pub fn outbox(&self) -> PathBuf {
        self.spool().join("outbox")
    }
    pub fn revoked(&self) -> PathBuf {
        self.spool().join("revoked")
    }
    pub fn fence(&self) -> PathBuf {
        self.spool().join("fence")
    }
    pub fn staging(&self) -> PathBuf {
        self.spool().join("staging")
    }
    pub fn done(&self) -> PathBuf {
        self.spool().join("done")
    }
    pub fn quarantine(&self) -> PathBuf {
        self.spool().join("quarantine")
    }
    pub fn ledger(&self) -> PathBuf {
        self.spool().join("ledger")
    }
    pub fn worker_state(&self) -> PathBuf {
        self.spool().join("worker")
    }
    pub fn worker_code(&self) -> PathBuf {
        self.root.join("worker-code")
    }
    pub fn artifacts(&self) -> PathBuf {
        self.root.join("artifacts")
    }
    pub fn hook_logs(&self) -> PathBuf {
        self.root.join("hooks")
    }
    pub fn services(&self) -> PathBuf {
        self.root.join("services")
    }
    /// Ephemeral runtime credentials. Never part of any snapshot.
    pub fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }

    pub fn all_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.root.clone(),
            self.spool(),
            self.inbox(),
            self.claimed(),
            self.outbox(),
            self.revoked(),
            self.fence(),
            self.staging(),
            self.done(),
            self.quarantine(),
            self.ledger(),
            self.worker_state(),
            self.worker_code(),
            self.artifacts(),
            self.hook_logs(),
            self.services(),
            self.runtime(),
        ]
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        for d in self.all_dirs() {
            std::fs::create_dir_all(&d)?;
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(self.runtime(), std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    pub fn job_file(&self, dir: &Path, task_id: i64, token: i64) -> PathBuf {
        dir.join(format!("{task_id}-{token}.json"))
    }
}
