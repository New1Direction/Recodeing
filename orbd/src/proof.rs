//! Proof contracts and proof bundles (Mission 1).
//!
//! A *proof contract* states what behaviour a task must demonstrate. The host,
//! not the agent, checks each criterion in a fresh sandbox built from the
//! orb's snapshot:
//!
//! * `with_change` criteria run on base + the agent's final diff and must
//!   meet their expectation;
//! * `negative_control` criteria run on the unchanged base and must FAIL:
//!   they prove the check would have detected the original problem, so a
//!   passing result on the change means something.
//!
//! Every verification attempt writes a *proof bundle*: a directory of evidence
//! files (contract, per-criterion commands, exit codes and logs, the diff, the
//! agent's report) plus `manifest.json` with the sha256 of each file and
//! `README.md` with steps to reproduce. Finite checks prove the stated
//! criteria on the stated inputs, nothing more; the bundle says so.

use crate::coder::{self, Run};
use crate::host::{Host, OrbRec};
use crate::util::{atomic_write, now_ms, sha256_file, sha256_hex};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Criterion {
    pub id: String,
    pub description: String,
    /// Shell command run from the project root in a fresh sandbox.
    pub command: String,
    /// "pass" (exit 0) or "fail" (non-zero) on base + change.
    #[serde(default = "pass")]
    pub expect: String,
    /// Also run on the unchanged base, where the command must fail.
    #[serde(default)]
    pub negative_control: bool,
    /// Optional text the with-change output must contain.
    #[serde(default)]
    pub output_contains: Option<String>,
}

fn pass() -> String {
    "pass".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Contract {
    pub criteria: Vec<Criterion>,
}

impl Contract {
    pub fn validate(&self) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for c in &self.criteria {
            if c.id.is_empty()
                || !c
                    .id
                    .chars()
                    .all(|x| x.is_ascii_alphanumeric() || "-_".contains(x))
            {
                bail!("criterion id {:?} must be [A-Za-z0-9_-]+", c.id);
            }
            if !seen.insert(&c.id) {
                bail!("duplicate criterion id {}", c.id);
            }
            if c.command.trim().is_empty() || c.description.trim().is_empty() {
                bail!("criterion {} needs a description and a command", c.id);
            }
            if !matches!(c.expect.as_str(), "pass" | "fail") {
                bail!("criterion {}: expect must be pass or fail", c.id);
            }
            if c.negative_control && c.expect != "pass" {
                bail!(
                    "criterion {}: a negative control only makes sense for a check expected to pass on the change",
                    c.id
                );
            }
        }
        Ok(())
    }
}

/// Outcome of one criterion in one phase.
#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub id: String,
    pub phase: String, // with_change | base
    pub command: String,
    pub expected: String,
    pub exit_code: i64,
    pub ok: bool,
    pub detail: String,
    pub log: String,
}

/// The contract a run must satisfy: explicit, or derived for a fix run from
/// its investigation (the reproduced failure must be gone with the change and
/// present without it).
pub fn contract_for(conn: &Connection, run: &Run) -> Result<Option<Contract>> {
    let explicit: Option<String> = conn.query_row(
        "SELECT proof_contract FROM agent_runs WHERE id = ?1",
        [&run.id],
        |r| r.get(0),
    )?;
    let mut c: Contract = match explicit {
        Some(s) => serde_json::from_str(&s).context("stored proof contract")?,
        None => Contract::default(),
    };
    if run.kind == "fix" {
        let parent = run
            .parent_run
            .as_deref()
            .context("fix run without its investigation")?;
        let p = coder::load(conn, parent)?;
        if !c.criteria.iter().any(|x| x.id == "reported-failure-fixed") {
            c.criteria.insert(0, Criterion {
                id: "reported-failure-fixed".into(),
                description: format!("the failure reproduced by investigation {parent} no longer occurs, and the same check fails without the change"),
                command: p.verify_command.clone(),
                expect: "pass".into(),
                negative_control: true,
                output_contains: None,
            });
        }
    }
    Ok(if c.criteria.is_empty() { None } else { Some(c) })
}

