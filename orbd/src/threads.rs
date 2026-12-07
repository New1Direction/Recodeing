//! Spike 002C.1: searchable threads and shared knowledge.
//!
//! A thread is the durable record of a unit of work: user requests, model
//! requests/responses (with engine identity), tool calls and results, files
//! and commits, test results, approvals, decisions, and links to other
//! threads and external context. Authoritative state lives in the existing
//! tables (`agent_runs`, `agent_events`, `agent_messages`, `runner_jobs`) and
//! in git; this module maintains a derived FTS5 index whose rows always point
//! back to the authoritative record via `provenance`.
//!
//! Secrets are never indexed: text is passed through `redact` first.
use crate::host::Host;
use crate::util::{now_ms, sha256_hex};
use anyhow::{Context, Result, bail};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeSet;
#[cfg(test)]
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// Mask credential-shaped substrings so they can never enter the search index.
pub fn redact(text: &str) -> String {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    let res = RES.get_or_init(|| {
        [
            r"sk-ant-[A-Za-z0-9_-]{8,}",
            r"sk-or-v1-[A-Za-z0-9]{8,}",
            r"sk-proj-[A-Za-z0-9_-]{8,}",
            r"sk-[A-Za-z0-9]{20,}",
            r"ghp_[A-Za-z0-9]{20,}",
            r"gho_[A-Za-z0-9]{20,}",
            r"github_pat_[A-Za-z0-9_]{20,}",
            r"xox[bpars]-[A-Za-z0-9-]{10,}",
            r"AKIA[0-9A-Z]{16}",
            r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}", // JWT
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
            r#"(?i)(authorization|api[_-]?key|secret|password|passwd|token)"?\s*[:=]\s*"?[A-Za-z0-9._/+\-]{12,}"#,
            r"(?i)bearer\s+[A-Za-z0-9._/+\-]{12,}",
            r"\b[A-Fa-f0-9]{40,}\b", // long hex blobs (keys, not sha-256 which is 64 but also redacted; fine for an index)
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    });
    let mut out = text.to_string();
    for re in res {
        out = re.replace_all(&out, "«redacted»").into_owned();
    }
    out
}

fn excerpt(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut e = n;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    format!("{}…", &s[..e])
}

// ---------------------------------------------------------------------------
// Thread creation and indexing

/// Create a thread row of the given kind if none exists (manual/imported
/// threads for historical work and external context).
pub fn ensure_thread(
    conn: &Connection,
    id: &str,
    kind: &str,
    root: &str,
    title: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO threads (id, kind, root_goal_id, title, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5) ON CONFLICT(id) DO NOTHING",
        params![id, kind, root, excerpt(title, 120), now_ms()],
    )?;
    Ok(())
}

