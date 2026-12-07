//! Failure learning (Spike 002C.4, Part G).
//!
//! After a failed run, `investigate` assembles a structured record from the
//! journal, with provenance:
//!
//! 1. what failed (failing checks, run state),
//! 2. which change introduced it (the run's diff, prior commits on those paths),
//! 3. what the agent was trying to do (goal),
//! 4. what context and instructions it had (contract digest, handoff),
//! 5. which assumption proved wrong (stated by a person; never invented),
//! 6. which regression test or rule would prevent a repeat (proposals).
//!
//! Proposals never change shared knowledge by themselves:
//! * a regression test (or script) must pass *trusted verification*: in fresh
//!   sandboxes it fails on the broken run's change and passes on the fixed
//!   run's change;
//! * every proposal needs a human approval, which only exports a patch. The
//!   merge is a reviewed Git change made by people. Agents can propose
//!   (`propose_improvement`) but cannot verify-by-assertion or approve.

use crate::coder::{self, Run};
use crate::host::Host;
use crate::threads;
use crate::util::{now_ms, sha256_hex};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const KINDS: &[&str] = &["regression_test", "agents_rule", "skill", "script", "doc"];

fn excerpt(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut i = n;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}…", &s[..i])
}

fn id(prefix: &str, seed: &str) -> String {
    format!(
        "{prefix}-{}",
        &sha256_hex(format!("{seed}{}{}", now_ms(), crate::util::nonce()).as_bytes())[..10]
    )
}

fn events(conn: &Connection, run: &str) -> Result<Vec<(i64, String, Value)>> {
    let mut st =
        conn.prepare("SELECT seq, type, data FROM agent_events WHERE run_id = ?1 ORDER BY seq")?;
    let v = st
        .query_map([run], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v.into_iter()
        .map(|(s, t, d)| (s, t, serde_json::from_str(&d).unwrap_or(Value::Null)))
        .collect())
}

// ---------------------------------------------------------------------------
// Investigations