/// Run every criterion independently. `seq` is the verification attempt.
pub fn evaluate(
    h: &Host,
    rec: &OrbRec,
    run: &Run,
    seq: i64,
    diff: &Path,
    contract: &Contract,
) -> Result<Vec<CheckResult>> {
    let empty = coder::run_dir(&h.home, &run.id).join(format!("empty-{seq}.diff"));
    std::fs::write(&empty, b"")?;
    let mut out = vec![];
    for (i, c) in contract.criteria.iter().enumerate() {
        let mut phases = vec![("with_change", diff, c.expect.as_str())];
        if c.negative_control {
            phases.push(("base", empty.as_path(), "fail"));
        }
        for (j, (phase, d, expect)) in phases.into_iter().enumerate() {
            let mut r = run.clone();
            r.verify_command = c.command.clone();
            let cseq = seq * 1000 + (i as i64) * 2 + j as i64 + 1;
            let (code, log, _image) = coder::independent_check(h, rec, &r, cseq, d)?;
            let exit_ok = if expect == "pass" {
                code == 0
            } else {
                code != 0
            };
            let contains_ok = phase != "with_change"
                || c.output_contains
                    .as_ref()
                    .is_none_or(|t| log.contains(t.as_str()));
            out.push(CheckResult {
                id: c.id.clone(),
                phase: phase.into(),
                command: c.command.clone(),
                expected: expect.into(),
                exit_code: code,
                ok: exit_ok && contains_ok,
                detail: match (exit_ok, contains_ok) {
                    (true, true) => format!("exit {code}, as expected ({expect})"),
                    (false, _) => format!("exit {code}, expected {expect}"),
                    (true, false) => format!(
                        "output lacks {:?}",
                        c.output_contains.as_deref().unwrap_or("")
                    ),
                },
                log,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Investigation reports

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub reproduced: bool,
    #[serde(default)]
    pub failing_tests: Vec<String>,
    pub likely_cause: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    pub proposed_fix: String,
}

/// The structured report in an investigation's final message: a fenced
/// ```json block (or the whole message as JSON).
pub fn parse_report(message: &str) -> Result<Report> {
    let body = message
        .split("```json")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .unwrap_or(message)
        .trim();
    let r: Report = serde_json::from_str(body).context("the final message must contain a ```json report block (reproduced, failing_tests, likely_cause, evidence, proposed_fix)")?;
    if r.likely_cause.trim().is_empty() || r.proposed_fix.trim().is_empty() {
        bail!("likely_cause and proposed_fix must not be empty");
    }
    Ok(r)
}

/// Check an investigation report against the host's own evidence. Returns
/// verification criteria (name, ok, detail).
pub fn check_report(
    conn: &Connection,
    run_id: &str,
    report: &Result<Report>,
    independent_exit: i64,
    independent_log: &str,
) -> Result<Vec<Value>> {
    let r = match report {
        Ok(r) => r,
        Err(e) => {
            return Ok(vec![
                json!({ "name": "the report is structured", "ok": false, "detail": format!("{e:#}") }),
            ]);
        }
    };
    let mut v = vec![json!({ "name": "the report is structured", "ok": true, "detail": "" })];
    let reproduced_by_host = independent_exit != 0;
    v.push(json!({
        "name": "the reproduction claim matches the independent run",
        "ok": r.reproduced == reproduced_by_host,
        "detail": format!("report says reproduced={}, independent run exit {independent_exit}", r.reproduced),
    }));
    let missing: Vec<&String> = r
        .failing_tests
        .iter()
        .filter(|t| t.trim().is_empty() || !independent_log.contains(t.as_str()))
        .collect();
    v.push(json!({
        "name": "every failing test the report names appears in the independent output",
        "ok": missing.is_empty() && (!r.reproduced || !r.failing_tests.is_empty()),
        "detail": if missing.is_empty() { format!("{} named", r.failing_tests.len()) } else { format!("not in the independent output: {missing:?}") },
    }));
    let mut bad = vec![];
    for e in &r.evidence {
        let n: i64 = conn.query_row("SELECT count(*) FROM agent_tool_calls WHERE run_id = ?1 AND call_id = ?2 AND state = 'Completed'", params![run_id, e], |x| x.get(0))?;
        if n == 0 {
            bad.push(e.clone());
        }
    }
    v.push(json!({
        "name": "cited evidence exists in the journal",
        "ok": bad.is_empty() && !r.evidence.is_empty(),
        "detail": if bad.is_empty() { format!("{} tool call(s) cited", r.evidence.len()) } else { format!("unknown or incomplete tool calls: {bad:?}") },
    }));
    Ok(v)
}

/// The verified report of a completed investigation, if any.
pub fn investigation_report(conn: &Connection, run_id: &str) -> Result<Option<Report>> {
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT kind, state, final_message FROM agent_runs WHERE id = ?1",
            [run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((kind, state, msg)) = row else {
        return Ok(None);
    };
    if kind != "investigate" || state != "Completed" {
        return Ok(None);
    }
    Ok(msg.and_then(|m| parse_report(&m).ok()))
}

// ---------------------------------------------------------------------------
// Bundles

pub struct BundleInput<'a> {
    pub seq: i64,
    pub passed: bool,
    pub criteria: &'a [Value],
    pub checks: &'a [CheckResult],
    pub contract: Option<&'a Contract>,
    pub diff: &'a Path,
    pub in_orb: (Option<i64>, &'a str),
    pub independent: (i64, &'a str, &'a str), // exit, log, image
    pub report: Option<&'a Value>,
}

pub fn bundle_dir(home: &Path, run: &str, seq: i64) -> PathBuf {
    coder::run_dir(home, run).join(format!("proof-{seq}"))
}

pub fn write_bundle(
    home: &Path,
    conn: &Connection,
    run: &Run,
    b: &BundleInput,
) -> Result<(PathBuf, String)> {
    let dir = bundle_dir(home, &run.id, b.seq);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("checks"))?;
    let w = |name: &str, bytes: &[u8]| atomic_write(&dir.join(name), bytes);
    w("criteria.json", &serde_json::to_vec_pretty(b.criteria)?)?;
    if let Some(c) = b.contract {
        w("contract.json", &serde_json::to_vec_pretty(c)?)?;
    }
    std::fs::copy(b.diff, dir.join("final.diff"))?;
    let integrity = crate::integrity::inspect(&std::fs::read_to_string(b.diff)?);
    w(
        "test-integrity.json",
        &serde_json::to_vec_pretty(&integrity)?,
    )?;
    let admission: Option<String> = conn.query_row("SELECT data FROM agent_events WHERE run_id=?1 AND type='skills_admitted' ORDER BY seq LIMIT 1", [&run.id], |r| r.get(0)).optional()?;
    if let Some(admission) = admission {
        w("skills-admission.json", admission.as_bytes())?;
    }
    w(
        "verification-in-orb.log",
        format!(
            "$ {}\n# exit {:?}\n{}",
            run.verify_command, b.in_orb.0, b.in_orb.1
        )
        .as_bytes(),
    )?;
    w(
        "verification-independent.log",
        format!(
            "$ {}\n# exit {}\n# image {}\n{}",
            run.verify_command, b.independent.0, b.independent.2, b.independent.1
        )
        .as_bytes(),
    )?;
    for c in b.checks {
        w(
            &format!("checks/{}-{}.log", c.id, c.phase),
            format!(
                "$ {}\n# phase {} expect {} exit {}\n{}",
                c.command, c.phase, c.expected, c.exit_code, c.log
            )
            .as_bytes(),
        )?;
    }
    let checks: Vec<Value> = b.checks.iter().map(|c| json!({ "id": c.id, "phase": c.phase, "command": c.command, "expected": c.expected, "exit_code": c.exit_code, "ok": c.ok, "detail": c.detail })).collect();
    w("checks.json", &serde_json::to_vec_pretty(&checks)?)?;
    if let Some(r) = b.report {
        w("report.json", &serde_json::to_vec_pretty(r)?)?;
    }
    let mut steps = format!(
        "# Proof bundle: {} attempt {}\n\nKind: {}. Result: **{}**.\n\nWhat this proves: the criteria below held on these exact inputs in fresh sandboxes. \
         It does not prove the absence of other defects.\n\n## Reproduce\n\n```bash\n\
         # in a clone of the project\ngit checkout {base}\ngit apply final.diff        # skip for negative controls (base only)\n{cmd}\n```\n\n## Checks\n\n| criterion | phase | expected | exit | ok |\n|---|---|---|---|---|\n",
        run.id,
        b.seq,
        run.kind,
        if b.passed { "verified" } else { "not verified" },
        base = run.base_commit,
        cmd = run.verify_command,
    );
    for c in b.checks {
        steps.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            c.id,
            c.phase,
            c.expected,
            c.exit_code,
            if c.ok { "yes" } else { "NO" }
        ));
    }
    for c in b.criteria {
        steps.push_str(&format!(
            "| {} | verification | — | — | {} |\n",
            c["name"].as_str().unwrap_or(""),
            if c["ok"] == true { "yes" } else { "NO" }
        ));
    }
    w("README.md", steps.as_bytes())?;
    // Manifest last: digests of everything above.
    let mut files = vec![];
    let mut stack = vec![dir.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(&dir)?.to_string_lossy().to_string();
                files.push(json!({ "path": rel, "sha256": sha256_file(&p)?, "bytes": std::fs::metadata(&p)?.len() }));
            }
        }
    }
    files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let manifest = json!({
        "bundle_version": 1, "run": run.id, "attempt": b.seq, "kind": run.kind, "project": run.project, "orb": run.orb,
        "base_commit": run.base_commit, "verify_command": run.verify_command, "image": b.independent.2,
        "passed": b.passed, "files": files, "created_at": now_ms(),
        "limits": "Evidence for the stated criteria on these inputs only; finite checks do not establish general correctness.",
    });
    let bytes = serde_json::to_vec_pretty(&manifest)?;
    w("manifest.json", &bytes)?;
    let sha = sha256_hex(&bytes);
    conn.execute(
        "INSERT OR REPLACE INTO proof_bundles (run_id, seq, path, manifest_sha256, passed, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![run.id, b.seq, dir.to_string_lossy(), sha, b.passed, now_ms()],
    )?;
    Ok((dir, sha))
}

