//! Read-only client boundary over the contractor's authoritative journal.
//! No Docker calls, model dispatches, receipt repair, migrations or approvals.
use crate::{coder, util::sha256_hex};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_ARTIFACT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct Event {
    pub seq: i64,
    pub at: i64,
    pub r#type: String,
    pub data: Value,
}

#[derive(Debug, Serialize)]
pub struct EventPage {
    pub run: String,
    pub events: Vec<Event>,
    pub next_cursor: i64,
    pub has_more: bool,
}

/// Open an existing, initialized host. This connection cannot write even if a
/// future reader accidentally issues SQL that mutates state.
pub struct Inspector {
    home: PathBuf,
    conn: Connection,
}

impl Inspector {
    pub fn open(home: &Path) -> Result<Self> {
        let conn =
            Connection::open_with_flags(home.join("host.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        Ok(Self {
            home: home.to_path_buf(),
            conn,
        })
    }

    /// Newest first, bounded to 200 runs. No portal tokens or credentials.
    pub fn runs(&self, limit: usize) -> Result<Vec<Value>> {
        check_limit(limit)?;
        let mut st = self
            .conn
            .prepare("SELECT id FROM agent_runs ORDER BY created_at DESC, id DESC LIMIT ?1")?;
        let ids = st
            .query_map([limit as i64], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.iter()
            .map(|id| coder::load(&self.conn, id).map(run_view))
            .collect()
    }

    pub fn contains(&self, id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_runs WHERE id = ?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn goals(&self) -> Result<Vec<Value>> {
        crate::goals::list(&self.conn)
    }

    pub fn contains_goal(&self, id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM goals WHERE id = ?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn goal(&self, id: &str) -> Result<Value> {
        crate::goals::inspect(&self.conn, &self.home, id)
    }

    pub fn options(&self) -> Result<Value> {
        let mut st = self
            .conn
            .prepare("SELECT name,state,project FROM orbs ORDER BY name LIMIT 200")?;
        let orbs = st.query_map([], |r| Ok(json!({"name":r.get::<_, String>(0)?, "state":r.get::<_, String>(1)?, "project":r.get::<_, Option<String>>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let heartbeat: Option<i64> =
            self.conn
                .query_row("SELECT heartbeat_at FROM agent_lease WHERE id=1", [], |r| {
                    r.get(0)
                })?;
        Ok(
            json!({"orbs":orbs, "host_id":sha256_hex(self.home.canonicalize()?.to_string_lossy().as_bytes()),
            "agentd_heartbeat_at":heartbeat, "observed_at":crate::util::now_ms(),
            "installation":crate::workbench::install::view(&self.conn)?,
            "setup":crate::workbench::setup::view(&self.conn)?}),
        )
    }

    pub fn messages(&self, id: &str, after: i64, limit: usize) -> Result<Value> {
        check_limit(limit)?;
        if after < 0 {
            bail!("after must be nonnegative");
        }
        let run = coder::load(&self.conn, id)?;
        let mut st = self.conn.prepare("SELECT seq,role,content,created_at FROM agent_messages WHERE run_id=?1 AND seq>?2 AND role IN ('user','assistant') AND content IS NOT NULL ORDER BY seq LIMIT ?3")?;
        let mut messages = st.query_map(params![id, after, limit as i64 + 1], |r| Ok(json!({"seq":r.get::<_, i64>(0)?, "role":r.get::<_, String>(1)?, "content":r.get::<_, String>(2)?, "at":r.get::<_, i64>(3)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let has_more = messages.len() > limit;
        messages.truncate(limit);
        // The first stored message also contains generated project instructions.
        // Show the operator's actual goal, not those instructions as their words.
        if let Some(first) = messages
            .first_mut()
            .filter(|m| m["seq"] == 1 && m["role"] == "user")
        {
            first["content"] = run.goal.into();
        }
        let next = messages
            .last()
            .and_then(|m| m["seq"].as_i64())
            .unwrap_or(after);
        let mut st = self.conn.prepare("SELECT id,message,created_at FROM agent_steering WHERE run_id=?1 AND delivered_at IS NULL ORDER BY id LIMIT 200")?;
        let queued = st.query_map([id], |r| Ok(json!({"id":r.get::<_, i64>(0)?, "content":r.get::<_, String>(1)?, "at":r.get::<_, i64>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(
            json!({"run":id,"messages":messages,"queued":queued,"next_cursor":next,"has_more":has_more}),
        )
    }

    pub fn run(&self, id: &str) -> Result<Value> {
        let run = coder::load(&self.conn, id)?;
        let mut result = run_view(run);
        let mut st = self.conn.prepare("SELECT turn, attempt, state, reserved_usd FROM model_calls m WHERE run_id = ?1 AND state IN ('Lost','Failed') AND NOT EXISTS (SELECT 1 FROM model_calls n WHERE n.run_id = m.run_id AND n.turn = m.turn AND n.attempt > m.attempt) ORDER BY turn, attempt")?;
        result["unresolved_model_calls"] = st
            .query_map([id], |r| {
                Ok(json!({
                    "turn": r.get::<_, i64>(0)?, "attempt": r.get::<_, i64>(1)?,
                    "state": r.get::<_, String>(2)?, "reserved_usd": r.get::<_, Option<f64>>(3)?
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into();
        let mut st = self.conn.prepare("SELECT id, state, kind, summary, payload, payload_sha256 FROM agent_approvals WHERE run_id = ?1 ORDER BY created_at, id")?;
        result["approvals"] = st
            .query_map([id], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?, "state": r.get::<_, String>(1)?,
                    "kind": r.get::<_, String>(2)?, "summary": r.get::<_, String>(3)?,
                    "payload": r.get::<_, String>(4)?, "payload_sha256": r.get::<_, String>(5)?
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into();
        Ok(result)
    }

    /// Cursor is exclusive and scoped to this run. Retain each delivered seq;
    /// reconnect with it after transport or server restarts. An empty page
    /// preserves the input cursor. Lookahead makes has_more exact for this read.
    pub fn events(&self, id: &str, after: i64, limit: usize) -> Result<EventPage> {
        check_limit(limit)?;
        if after < 0 {
            bail!("after must be nonnegative");
        }
        coder::load(&self.conn, id)?;
        let mut st = self.conn.prepare("SELECT seq, at, type, data FROM agent_events WHERE run_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3")?;
        let rows = st
            .query_map(params![id, after, limit as i64 + 1], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let has_more = rows.len() > limit;
        let events = rows
            .into_iter()
            .take(limit)
            .map(|(seq, at, ty, data)| {
                Ok(Event {
                    seq,
                    at,
                    r#type: ty,
                    data: serde_json::from_str(&data)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let next_cursor = events.last().map_or(after, |e| e.seq);
        Ok(EventPage {
            run: id.into(),
            events,
            next_cursor,
            has_more,
        })
    }

    /// Read only recorded verification artifacts, never a live working tree.
    /// Anchor hashes to host.db, not a manifest supplied by the workspace.
    /// Missing, corrupt and unavailable evidence are never displayed as passed.
    pub fn evidence(&self, id: &str) -> Result<Value> {
        let run = coder::load(&self.conn, id)?;
        let root = coder::run_dir(&self.home, id);
        let (diff, diff_sha, receipt_sha): (Option<String>, Option<String>, Option<String>) =
            self.conn.query_row(
                "SELECT diff_path, diff_sha256, receipt_sha256 FROM agent_runs WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let artifact = |path: Option<&str>, sha: Option<&str>| -> Value {
            match (path, sha) {
                (Some(path), Some(sha)) => {
                    match read_artifact(Path::new(path), &root).and_then(|bytes| {
                        if sha256_hex(&bytes) != sha {
                            bail!("recorded digest mismatch");
                        }
                        Ok(bytes)
                    }) {
                        Ok(bytes) => {
                            json!({ "available": true, "integrity_ok": true, "sha256": sha, "text": String::from_utf8_lossy(&bytes) })
                        }
                        Err(_) => {
                            json!({ "available": true, "integrity_ok": false, "error": "Evidence missing, unreadable, oversized, outside run directory, or digest mismatch" })
                        }
                    }
                }
                _ => json!({ "available": false, "integrity_ok": null }),
            }
        };
        let mut proof = json!({ "available": false, "integrity_ok": null });
        let row: Option<(String, String, bool)> = self.conn.query_row(
            "SELECT path, manifest_sha256, passed FROM proof_bundles WHERE run_id = ?1 ORDER BY seq DESC LIMIT 1", [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        if let Some((path, sha, passed)) = row {
            let dir = PathBuf::from(path);
            proof = artifact(dir.join("manifest.json").to_str(), Some(&sha));
            proof["recorded_passed"] = passed.into();
            if proof["integrity_ok"] == true {
                let checked = (|| -> Result<Value> {
                    let manifest: Value =
                        serde_json::from_str(proof["text"].as_str().context("manifest text")?)?;
                    let files = manifest["files"].as_array().context("manifest file list")?;
                    if files.is_empty() || files.len() > 200 {
                        bail!("invalid manifest file list");
                    }
                    for file in files {
                        let path = dir.join(file["path"].as_str().context("file path")?);
                        let bytes = read_artifact(&path, &dir)?;
                        if Some(sha256_hex(&bytes).as_str()) != file["sha256"].as_str() {
                            bail!("bundle digest mismatch");
                        }
                    }
                    Ok(manifest)
                })();
                match checked {
                    Ok(manifest) => {
                        proof["manifest"] = manifest;
                    }
                    Err(_) => {
                        proof["integrity_ok"] = false.into();
                        proof["error"] = "Proof file missing, unreadable, oversized, outside bundle, or digest mismatch".into();
                    }
                }
            }
            proof.as_object_mut().unwrap().remove("text");
        }
        let mut st = self.conn.prepare("SELECT seq, passed, in_orb_exit, independent_exit, criteria FROM agent_verifications WHERE run_id = ?1 ORDER BY seq DESC")?;
        let verifications = st.query_map([id], |r| Ok(json!({
            "attempt": r.get::<_, i64>(0)?, "passed": r.get::<_, bool>(1)?,
            "in_orb_exit": r.get::<_, Option<i64>>(2)?, "independent_exit": r.get::<_, Option<i64>>(3)?,
            "criteria": r.get::<_, String>(4)?
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(
            json!({ "run": id, "diff": artifact(diff.as_deref(), diff_sha.as_deref()),
            "receipt": artifact(run.receipt_path.as_deref(), receipt_sha.as_deref()), "proof": proof, "verifications": verifications }),
        )
    }
}

// Explicit projection: adding an internal Run field must not automatically
// publish it through a browser/API (especially credentials or authority).
fn run_view(run: coder::Run) -> Value {
    json!({ "id": run.id, "orb": run.orb, "goal": run.goal, "model": run.model,
        "state": run.state, "state_reason": run.state_reason, "kind": run.kind,
        "base_commit": run.base_commit, "verify_command": run.verify_command,
        "turns": run.turns, "tool_calls": run.tool_calls, "max_turns": run.max_turns,
        "max_usd": run.max_usd, "cost_usd": run.cost_usd,
        "lost_model_calls": run.lost_model_calls, "lost_cost_upper_usd": run.lost_cost_upper_usd,
        "verifications": run.verifications, "engine": run.engine,
        "pause_requested":run.pause_requested,"cancel_requested":run.cancel_requested })
}

fn check_limit(limit: usize) -> Result<()> {
    if !(1..=200).contains(&limit) {
        bail!("limit must be between 1 and 200");
    }
    Ok(())
}

fn read_artifact(path: &Path, root: &Path) -> Result<Vec<u8>> {
    let path = path.canonicalize()?;
    let root = root.canonicalize()?;
    if !path.starts_with(&root) {
        bail!("artifact outside evidence directory");
    }
    let mut bytes = vec![];
    std::fs::File::open(path)?
        .take(MAX_ARTIFACT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ARTIFACT {
        bail!("artifact too large");
    }
    Ok(bytes)
}