pub fn investigate(
    conn: &Connection,
    run_id: &str,
    assumption: Option<&str>,
    by: &str,
) -> Result<String> {
    let run = coder::load(conn, run_id)?;
    let evs = events(conn, run_id)?;
    let what_failed: Vec<Value> = evs
        .iter()
        .filter(|(_, t, d)| match t.as_str() {
            "test_result" => d["exit_code"].as_i64().is_some_and(|c| c != 0) || d["failed"].as_i64().is_some_and(|f| f > 0),
            "verification" => d["passed"] == false,
            "tool_ambiguous" | "engine_tool_refused" | "engine_tool_unattested" | "model_error" => true,
            _ => false,
        })
        .map(|(seq, t, d)| json!({ "type": t, "provenance": { "table": "agent_events", "run_id": run_id, "seq": seq }, "data": threads::redact(&excerpt(&d.to_string(), 1500)) }))
        .collect();
    if what_failed.is_empty() && !matches!(run.state.as_str(), "Failed" | "Cancelled") {
        bail!(
            "run {run_id} has no recorded failure (state {}); nothing to investigate",
            run.state
        );
    }
    // The change: files the run modified (final diff, else its edits) and the
    // recorded history of those paths before this run.
    let mut paths: Vec<String> = evs
        .iter()
        .rfind(|(_, t, d)| t == "diff" && d["phase"] == "final")
        .and_then(|(_, _, d)| d["files"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|f| {
            f.as_str()
                .map(str::to_string)
                .or_else(|| f["path"].as_str().map(str::to_string))
        })
        .collect();
    if paths.is_empty() {
        paths = evs
            .iter()
            .filter(|(_, t, _)| t == "diff")
            .filter_map(|(_, _, d)| d["path"].as_str().map(str::to_string))
            .collect();
    }
    paths.sort();
    paths.dedup();
    let edits: Vec<Value> = evs
        .iter()
        .filter(|(_, t, d)| t == "diff" && d["path"].is_string())
        .map(|(seq, _, d)| json!({ "path": d["path"], "provenance": { "table": "agent_events", "run_id": run_id, "seq": seq }, "patch": threads::redact(&excerpt(d["patch"].as_str().unwrap_or(""), 1500)) }))
        .collect();
    let mut prior = vec![];
    for p in &paths {
        let r = threads::find_related_changes(conn, p, 5)?;
        let commits: Vec<Value> = r["commits"].as_array().cloned().unwrap_or_default();
        if !commits.is_empty() {
            prior.push(json!({ "path": p, "commits": commits }));
        }
    }
    let introduced_by = json!({
        "run": run_id, "base_commit": run.base_commit, "changed_paths": paths, "edits": edits,
        "final_diff": { "path": conn.query_row("SELECT diff_path FROM agent_runs WHERE id = ?1", [run_id], |r| r.get::<_, Option<String>>(0))?,
                        "sha256": conn.query_row("SELECT diff_sha256 FROM agent_runs WHERE id = ?1", [run_id], |r| r.get::<_, Option<String>>(0))? },
        "prior_commits_on_paths": prior,
    });
    let started = evs
        .iter()
        .find(|(_, t, _)| t == "run_started")
        .map(|(_, _, d)| d.clone())
        .unwrap_or(Value::Null);
    let context_available = json!({
        "engine": run.engine, "model": run.model, "permissions": run.permissions,
        "contract": started["contract"], "handoff_from": run.handoff_from,
        "verify_command": run.verify_command,
    });
    let iid = id("inv", run_id);
    conn.execute(
        "INSERT INTO investigations (id, thread_id, created_at, created_by, what_failed, introduced_by, goal, context_available, assumption)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![iid, run_id, now_ms(), by, Value::Array(what_failed.clone()).to_string(), introduced_by.to_string(), run.goal, context_available.to_string(), assumption],
    )?;
    threads::ensure_agent_thread(conn, run_id)?;
    let body = format!(
        "Investigation of {run_id}: {} failure(s). Goal: {}. Changed: {}. Assumption: {}",
        what_failed.len(),
        run.goal,
        paths.join(", "),
        assumption.unwrap_or("not determined (requires review)"),
    );
    threads::doc(
        conn,
        run_id,
        &run.root_goal_id,
        "investigation",
        Some(&iid),
        now_ms(),
        &format!("investigation {iid}"),
        &body,
        json!({ "table": "investigations", "investigation_id": iid }),
    )?;
    Ok(iid)
}

pub fn set_assumption(conn: &Connection, iid: &str, assumption: &str) -> Result<()> {
    let n = conn.execute(
        "UPDATE investigations SET assumption = ?1 WHERE id = ?2",
        params![assumption, iid],
    )?;
    if n == 0 {
        bail!("no investigation {iid}");
    }
    Ok(())
}

pub fn show_investigation(conn: &Connection, iid: &str) -> Result<Value> {
    let v = conn
        .query_row("SELECT thread_id, created_at, created_by, what_failed, introduced_by, goal, context_available, assumption, state FROM investigations WHERE id = ?1", [iid], |r| {
            let j = |i: usize| -> rusqlite::Result<Value> { Ok(serde_json::from_str(&r.get::<_, String>(i)?).unwrap_or(Value::Null)) };
            Ok(json!({
                "id": iid, "thread_id": r.get::<_, String>(0)?, "created_at": r.get::<_, i64>(1)?, "created_by": r.get::<_, String>(2)?,
                "1_what_failed": j(3)?, "2_introduced_by": j(4)?, "3_goal": r.get::<_, String>(5)?, "4_context_available": j(6)?,
                "5_incorrect_assumption": r.get::<_, Option<String>>(7)?.map(Value::from).unwrap_or(json!("not determined (requires review)")),
                "state": r.get::<_, String>(8)?,
            }))
        })
        .optional()?
        .with_context(|| format!("no investigation {iid}"))?;
    let mut v = v;
    v["6_proposals"] = json!(list_proposals(conn, Some(iid))?);
    Ok(v)
}

// ---------------------------------------------------------------------------
// Proposals

fn check_path(kind: &str, path: &str) -> Result<()> {
    if path.is_empty() || path.starts_with('/') || path.split('/').any(|c| c == ".." || c == ".git")
    {
        bail!("proposal path must be a plain relative path inside the repository");
    }
    let ok = match kind {
        "agents_rule" => path == "AGENTS.md" || path == "CLAUDE.md",
        "skill" => path.starts_with(".agents/skills/"),
        "script" => path.starts_with("scripts/"),
        "doc" => path.starts_with("docs/"),
        "regression_test" => true,
        _ => bail!("kind must be one of {KINDS:?}"),
    };
    if !ok {
        bail!("a {kind} proposal cannot target {path}");
    }
    Ok(())
}

/// The reviewed (committed) version of a file in the orb's source commit.
pub fn committed_file(h: &Host, orb: &str, path: &str) -> Result<Option<String>> {
    let rec = h.must(orb)?;
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
    let commit = rec.repo_commit.clone().unwrap_or_else(|| "HEAD".into());
    let out = std::process::Command::new("docker")
        .args([
            "exec",
            "-w",
            "/workspace/project",
            cid,
            "git",
            "show",
            &format!("{commit}:{path}"),
        ])
        .output()?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

#[allow(clippy::too_many_arguments)]
pub fn propose(
    conn: &Connection,
    investigation: Option<&str>,
    thread: Option<&str>,
    kind: &str,
    path: &str,
    base: Option<String>,
    mode: &str,
    text: &str,
    rationale: &str,
    by: &str,
) -> Result<String> {
    check_path(kind, path)?;
    if rationale.trim().is_empty() {
        bail!("a proposal needs a rationale");
    }
    let thread = match (investigation, thread) {
        (Some(i), _) => Some(
            conn.query_row(
                "SELECT thread_id FROM investigations WHERE id = ?1",
                [i],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .with_context(|| format!("no investigation {i}"))?,
        ),
        (None, t) => t.map(str::to_string),
    };
    let content = match mode {
        "create" if base.is_some() => bail!("{path} already exists; use mode append or replace"),
        "create" | "replace" => text.to_string(),
        "append" => {
            let b = base.clone().unwrap_or_default();
            let sep = if b.is_empty() || b.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            format!("{b}{sep}{text}")
        }
        _ => bail!("mode must be create, append or replace"),
    };
    if Some(&content) == base.as_ref() {
        bail!("the proposal does not change {path}");
    }
    let pid = id("prop", path);
    conn.execute(
        "INSERT INTO proposals (id, investigation_id, thread_id, kind, path, base, content, rationale, created_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![pid, investigation, thread, kind, path, base, content, rationale, by, now_ms()],
    )?;
    if let Some(t) = &thread {
        let root: String = conn
            .query_row(
                "SELECT root_goal_id FROM agent_runs WHERE id = ?1",
                [t],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| t.clone());
        threads::doc(
            conn,
            t,
            &root,
            "proposal",
            Some(&pid),
            now_ms(),
            &format!("proposal {pid}: {kind} {path}"),
            &format!(
                "Proposed {kind} for {path} by {by} (not applied; needs verification and human review). {rationale}"
            ),
            json!({ "table": "proposals", "proposal_id": pid, "state": "Proposed" }),
        )?;
    }
    Ok(pid)
}

pub fn list_proposals(conn: &Connection, investigation: Option<&str>) -> Result<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT id, investigation_id, thread_id, kind, path, state, created_by, rationale, reviewed_by, patch_path FROM proposals
         WHERE ?1 IS NULL OR investigation_id = ?1 ORDER BY created_at",
    )?;
    let v = st
        .query_map([investigation], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "investigation": r.get::<_, Option<String>>(1)?, "thread": r.get::<_, Option<String>>(2)?,
                "kind": r.get::<_, String>(3)?, "path": r.get::<_, String>(4)?, "state": r.get::<_, String>(5)?,
                "created_by": r.get::<_, String>(6)?, "rationale": r.get::<_, String>(7)?, "reviewed_by": r.get::<_, Option<String>>(8)?,
                "patch": r.get::<_, Option<String>>(9)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

struct Proposal {
    kind: String,
    path: String,
    base: Option<String>,
    content: String,
    state: String,
    thread: Option<String>,
}

fn load_proposal(conn: &Connection, pid: &str) -> Result<Proposal> {
    conn.query_row(
        "SELECT kind, path, base, content, state, thread_id FROM proposals WHERE id = ?1",
        [pid],
        |r| {
            Ok(Proposal {
                kind: r.get(0)?,
                path: r.get(1)?,
                base: r.get(2)?,
                content: r.get(3)?,
                state: r.get(4)?,
                thread: r.get(5)?,
            })
        },
    )
    .optional()?
    .with_context(|| format!("no proposal {pid}"))
}

/// A `git apply`-able patch replacing the whole file (or creating it).
pub fn whole_file_patch(path: &str, base: Option<&str>, new: &str) -> String {
    fn lines(s: &str) -> (Vec<&str>, bool) {
        if s.is_empty() {
            return (vec![], true);
        }
        let nl = s.ends_with('\n');
        (s.strip_suffix('\n').unwrap_or(s).split('\n').collect(), nl)
    }
    let mut out = format!("diff --git a/{path} b/{path}\n");
    let (old_l, old_nl) = lines(base.unwrap_or(""));
    let (new_l, new_nl) = lines(new);
    match base {
        None => out.push_str(&format!(
            "new file mode 100644\n--- /dev/null\n+++ b/{path}\n"
        )),
        Some(_) => out.push_str(&format!("--- a/{path}\n+++ b/{path}\n")),
    }
    let range = |n: usize| {
        if n == 0 {
            "0,0".to_string()
        } else {
            format!("1,{n}")
        }
    };
    out.push_str(&format!(
        "@@ -{} +{} @@\n",
        range(old_l.len()),
        range(new_l.len())
    ));
    for (i, l) in old_l.iter().enumerate() {
        out.push_str(&format!("-{l}\n"));
        if i + 1 == old_l.len() && !old_nl {
            out.push_str("\\ No newline at end of file\n");
        }
    }
    for (i, l) in new_l.iter().enumerate() {
        out.push_str(&format!("+{l}\n"));
        if i + 1 == new_l.len() && !new_nl {
            out.push_str("\\ No newline at end of file\n");
        }
    }
    out
}

fn run_state_diff(h: &Host, run: &Run, p: &Proposal, dir: &Path, label: &str) -> Result<PathBuf> {
    let src: Option<String> = h.conn.query_row(
        "SELECT diff_path FROM agent_runs WHERE id = ?1",
        [&run.id],
        |r| r.get(0),
    )?;
    let src = src.with_context(|| format!("run {} has no recorded final diff", run.id))?;
    let mut diff = std::fs::read_to_string(&src)?;
    if diff.contains(&format!("diff --git a/{} b/{}", p.path, p.path)) {
        bail!(
            "run {} already changes {}; verify the proposal against runs that do not",
            run.id,
            p.path
        );
    }
    if !diff.is_empty() && !diff.ends_with('\n') {
        diff.push('\n');
    }
    diff.push_str(&whole_file_patch(&p.path, p.base.as_deref(), &p.content));
    let out = dir.join(format!("{label}.diff"));
    std::fs::write(&out, diff)?;
    Ok(out)
}

/// Trusted verification of a regression test / script proposal: in fresh
/// sandboxes, the check must FAIL on the broken run's change and PASS on the
/// fixed run's change (both with the proposal applied).
pub fn verify(
    h: &Host,
    pid: &str,
    broken_run: &str,
    fixed_run: &str,
    command: &str,
) -> Result<Value> {
    let p = load_proposal(&h.conn, pid)?;
    if !matches!(p.kind.as_str(), "regression_test" | "script") {
        bail!(
            "only regression_test and script proposals are verified by execution; {} proposals need human review",
            p.kind
        );
    }
    if matches!(p.state.as_str(), "Approved" | "Rejected") {
        bail!("proposal {pid} is already {}", p.state);
    }
    let dir = h.home.join("proposals").join(pid);
    std::fs::create_dir_all(&dir)?;
    let mut results = serde_json::Map::new();
    let mut passed = true;
    for (label, run_id, expect_pass) in [("broken", broken_run, false), ("fixed", fixed_run, true)]
    {
        let mut run = coder::load(&h.conn, run_id)?;
        run.verify_command = command.to_string();
        let rec = h.must(&run.orb)?;
        let diff = run_state_diff(h, &run, &p, &dir, label)?;
        let seq = 900 + (now_ms() % 90) + if expect_pass { 1 } else { 0 };
        let (code, log, image) = coder::independent_check(h, &rec, &run, seq, &diff)?;
        let ok = (code == 0) == expect_pass;
        passed &= ok;
        results.insert(label.into(), json!({ "run": run_id, "exit_code": code, "expected": if expect_pass { "pass" } else { "fail" }, "as_expected": ok, "image": image, "log": excerpt(&log, 4000) }));
    }
    let v = json!({ "command": command, "passed": passed, "broken": results["broken"], "fixed": results["fixed"], "at": now_ms() });
    h.conn.execute(
        "UPDATE proposals SET state = ?1, verification = ?2 WHERE id = ?3",
        params![
            if passed {
                "Verified"
            } else {
                "VerificationFailed"
            },
            v.to_string(),
            pid
        ],
    )?;
    Ok(v)
}

/// Human review. Approval exports a patch for a reviewed merge; nothing is
/// applied or pushed here.
pub fn review(h: &Host, pid: &str, approve: bool, by: &str, note: Option<&str>) -> Result<Value> {
    let p = load_proposal(&h.conn, pid)?;
    if matches!(p.state.as_str(), "Approved" | "Rejected") {
        bail!("proposal {pid} is already {}", p.state);
    }
    if !approve {
        h.conn.execute("UPDATE proposals SET state = 'Rejected', reviewed_by = ?1, reviewed_at = ?2, review_note = ?3 WHERE id = ?4", params![by, now_ms(), note, pid])?;
        return Ok(json!({ "id": pid, "state": "Rejected" }));
    }
    if matches!(p.kind.as_str(), "regression_test" | "script") && p.state != "Verified" {
        bail!(
            "{} proposals must pass verification (fail on the broken change, pass on the fix) before approval; state is {}",
            p.kind,
            p.state
        );
    }
    let dir = h.home.join("proposals");
    std::fs::create_dir_all(&dir)?;
    let patch = dir.join(format!("{pid}.patch"));
    std::fs::write(
        &patch,
        whole_file_patch(&p.path, p.base.as_deref(), &p.content),
    )?;
    h.conn.execute(
        "UPDATE proposals SET state = 'Approved', reviewed_by = ?1, reviewed_at = ?2, review_note = ?3, patch_path = ?4 WHERE id = ?5",
        params![by, now_ms(), note, patch.to_string_lossy(), pid],
    )?;
    if let Some(t) = &p.thread {
        let root: String = h
            .conn
            .query_row(
                "SELECT root_goal_id FROM agent_runs WHERE id = ?1",
                [t],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| t.clone());
        threads::doc(
            &h.conn,
            t,
            &root,
            "proposal",
            Some(pid),
            now_ms(),
            &format!("proposal {pid}: {} {} (approved)", p.kind, p.path),
            &format!(
                "Approved by {by} for a reviewed merge: {} {}. {}",
                p.kind,
                p.path,
                note.unwrap_or("")
            ),
            json!({ "table": "proposals", "proposal_id": pid, "state": "Approved" }),
        )?;
    }
    Ok(
        json!({ "id": pid, "state": "Approved", "patch": patch, "note": "Apply and merge through your normal Git review; ImOrb does not push." }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(base: Option<&str>, new: &str) -> String {
        let d = std::env::temp_dir().join(format!("orbd-patch-{}", crate::util::nonce()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(
            std::process::Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&d)
                .status()
                .unwrap()
                .success()
        );
        if let Some(b) = base {
            std::fs::write(d.join("f.md"), b).unwrap();
        }
        std::fs::write(d.join("p.patch"), whole_file_patch("f.md", base, new)).unwrap();
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(&d)
            .args(["apply", "p.patch"])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&o.stderr),
            whole_file_patch("f.md", base, new)
        );
        let r = std::fs::read_to_string(d.join("f.md")).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        r
    }

    #[test]
    fn whole_file_patches_apply_with_git() {
        assert_eq!(apply(None, "a\nb\n"), "a\nb\n");
        assert_eq!(
            apply(Some("# Rules\n- one\n"), "# Rules\n- one\n- two\n"),
            "# Rules\n- one\n- two\n"
        );
        assert_eq!(
            apply(Some("no newline"), "no newline\nnext"),
            "no newline\nnext"
        );
    }

    #[test]
    fn proposal_paths_are_scoped_by_kind() {
        assert!(check_path("agents_rule", "AGENTS.md").is_ok());
        assert!(check_path("agents_rule", "src/x.ts").is_err());
        assert!(check_path("skill", ".agents/skills/t/SKILL.md").is_ok());
        assert!(check_path("script", "../etc/passwd").is_err());
        assert!(check_path("regression_test", ".git/hooks/pre-commit").is_err());
        assert!(check_path("regression_test", "/abs").is_err());
        assert!(check_path("nonsense", "x").is_err());
    }
}