/// Ensure a thread row exists for an agent run (id == run id).
pub fn ensure_agent_thread(conn: &Connection, run_id: &str) -> Result<()> {
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT root_goal_id, goal, orb FROM agent_runs WHERE id = ?1",
            [run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((root, goal, orb)) = row else {
        return Ok(());
    };
    conn.execute(
        "INSERT INTO threads (id, kind, root_goal_id, orb, title, created_at, updated_at)
         VALUES (?1, 'agent', ?2, ?3, ?4, ?5, ?5) ON CONFLICT(id) DO NOTHING",
        params![run_id, root, orb, excerpt(&goal, 120), now_ms()],
    )?;
    Ok(())
}

pub fn doc(
    conn: &Connection,
    thread: &str,
    root: &str,
    source: &str,
    ref_id: Option<&str>,
    at: i64,
    title: &str,
    body: &str,
    prov: Value,
) -> Result<()> {
    conn.execute(
        "INSERT INTO search_docs (thread_id, root_goal_id, source, ref_id, at, title, body, provenance)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(thread_id, source, ref_id) DO UPDATE SET body = ?7, title = ?6, at = ?5, provenance = ?8",
        params![thread, root, source, ref_id, at, redact(&excerpt(title, 200)), redact(body), prov.to_string()],
    )?;
    Ok(())
}

/// Index everything new in a thread's authoritative logs. Idempotent: it
/// advances watermarks and upserts docs, so running it repeatedly is safe.
pub fn reindex(conn: &Connection, run_id: &str) -> Result<usize> {
    ensure_agent_thread(conn, run_id)?;
    let (root, mut iev, mut imsg): (String, i64, i64) = conn.query_row(
        "SELECT root_goal_id, indexed_event, indexed_msg FROM threads WHERE id = ?1",
        [run_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut n = 0;

    // Messages: the conversation (user/assistant/tool).
    let mut st = conn.prepare("SELECT seq, role, content, tool_calls, tool_call_id FROM agent_messages WHERE run_id = ?1 AND seq > ?2 ORDER BY seq")?;
    let msgs: Vec<(i64, String, Option<String>, Option<String>, Option<String>)> = st
        .query_map(params![run_id, imsg], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (seq, role, content, tcs, tcid) in msgs {
        let mut body = content.unwrap_or_default();
        if let Some(t) = &tcs {
            body.push_str("\ntool_calls: ");
            body.push_str(t);
        }
        if !body.trim().is_empty() {
            doc(
                conn,
                run_id,
                &root,
                &format!("message:{role}"),
                Some(&seq.to_string()),
                now_ms(),
                &format!("{role} message"),
                &body,
                json!({ "table": "agent_messages", "run_id": run_id, "seq": seq, "role": role, "tool_call_id": tcid }),
            )?;
            n += 1;
        }
        imsg = imsg.max(seq);
    }
    drop(st);

    // Events: model responses (with engine), tool calls/results, diffs, tests,
    // approvals, verifications, decisions, run lifecycle.
    let mut st = conn.prepare(
        "SELECT seq, at, type, data FROM agent_events WHERE run_id = ?1 AND seq > ?2 ORDER BY seq",
    )?;
    let evs: Vec<(i64, i64, String, String)> = st
        .query_map(params![run_id, iev], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (seq, at, ty, data) in evs {
        let d: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        let body = event_text(&ty, &d);
        if let Some(body) = body {
            doc(
                conn,
                run_id,
                &root,
                &format!("event:{ty}"),
                Some(&seq.to_string()),
                at,
                &ty,
                &body,
                json!({ "table": "agent_events", "run_id": run_id, "seq": seq, "type": ty }),
            )?;
            n += 1;
        }
        iev = iev.max(seq);
    }
    drop(st);

    // Engine identity + status for the thread title/context.
    conn.execute(
        "UPDATE threads SET indexed_event = ?1, indexed_msg = ?2, updated_at = ?3 WHERE id = ?4",
        params![iev, imsg, now_ms(), run_id],
    )?;
    Ok(n)
}

/// Searchable text for an event type (None = not indexed, e.g. pure metadata).
fn event_text(ty: &str, d: &Value) -> Option<String> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    Some(match ty {
        "run_started" => format!(
            "goal: {}\nmodel: {} permissions: {}",
            s(&d["goal"]),
            s(&d["model"]),
            s(&d["permissions"])
        ),
        "model_response" => {
            let calls: Vec<String> = d["tool_calls"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| format!("{}({})", s(&c["name"]), s(&c["arguments"])))
                .collect();
            format!(
                "model turn {} engine {}\n{}\n{}",
                d["turn"],
                d["engine"].as_str().unwrap_or("bun/openrouter"),
                s(&d["content"]),
                calls.join("\n")
            )
        }
        "tool_call" => format!(
            "tool {} [{}] args {}",
            s(&d["name"]),
            s(&d["class"]),
            d["args"]
        ),
        "tool_result" => format!(
            "tool {} result {}: {}",
            s(&d["name"]),
            if d["is_error"] == true { "ERROR" } else { "ok" },
            s(&d["output"])
        ),
        "diff" => format!("changed {} {}", s(&d["path"]), s(&d["patch"])),
        "test_result" => format!(
            "tests {} `{}` exit {} passed {} failed {}",
            s(&d["phase"]),
            s(&d["command"]),
            d["exit_code"],
            d["passed"],
            d["failed"]
        ),
        "verification" => format!(
            "verification #{} passed={} {}",
            d["seq"], d["passed"], d["criteria"]
        ),
        "final_message" => format!("final: {}", s(&d["content"])),
        "approval_requested" => {
            format!("approval requested {} {}", s(&d["kind"]), s(&d["summary"]))
        }
        "approval_decided" => format!(
            "approval {} by {}: {}",
            if d["approved"] == true {
                "approved"
            } else {
                "denied"
            },
            s(&d["by"]),
            s(&d["reason"])
        ),
        "decision_recorded" => format!("decision: {}\n{}", s(&d["summary"]), s(&d["rationale"])),
        "run_paused" | "run_failed" | "run_completed" | "run_cancelled" => {
            format!("{ty}: {}", s(&d["reason"]))
        }
        "runner_event" => format!("runner {} {}", s(&d["type"]), d["data"]),
        "network_restricted" | "network_restored" => format!("{ty} {}", s(&d["orb"])),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Decisions, commits, links

pub fn record_decision(
    conn: &Connection,
    thread: &str,
    summary: &str,
    rationale: &str,
    evidence: Value,
    created_by: &str,
) -> Result<String> {
    let root: String = conn
        .query_row(
            "SELECT root_goal_id FROM threads WHERE id = ?1",
            [thread],
            |r| r.get(0),
        )
        .optional()?
        .or_else(|| {
            conn.query_row(
                "SELECT root_goal_id FROM agent_runs WHERE id = ?1",
                [thread],
                |r| r.get(0),
            )
            .ok()
        })
        .unwrap_or_else(|| thread.to_string());
    ensure_agent_thread(conn, thread).ok();
    ensure_thread(conn, thread, "manual", &root, thread)?;
    let id = format!(
        "dec-{}",
        &sha256_hex(format!("{thread}{summary}{}", now_ms()).as_bytes())[..10]
    );
    conn.execute(
        "INSERT INTO decisions (id, thread_id, root_goal_id, summary, rationale, evidence, created_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, thread, root, summary, rationale, evidence.to_string(), created_by, now_ms()],
    )?;
    doc(
        conn,
        thread,
        &root,
        "decision",
        Some(&id),
        now_ms(),
        summary,
        &format!("{summary}\n{rationale}"),
        json!({ "table": "decisions", "decision_id": id, "verified": false }),
    )?;
    Ok(id)
}

pub fn get_decision_history(
    conn: &Connection,
    query: &str,
    thread: Option<&str>,
) -> Result<Vec<Value>> {
    let mut sql = "SELECT id, thread_id, summary, rationale, evidence, verified, created_by, created_at FROM decisions".to_string();
    let rows = if let Some(t) = thread {
        sql.push_str(" WHERE thread_id = ?1 ORDER BY created_at");
        let mut st = conn.prepare(&sql)?;
        st.query_map([t], decision_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        // decisions whose thread appears in FTS results for the query
        let ids = search_thread_ids(conn, query, 20)?;
        let mut out = vec![];
        let mut st = conn.prepare("SELECT id, thread_id, summary, rationale, evidence, verified, created_by, created_at FROM decisions WHERE thread_id = ?1 ORDER BY created_at")?;
        for id in ids {
            out.extend(
                st.query_map([&id], decision_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?,
            );
        }
        // Also direct text match on decision summaries/rationales.
        let mut st2 = conn.prepare("SELECT id, thread_id, summary, rationale, evidence, verified, created_by, created_at FROM decisions WHERE summary LIKE '%'||?1||'%' OR rationale LIKE '%'||?1||'%' ORDER BY created_at")?;
        out.extend(
            st2.query_map([query], decision_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        );
        out
    };
    let mut seen = BTreeSet::new();
    Ok(rows
        .into_iter()
        .filter(|d| seen.insert(d["id"].as_str().unwrap_or("").to_string()))
        .collect())
}

fn decision_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?, "thread_id": r.get::<_, String>(1)?, "summary": r.get::<_, String>(2)?,
        "rationale": r.get::<_, String>(3)?, "evidence": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or(json!([])),
        "verified": r.get::<_, i64>(5)? != 0, "created_by": r.get::<_, String>(6)?, "created_at": r.get::<_, i64>(7)?,
    }))
}

/// Record commits from an orb's git history and link them to a thread.
pub fn ingest_git(h: &Host, orb: &str, thread: &str, max: usize) -> Result<usize> {
    ensure_thread(&h.conn, thread, "manual", thread, thread)?;
    let rec = h.must(orb)?;
    if rec.state != "Running" {
        h.start(orb)?;
    }
    let rec = h.must(orb)?;
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
    let fmt = "%H%x1f%an%x1f%ct%x1f%s";
    let out = Command::new("docker")
        .args([
            "exec",
            "-w",
            "/workspace/project",
            cid,
            "git",
            "log",
            &format!("--max-count={max}"),
            &format!("--pretty=format:{fmt}"),
            "--name-only",
            "-z",
        ])
        .output()?;
    if !out.status.success() {
        bail!("git log in orb: {}", String::from_utf8_lossy(&out.stderr));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut n = 0;
    for rec_s in text.split("\n\n").filter(|s| !s.trim().is_empty()) {
        let (header, files_part) = rec_s.split_once('\n').unwrap_or((rec_s, ""));
        let f: Vec<&str> = header.split('\u{1f}').collect();
        if f.len() < 4 {
            continue;
        }
        let files: Vec<String> = files_part
            .split('\0')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        record_commit(
            &h.conn,
            thread,
            f[0],
            f[3],
            Some(f[1]),
            f[2].parse().ok(),
            None,
            &files,
        )?;
        n += 1;
    }
    Ok(n)
}

pub fn record_commit(
    conn: &Connection,
    thread: &str,
    sha: &str,
    subject: &str,
    author: Option<&str>,
    committed_at: Option<i64>,
    branch: Option<&str>,
    files: &[String],
) -> Result<()> {
    let root: Option<String> = conn
        .query_row(
            "SELECT root_goal_id FROM threads WHERE id = ?1",
            [thread],
            |r| r.get(0),
        )
        .optional()?;
    let root = root.unwrap_or_else(|| thread.to_string());
    ensure_thread(conn, thread, "manual", &root, thread)?;
    conn.execute(
        "INSERT INTO thread_commits (thread_id, commit_sha, branch, subject, author, files, committed_at, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(thread_id, commit_sha) DO UPDATE SET files = ?6, subject = ?4",
        params![thread, sha, branch, subject, author, serde_json::to_string(files)?, committed_at, now_ms()],
    )?;
    doc(
        conn,
        thread,
        &root,
        "commit",
        Some(sha),
        committed_at.unwrap_or(now_ms()),
        &format!("commit {}: {subject}", &sha[..sha.len().min(12)]),
        &format!("{subject}\nfiles: {}", files.join(" ")),
        json!({ "table": "thread_commits", "commit_sha": sha, "thread_id": thread }),
    )?;
    Ok(())
}

/// Record a GitHub (or doc) link. With `gh` available, callers can fetch the
/// body first; here we store exactly what is given, with provenance.
pub fn record_link(
    conn: &Connection,
    thread: Option<&str>,
    kind: &str,
    external_id: &str,
    url: Option<&str>,
    title: Option<&str>,
    body: Option<&str>,
    source: &str,
) -> Result<String> {
    if !["github_commit", "github_pr", "github_issue", "doc"].contains(&kind) {
        bail!("unsupported link kind {kind} (slack is disabled until authorized)");
    }
    let root: Option<String> = thread.and_then(|t| {
        conn.query_row("SELECT root_goal_id FROM threads WHERE id = ?1", [t], |r| {
            r.get(0)
        })
        .optional()
        .ok()
        .flatten()
    });
    let id = format!(
        "lnk-{}",
        &sha256_hex(format!("{kind}{external_id}").as_bytes())[..10]
    );
    conn.execute(
        "INSERT INTO thread_links (id, thread_id, root_goal_id, kind, external_id, url, title, body, source, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(kind, external_id) DO UPDATE SET title = ?7, body = ?8, url = ?6, fetched_at = ?10",
        params![id, thread, root, kind, external_id, url, title, body, source, now_ms()],
    )?;
    if let (Some(t), Some(r)) = (thread, &root) {
        doc(
            conn,
            t,
            r,
            &format!("link:{kind}"),
            Some(external_id),
            now_ms(),
            title.unwrap_or(external_id),
            &format!("{} {}\n{}", kind, title.unwrap_or(""), body.unwrap_or("")),
            json!({ "table": "thread_links", "link_id": id, "kind": kind, "external_id": external_id, "url": url }),
        )?;
    }
    Ok(id)
}

// ---------------------------------------------------------------------------
// Search and retrieval

/// Escape a user query into an FTS5 phrase/OR query so arbitrary text is safe.
fn fts_query(q: &str) -> String {
    let terms: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 2)
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect();
    if terms.is_empty() {
        "\"\"".into()
    } else {
        terms.join(" OR ")
    }
}

pub fn search(conn: &Connection, query: &str, limit: usize) -> Result<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT d.thread_id, d.source, d.ref_id, d.at, d.title, snippet(search_fts, 0, '[', ']', '…', 12), d.provenance, bm25(search_fts)
         FROM search_fts JOIN search_docs d ON d.id = search_fts.rowid
         WHERE search_fts MATCH ?1 ORDER BY bm25(search_fts) LIMIT ?2",
    )?;
    let rows = st.query_map(params![fts_query(query), limit as i64], |r| {
        Ok(json!({
            "thread_id": r.get::<_, String>(0)?, "source": r.get::<_, String>(1)?, "ref_id": r.get::<_, Option<String>>(2)?,
            "at": r.get::<_, i64>(3)?, "title": r.get::<_, String>(4)?, "snippet": r.get::<_, String>(5)?,
            "provenance": serde_json::from_str::<Value>(&r.get::<_, String>(6)?).unwrap_or(Value::Null), "score": -r.get::<_, f64>(7)?,
        }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn search_thread_ids(conn: &Connection, query: &str, limit: usize) -> Result<Vec<String>> {
    let mut seen = BTreeSet::new();
    Ok(search(conn, query, limit * 4)?
        .into_iter()
        .filter_map(|r| r["thread_id"].as_str().map(str::to_string))
        .filter(|t| seen.insert(t.clone()))
        .take(limit)
        .collect())
}

/// Commits touching `path` (or a specific sha), with their threads and any
/// decisions in those threads. The core of "why does this exist?".
pub fn find_related_changes(conn: &Connection, target: &str, limit: usize) -> Result<Value> {
    let is_sha = target.len() >= 7 && target.chars().all(|c| c.is_ascii_hexdigit());
    let mut st = if is_sha {
        conn.prepare("SELECT thread_id, commit_sha, subject, author, files, committed_at FROM thread_commits WHERE commit_sha LIKE ?1||'%' ORDER BY committed_at DESC LIMIT ?2")?
    } else {
        conn.prepare("SELECT thread_id, commit_sha, subject, author, files, committed_at FROM thread_commits WHERE files LIKE '%'||?1||'%' ORDER BY committed_at DESC LIMIT ?2")?
    };
    let commits: Vec<Value> = st.query_map(params![target, limit as i64], |r| {
        let files: Vec<String> = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
        Ok(json!({ "thread_id": r.get::<_, String>(0)?, "commit_sha": r.get::<_, String>(1)?, "subject": r.get::<_, String>(2)?,
                   "author": r.get::<_, Option<String>>(3)?, "files": files, "committed_at": r.get::<_, Option<i64>>(5)? }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    // decisions in the threads that touched this target (only real matches)
    let threads: BTreeSet<String> = commits
        .iter()
        .filter(|c| {
            c["files"]
                .as_array()
                .is_some_and(|f| is_sha || f.iter().any(|p| p.as_str() == Some(target)))
        })
        .filter_map(|c| c["thread_id"].as_str().map(str::to_string))
        .collect();
    let mut decisions = vec![];
    for t in &threads {
        decisions.extend(get_decision_history(conn, "", Some(t))?);
    }
    // github links mentioning the path, if any
    let mut st = conn.prepare("SELECT kind, external_id, url, title FROM thread_links WHERE body LIKE '%'||?1||'%' OR title LIKE '%'||?1||'%' LIMIT 10")?;
    let links: Vec<Value> = st.query_map([target], |r| Ok(json!({ "kind": r.get::<_, String>(0)?, "external_id": r.get::<_, String>(1)?, "url": r.get::<_, Option<String>>(2)?, "title": r.get::<_, Option<String>>(3)? })))?.collect::<rusqlite::Result<_>>()?;
    Ok(
        json!({ "target": target, "commits": commits, "threads": threads, "decisions": decisions, "links": links }),
    )
}

pub fn list_threads(conn: &Connection, limit: usize) -> Result<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT t.id, t.kind, t.root_goal_id, t.orb, t.title, t.updated_at,
                (SELECT state FROM agent_runs WHERE id = t.id), (SELECT count(*) FROM search_docs WHERE thread_id = t.id)
         FROM threads t ORDER BY t.updated_at DESC LIMIT ?1",
    )?;
    let rows = st.query_map([limit as i64], |r| {
        Ok(json!({ "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "root_goal_id": r.get::<_, String>(2)?,
                   "orb": r.get::<_, Option<String>>(3)?, "title": r.get::<_, String>(4)?, "updated_at": r.get::<_, i64>(5)?,
                   "state": r.get::<_, Option<String>>(6)?, "indexed_docs": r.get::<_, i64>(7)? }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Full thread record: metadata, usage, timeline (events), decisions, commits, links.
pub fn show(conn: &Connection, id: &str) -> Result<Value> {
    reindex(conn, id).ok();
    let meta: Option<Value> = conn.query_row(
        "SELECT kind, root_goal_id, parent_id, orb, title, created_at FROM threads WHERE id = ?1", [id],
        |r| Ok(json!({ "kind": r.get::<_, String>(0)?, "root_goal_id": r.get::<_, String>(1)?, "parent_id": r.get::<_, Option<String>>(2)?,
                       "orb": r.get::<_, Option<String>>(3)?, "title": r.get::<_, String>(4)?, "created_at": r.get::<_, i64>(5)? })),
    ).optional()?;
    let Some(mut meta) = meta else {
        bail!("no thread {id}")
    };
    let run: Option<Value> = conn.query_row(
        "SELECT state, model, goal, turns, tool_calls, cost_usd, runner_jobs FROM agent_runs WHERE id = ?1", [id],
        |r| Ok(json!({ "state": r.get::<_, String>(0)?, "model": r.get::<_, String>(1)?, "goal": r.get::<_, String>(2)?,
                       "turns": r.get::<_, i64>(3)?, "tool_calls": r.get::<_, i64>(4)?, "cost_usd": r.get::<_, f64>(5)?, "runner_jobs": r.get::<_, i64>(6)? })),
    ).optional()?;
    meta["run"] = run.unwrap_or(Value::Null);
    let mut st = conn
        .prepare("SELECT seq, at, type, data FROM agent_events WHERE run_id = ?1 ORDER BY seq")?;
    meta["timeline"] = Value::Array(st.query_map([id], |r| {
        Ok(json!({ "seq": r.get::<_, i64>(0)?, "at": r.get::<_, i64>(1)?, "type": r.get::<_, String>(2)?, "data": serde_json::from_str::<Value>(&r.get::<_, String>(3)?).unwrap_or(Value::Null) }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?);
    meta["decisions"] = Value::Array(get_decision_history(conn, "", Some(id))?);
    let mut st = conn.prepare("SELECT commit_sha, subject, files FROM thread_commits WHERE thread_id = ?1 ORDER BY committed_at")?;
    meta["commits"] = Value::Array(st.query_map([id], |r| Ok(json!({ "commit_sha": r.get::<_, String>(0)?, "subject": r.get::<_, String>(1)?, "files": serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or(json!([])) })))?.collect::<rusqlite::Result<_>>()?);
    Ok(meta)
}

/// Engine-neutral context export (also the basis of cross-engine handoff):
/// goal, status, verified decisions, changes, outstanding approvals/failures.
pub fn context(conn: &Connection, id: &str) -> Result<Value> {
    let full = show(conn, id)?;
    let timeline = full["timeline"].as_array().cloned().unwrap_or_default();
    let last_of = |ty: &str| {
        timeline
            .iter()
            .rev()
            .find(|e| e["type"] == ty)
            .map(|e| e["data"].clone())
    };
    let changed: BTreeSet<String> = timeline
        .iter()
        .filter(|e| e["type"] == "diff")
        .filter_map(|e| e["data"]["path"].as_str().map(str::to_string))
        .collect();
    let pending_approvals: Vec<Value> = {
        let mut st = conn.prepare(
            "SELECT kind, summary FROM agent_approvals WHERE run_id = ?1 AND state = 'Pending'",
        )?;
        st.query_map([id], |r| {
            Ok(json!({ "kind": r.get::<_, String>(0)?, "summary": r.get::<_, String>(1)? }))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    let engine: String = conn
        .query_row("SELECT engine FROM agent_runs WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or_else(|| "none".into());
    // Failures still relevant to whoever continues: failed checks, model
    // errors, ambiguous calls, refused engine actions (most recent last).
    let failures: Vec<Value> = timeline
        .iter()
        .filter(|e| {
            let d = &e["data"];
            match e["type"].as_str().unwrap_or("") {
                "test_result" => d["exit_code"].as_i64().is_some_and(|c| c != 0) || d["failed"].as_i64().is_some_and(|f| f > 0),
                "verification" => d["passed"] == false,
                "model_error" | "tool_ambiguous" | "engine_tool_refused" | "engine_tool_unattested" | "engine_request_refused" | "run_failed" => true,
                _ => false,
            }
        })
        .map(|e| json!({ "type": e["type"], "seq": e["seq"], "data": redact(&excerpt(&e["data"].to_string(), 600)) }))
        .collect();
    let failures = failures[failures.len().saturating_sub(8)..].to_vec();
    let recent_tools: Vec<Value> = timeline
        .iter()
        .filter(|e| e["type"] == "tool_call")
        .map(|e| json!({ "seq": e["seq"], "name": e["data"]["name"], "args": redact(&excerpt(&e["data"]["args"].to_string(), 200)) }))
        .collect();
    let recent_tools = recent_tools[recent_tools.len().saturating_sub(15)..].to_vec();
    Ok(json!({
        "thread_id": id, "root_goal_id": full["root_goal_id"], "orb": full["orb"],
        "goal": full["run"]["goal"], "engine": engine, "model": full["run"]["model"],
        "project_instructions": {
            "files": ["AGENTS.md", "CLAUDE.md", ".agents/skills/", "scripts/", "docs/"],
            "note": "Reviewed shared instructions live in Git, in the workspace. Read them there; they are not copied here so they cannot drift.",
        },
        "outstanding_failures": failures,
        "recent_tool_calls": recent_tools,
        "status": full["run"]["state"], "usage": { "turns": full["run"]["turns"], "tool_calls": full["run"]["tool_calls"], "cost_usd": full["run"]["cost_usd"] },
        "verified_decisions": full["decisions"].as_array().unwrap_or(&vec![]).iter().filter(|d| d["verified"] == true).cloned().collect::<Vec<_>>(),
        "recorded_decisions": full["decisions"],
        "changed_files": changed, "commits": full["commits"],
        "last_final_message": last_of("final_message"),
        "last_verification": last_of("verification"),
        "pending_approvals": pending_approvals,
        "provenance_note": "Engine-neutral context assembled from ImOrb's durable records. It is verified shared context, not another engine's internal reasoning.",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        crate::db::open_with(Path::new(":memory:"), crate::host::HOST_MIGRATIONS).unwrap()
    }

    fn mk_run(c: &Connection, id: &str, root: &str, goal: &str) {
        c.execute(
            "INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit, verify_command,
               max_turns, max_tool_calls, max_tokens, max_usd, max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at)
             VALUES (?1, ?2, 'o', ?3, 'm', 'Completed', 'standard', 'b', 'true', 1,1,1,1.0,1,0,1, 0, 0)",
            params![id, root, goal],
        ).unwrap();
    }

    #[test]
    fn redaction_masks_credentials_before_indexing() {
        for (input, secret) in [
            (
                "leak sk-ant-abcdefgh12345678 end",
                "sk-ant-abcdefgh12345678",
            ),
            (
                "key ghp_0123456789abcdefghij0 x",
                "ghp_0123456789abcdefghij0",
            ),
            (
                "Authorization: Bearer abcdef0123456789xyz",
                "abcdef0123456789xyz",
            ),
            ("AKIA0123456789ABCDEF here", "AKIA0123456789ABCDEF"),
            (
                "OPENROUTER_API_KEY=sk-or-v1-abcdef0123456789 end",
                "sk-or-v1-abcdef0123456789",
            ),
        ] {
            let r = redact(input);
            assert!(
                r.contains("«redacted»") && !r.contains(secret),
                "{input} -> {r}"
            );
        }
        assert_eq!(
            redact("normal text about clamp()"),
            "normal text about clamp()"
        );
    }

    #[test]
    fn search_indexes_events_and_messages_and_points_back() {
        let c = db();
        mk_run(&c, "run-1", "goal-1", "add clamp function");
        c.execute("INSERT INTO agent_messages (run_id, seq, role, content, created_at) VALUES ('run-1', 1, 'user', 'why does clamp reject inverted ranges?', 0)", []).unwrap();
        crate::threads::reindex(&c, "run-1").unwrap();
        // Secrets never reach the index.
        c.execute("INSERT INTO agent_events (run_id, seq, root_goal_id, at, type, data) VALUES ('run-1', 1, 'goal-1', 0, 'tool_result', ?1)",
            params![json!({ "name": "execute_command", "is_error": false, "output": "export OPENROUTER_API_KEY=sk-or-v1-abcdef0123456789" }).to_string()]).unwrap();
        crate::threads::reindex(&c, "run-1").unwrap();
        let hits = search(&c, "clamp inverted ranges", 10).unwrap();
        assert!(
            hits.iter().any(
                |h| h["provenance"]["table"] == "agent_messages" && h["provenance"]["seq"] == 1
            ),
            "{hits:?}"
        );
        assert!(
            search(&c, "sk-or-v1-abcdef0123456789", 10)
                .unwrap()
                .is_empty(),
            "secret was indexed"
        );
        // Re-indexing is idempotent (watermark).
        let before: i64 = c
            .query_row("SELECT count(*) FROM search_docs", [], |r| r.get(0))
            .unwrap();
        crate::threads::reindex(&c, "run-1").unwrap();
        assert_eq!(
            before,
            c.query_row("SELECT count(*) FROM search_docs", [], |r| r
                .get::<_, i64>(0))
                .unwrap()
        );
    }

    #[test]
    fn why_retrieval_links_commit_thread_and_decision() {
        let c = db();
        mk_run(&c, "run-opt", "goal-opt", "add --network flag");
        record_commit(
            &c,
            "run-opt",
            "abc1234def5678",
            "Add --network flag to restrict egress",
            Some("t"),
            Some(100),
            None,
            &["src/main.rs".into(), "src/coder.rs".into()],
        )
        .unwrap();
        record_decision(&c, "run-opt", "default agent runs to network=restricted",
            "A sandbox with egress could exfiltrate the repo; restricting it by default closes that path.",
            json!([{ "kind": "commit", "ref": "abc1234def5678" }]), "run-opt").unwrap();
        let r = find_related_changes(&c, "src/main.rs", 10).unwrap();
        assert_eq!(r["commits"].as_array().unwrap().len(), 1);
        assert_eq!(r["commits"][0]["commit_sha"], "abc1234def5678");
        assert!(
            r["threads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t == "run-opt")
        );
        assert_eq!(
            r["decisions"][0]["summary"],
            "default agent runs to network=restricted"
        );
        // Negative: a path with no history returns nothing to cite.
        let none = find_related_changes(&c, "src/unrelated_xyz.rs", 10).unwrap();
        assert!(
            none["commits"].as_array().unwrap().is_empty()
                && none["decisions"].as_array().unwrap().is_empty()
        );
        // By sha too.
        assert_eq!(
            find_related_changes(&c, "abc1234", 10).unwrap()["commits"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
