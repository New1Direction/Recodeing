//! File mailbox shared with the containerised worker over a bind mount.
//!
//! Ownership of a job moves only by atomic `rename(2)` of one file:
//!   supervisor writes  inbox/<task>-<token>.json
//!   worker takes it:   inbox/ -> claimed/<task>-<token>@<boot>.json
//!                      (commit point: the job may now run, and the name records
//!                      which worker boot owns it in the same atomic step)
//!   supervisor revokes inbox/ -> revoked/   (only one of the two renames can win)
//!   worker finishes:   outbox/<task>-<token>.json (receipt, atomic write)
//! `fence/<task>` holds the single token currently authorised for a task; the
//! worker re-reads it before running and before publishing a receipt.
use crate::paths::OrbPaths;
use crate::tasks::SpoolView;
use crate::util::{atomic_write, now_ms, sha256_file, sha256_hex};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub task_id: i64,
    pub fence_token: i64,
    pub deadline_at: i64,
    pub supervisor_epoch: i64,
    pub dispatched_at: i64,
    pub payload: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct ArtifactRef {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ReceiptBody {
    pub task_id: i64,
    pub fence_token: i64,
    pub boot_id: String,
    /// succeeded | failed | deadline_exceeded | rejected
    pub status: String,
    pub exit_code: Option<i64>,
    pub detail: Option<String>,
    pub artifacts: Vec<ArtifactRef>,
    pub started_at: Option<i64>,
    pub finished_at: i64,
}

/// On-disk envelope: the body is carried as an opaque string so the digest is
/// computed over exact bytes, not over a re-serialisation.
#[derive(Debug, Serialize, Deserialize)]
struct Envelope {
    body: String,
    sha256: String,
}

#[derive(Debug)]
pub enum ReceiptError {
    Corrupt(String),
    Mismatch(String),
}

pub struct Spool {
    pub p: OrbPaths,
}

impl Spool {
    pub fn new(p: OrbPaths) -> Self {
        Self { p }
    }

    pub fn fence_file(&self, task: i64) -> PathBuf {
        self.p.fence().join(task.to_string())
    }

    pub fn write_fence(&self, task: i64, token: i64) -> Result<()> {
        atomic_write(&self.fence_file(task), token.to_string().as_bytes())
    }

    /// Authorise no token at all for this task (used on requeue / terminal states).
    pub fn revoke_fence(&self, task: i64) -> Result<()> {
        atomic_write(&self.fence_file(task), b"revoked")
    }

    pub fn write_job(&self, job: &Job) -> Result<()> {
        let path = self
            .p
            .job_file(&self.p.inbox(), job.task_id, job.fence_token);
        atomic_write(&path, &serde_json::to_vec(job)?)
    }

    pub fn observe(&self, task: i64, token: i64) -> SpoolView {
        if self.p.job_file(&self.p.outbox(), task, token).exists() {
            return SpoolView::Receipt;
        }
        if let Some((boot_id, _)) = self.claimed_entry(task, token) {
            return SpoolView::Claimed { boot_id };
        }
        if self.p.job_file(&self.p.inbox(), task, token).exists() {
            return SpoolView::InInbox;
        }
        SpoolView::Nothing
    }

    pub fn claimed_entry(&self, task: i64, token: i64) -> Option<(String, PathBuf)> {
        let prefix = format!("{task}-{token}@");
        for e in std::fs::read_dir(self.p.claimed()).ok()?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix(&prefix) {
                return Some((rest.trim_end_matches(".json").to_string(), e.path()));
            }
        }
        None
    }

    /// Ok(true) iff our rename won: the job is provably not started and never will be.
    pub fn revoke_inbox(&self, task: i64, token: i64) -> Result<bool> {
        let from = self.p.job_file(&self.p.inbox(), task, token);
        let to = self.p.job_file(&self.p.revoked(), task, token);
        match std::fs::rename(&from, &to) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn receipt_path(&self, task: i64, token: i64) -> PathBuf {
        self.p.job_file(&self.p.outbox(), task, token)
    }

    /// Every receipt file in the outbox as (task, token, path), including
    /// receipts for stale tokens.
    pub fn outbox_entries(&self) -> Vec<(i64, i64, PathBuf)> {
        let mut out = vec![];
        if let Ok(rd) = std::fs::read_dir(self.p.outbox()) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !name.ends_with(".json") {
                    continue;
                }
                if let Some((t, k)) = name.trim_end_matches(".json").split_once('-')
                    && let (Ok(t), Ok(k)) = (t.parse(), k.parse())
                {
                    out.push((t, k, e.path()));
                }
            }
        }
        out.sort();
        out
    }

    /// Parses and verifies a receipt for exactly (task, token).
    pub fn read_receipt(
        &self,
        path: &Path,
        task: i64,
        token: i64,
    ) -> std::result::Result<ReceiptBody, ReceiptError> {
        let bytes =
            std::fs::read(path).map_err(|e| ReceiptError::Corrupt(format!("unreadable: {e}")))?;
        let env: Envelope = serde_json::from_slice(&bytes)
            .map_err(|e| ReceiptError::Corrupt(format!("envelope: {e}")))?;
        let digest = sha256_hex(env.body.as_bytes());
        if digest != env.sha256 {
            return Err(ReceiptError::Corrupt(format!(
                "checksum mismatch: {} != {}",
                digest, env.sha256
            )));
        }
        let body: ReceiptBody = serde_json::from_str(&env.body)
            .map_err(|e| ReceiptError::Corrupt(format!("body: {e}")))?;
        if body.task_id != task || body.fence_token != token {
            return Err(ReceiptError::Mismatch(format!(
                "receipt names task {} token {}, file is task {task} token {token}",
                body.task_id, body.fence_token
            )));
        }
        if !matches!(
            body.status.as_str(),
            "succeeded" | "failed" | "deadline_exceeded" | "rejected"
        ) {
            return Err(ReceiptError::Corrupt(format!(
                "unknown status {}",
                body.status
            )));
        }
        for a in &body.artifacts {
            validate_artifact_name(&a.name).map_err(|e| ReceiptError::Corrupt(e.to_string()))?;
        }
        Ok(body)
    }

    pub fn staging_dir(&self, task: i64, token: i64) -> PathBuf {
        self.p
            .staging()
            .join(task.to_string())
            .join(token.to_string())
    }

    /// Every artifact the receipt claims must exist in staging with the claimed digest.
    pub fn verify_staged(&self, task: i64, token: i64, arts: &[ArtifactRef]) -> Result<()> {
        let dir = self.staging_dir(task, token);
        for a in arts {
            let path = dir.join(&a.name);
            let got = sha256_file(&path).with_context(|| format!("staged artifact {}", a.name))?;
            if got != a.sha256 {
                bail!("artifact {} digest {} != receipt {}", a.name, got, a.sha256);
            }
        }
        Ok(())
    }

    /// Moves a processed receipt (and the job file) out of the active spool.
    pub fn archive(&self, task: i64, token: i64, dest: &Path) -> Result<()> {
        let r = self.receipt_path(task, token);
        if r.exists() {
            std::fs::rename(&r, self.p.job_file(dest, task, token))?;
        }
        if let Some((_, c)) = self.claimed_entry(task, token) {
            let _ = std::fs::remove_file(c);
        }
        Ok(())
    }

    pub fn quarantine(&self, path: &Path) -> Result<()> {
        let name = path
            .file_name()
            .context("name")?
            .to_string_lossy()
            .into_owned();
        std::fs::rename(
            path,
            self.p.quarantine().join(format!("{}-{name}", now_ms())),
        )?;
        Ok(())
    }
}