/// Re-hash every file listed in a bundle's manifest (tamper check).
pub fn verify_bundle(dir: &Path) -> Result<Vec<String>> {
    let m: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
    let mut bad = vec![];
    for f in m["files"].as_array().cloned().unwrap_or_default() {
        let p = dir.join(f["path"].as_str().unwrap_or(""));
        match sha256_file(&p) {
            Ok(s) if s == f["sha256"].as_str().unwrap_or("") => {}
            _ => bad.push(f["path"].as_str().unwrap_or("").to_string()),
        }
    }
    Ok(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contracts_validate() {
        let c = |id: &str, expect: &str, neg: bool| Criterion {
            id: id.into(),
            description: "d".into(),
            command: "true".into(),
            expect: expect.into(),
            negative_control: neg,
            output_contains: None,
        };
        assert!(
            Contract {
                criteria: vec![c("a", "pass", true), c("b", "fail", false)]
            }
            .validate()
            .is_ok()
        );
        assert!(
            Contract {
                criteria: vec![c("a", "pass", false), c("a", "pass", false)]
            }
            .validate()
            .is_err(),
            "duplicate ids"
        );
        assert!(
            Contract {
                criteria: vec![c("a", "fail", true)]
            }
            .validate()
            .is_err(),
            "negative control needs expect=pass"
        );
        assert!(
            Contract {
                criteria: vec![c("a b", "pass", false)]
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn reports_parse_and_are_checked_against_host_evidence() {
        let msg = "Findings below.\n```json\n{\"reproduced\": true, \"failing_tests\": [\"clamp keeps in-range values\"], \"likely_cause\": \"max/min swapped\", \"evidence\": [\"call_1_0\"], \"proposed_fix\": \"swap them\"}\n```\n";
        let r = parse_report(msg).unwrap();
        assert!(r.reproduced);
        assert!(parse_report("no json here").is_err());
        assert!(parse_report("```json\n{\"reproduced\": false, \"likely_cause\": \"\", \"proposed_fix\": \"x\"}\n```").is_err(), "empty cause rejected");

        let conn =
            crate::db::open_with(Path::new(":memory:"), crate::host::HOST_MIGRATIONS).unwrap();
        conn.execute("INSERT INTO agent_runs (id, root_goal_id, orb, goal, model, state, permissions, base_commit, verify_command, max_turns, max_tool_calls, max_tokens, max_usd, max_verifications, deadline_at, tool_timeout_secs, created_at, updated_at) VALUES ('r', 'g', 'o', 'x', 'm', 'Running', 'standard', 'b', 't', 1,1,1,1.0,1,0,1,0,0)", []).unwrap();
        conn.execute("INSERT INTO agent_tool_calls (run_id, call_id, turn, name, args, class, state, started_at) VALUES ('r', 'call_1_0', 1, 'execute_command', '{}', 'exec', 'Completed', 0)", []).unwrap();
        let log = "(fail) clamp keeps in-range values\n 0 pass 1 fail";
        let ok = |v: &[Value]| v.iter().all(|c| c["ok"] == true);
        assert!(
            ok(&check_report(&conn, "r", &Ok(r.clone()), 1, log).unwrap()),
            "a true report passes"
        );
        assert!(
            !ok(&check_report(&conn, "r", &Ok(r.clone()), 0, log).unwrap()),
            "claims a reproduction the host did not see"
        );
        let mut invented = r.clone();
        invented
            .failing_tests
            .push("a test that does not exist".into());
        assert!(
            !ok(&check_report(&conn, "r", &Ok(invented), 1, log).unwrap()),
            "names a failure absent from the independent output"
        );
        let mut fake_evidence = r.clone();
        fake_evidence.evidence = vec!["call_9_9".into()];
        assert!(
            !ok(&check_report(&conn, "r", &Ok(fake_evidence), 1, log).unwrap()),
            "cites evidence that does not exist"
        );
        assert!(!ok(&check_report(
            &conn,
            "r",
            &parse_report("nope"),
            1,
            log
        )
        .unwrap()));
    }
}