pub fn validate_artifact_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name.starts_with('.')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        bail!("invalid artifact name {name:?}");
    }
    Ok(())
}

#[derive(Debug, Deserialize, Clone)]
pub struct Heartbeat {
    pub boot_id: String,
    pub at: i64,
    pub pid: i64,
    pub busy: Option<String>,
}

pub fn read_heartbeat(p: &OrbPaths) -> Option<Heartbeat> {
    let tmpfs = Path::new("/run/orb/heartbeat.json");
    let bytes = std::fs::read(tmpfs)
        .ok()
        .or_else(|| std::fs::read(p.worker_state().join("heartbeat.json")).ok())?;
    serde_json::from_slice(&bytes).ok()
}

/// Promote verified staged artifacts to `artifacts/<task>/`. Idempotent: an
/// existing final file with the recorded digest is left alone, so a crash at
/// any point is repaired by running it again.
pub fn promote(p: &OrbPaths, task: i64, token: i64, arts: &[ArtifactRef]) -> Result<()> {
    let spool = Spool::new(p.clone());
    let src_dir = spool.staging_dir(task, token);
    let dst_dir = p.artifacts().join(task.to_string());
    std::fs::create_dir_all(&dst_dir)?;
    for (i, a) in arts.iter().enumerate() {
        validate_artifact_name(&a.name)?;
        let dst = dst_dir.join(&a.name);
        if dst.exists() && sha256_file(&dst)? == a.sha256 {
            continue;
        }
        let src = src_dir.join(&a.name);
        let got = sha256_file(&src).with_context(|| format!("staged {}", src.display()))?;
        if got != a.sha256 {
            bail!("staged artifact {} changed after commit", a.name);
        }
        let tmp = dst_dir.join(format!(".tmp-{}-{}", a.name, crate::util::nonce()));
        let _ = std::fs::remove_file(&tmp);
        if std::fs::hard_link(&src, &tmp).is_err() {
            std::fs::copy(&src, &tmp).with_context(|| format!("copy staged {}", src.display()))?;
        }
        if let Err(e) = std::fs::rename(&tmp, &dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("promote {}", dst.display()));
        }
        if i == 0 && arts.len() > 1 {
            crate::crash::point("complete.mid_promotion");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spool() -> (tempdir::TempDir, Spool) {
        let d = tempdir::TempDir::new();
        let p = OrbPaths::new(&d.0);
        p.ensure().unwrap();
        (d, Spool::new(p))
    }

    mod tempdir {
        pub struct TempDir(pub std::path::PathBuf);
        impl TempDir {
            pub fn new() -> Self {
                let p = std::env::temp_dir().join(format!("orbd-test-{}", crate::util::nonce()));
                std::fs::create_dir_all(&p).unwrap();
                TempDir(p)
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn write_receipt(s: &Spool, body: &ReceiptBody, tamper: Option<&str>) -> PathBuf {
        let b = serde_json::to_string(body).unwrap();
        let env = serde_json::json!({"body": b, "sha256": sha256_hex(b.as_bytes())});
        let mut txt = env.to_string();
        if let Some(t) = tamper {
            txt = match t {
                "truncate" => txt[..txt.len() / 2].to_string(),
                "flip" => txt.replacen("succeeded", "succeedeX", 1),
                _ => t.to_string(),
            };
        }
        let path = s.receipt_path(body.task_id, body.fence_token);
        std::fs::write(&path, txt).unwrap();
        path
    }

    fn body(task: i64, token: i64) -> ReceiptBody {
        ReceiptBody {
            task_id: task,
            fence_token: token,
            boot_id: "b".into(),
            status: "succeeded".into(),
            exit_code: Some(0),
            detail: None,
            artifacts: vec![],
            started_at: Some(1),
            finished_at: 2,
        }
    }

    #[test]
    fn corrupt_receipts_are_rejected() {
        let (_d, s) = spool();
        let ok = write_receipt(&s, &body(1, 7), None);
        assert!(s.read_receipt(&ok, 1, 7).is_ok());
        for t in [
            "truncate",
            "flip",
            "",
            "{\"body\":\"{}\",\"sha256\":\"00\"}",
        ] {
            let p = write_receipt(&s, &body(1, 7), Some(t));
            assert!(
                matches!(s.read_receipt(&p, 1, 7), Err(ReceiptError::Corrupt(_))),
                "tamper {t:?} accepted"
            );
        }
        // A well-formed receipt for a different token never authorises this one.
        let p = write_receipt(&s, &body(1, 6), None);
        assert!(matches!(
            s.read_receipt(&p, 1, 7),
            Err(ReceiptError::Mismatch(_))
        ));
        let mut evil = body(1, 7);
        evil.artifacts.push(ArtifactRef {
            name: "../../etc/passwd".into(),
            sha256: "x".into(),
            size: 1,
        });
        let p = write_receipt(&s, &evil, None);
        assert!(matches!(
            s.read_receipt(&p, 1, 7),
            Err(ReceiptError::Corrupt(_))
        ));
    }

    #[test]
    fn revoke_and_worker_take_are_mutually_exclusive() {
        let (_d, s) = spool();
        let job = Job {
            task_id: 3,
            fence_token: 9,
            deadline_at: 0,
            supervisor_epoch: 1,
            dispatched_at: 0,
            payload: serde_json::json!({}),
        };
        s.write_job(&job).unwrap();
        assert_eq!(s.observe(3, 9), SpoolView::InInbox);
        // Worker wins the race.
        std::fs::rename(
            s.p.job_file(&s.p.inbox(), 3, 9),
            s.p.claimed().join("3-9@bootA.json"),
        )
        .unwrap();
        assert!(!s.revoke_inbox(3, 9).unwrap());
        assert_eq!(
            s.observe(3, 9),
            SpoolView::Claimed {
                boot_id: "bootA".into()
            }
        );
        // Supervisor wins the race on another job.
        let job2 = Job {
            fence_token: 10,
            ..job
        };
        s.write_job(&job2).unwrap();
        assert!(s.revoke_inbox(3, 10).unwrap());
        assert!(
            std::fs::rename(
                s.p.job_file(&s.p.inbox(), 3, 10),
                s.p.claimed().join("3-10@bootA.json")
            )
            .is_err()
        );
        assert_eq!(s.observe(3, 10), SpoolView::Nothing);
    }

    #[test]
    fn promotion_is_idempotent_and_digest_checked() {
        let (_d, s) = spool();
        let dir = s.staging_dir(5, 2);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "alpha").unwrap();
        let a = ArtifactRef {
            name: "a.txt".into(),
            sha256: sha256_hex(b"alpha"),
            size: 5,
        };
        promote(&s.p, 5, 2, std::slice::from_ref(&a)).unwrap();
        promote(&s.p, 5, 2, std::slice::from_ref(&a)).unwrap();
        assert_eq!(
            std::fs::read_to_string(s.p.artifacts().join("5/a.txt")).unwrap(),
            "alpha"
        );
        std::fs::write(dir.join("b.txt"), "tampered").unwrap();
        let b = ArtifactRef {
            name: "b.txt".into(),
            sha256: sha256_hex(b"beta"),
            size: 4,
        };
        assert!(s.verify_staged(5, 2, std::slice::from_ref(&b)).is_err());
        assert!(promote(&s.p, 5, 2, &[b]).is_err());
        assert!(!s.p.artifacts().join("5/b.txt").exists());
    }
}
