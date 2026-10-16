//! The shared project contract (Spike 002C.4, Part A).
//!
//! Every orb starts from the same reviewed knowledge, kept in Git:
//!
//! | Path              | Purpose                                         |
//! |-------------------|-------------------------------------------------|
//! | `AGENTS.md`       | Shared agent instructions                       |
//! | `CLAUDE.md`       | Claude Code entry point; must defer to AGENTS.md |
//! | `.agents/setup`   | One-time environment preparation (snapshotted)  |
//! | `.agents/resume`  | Activation / wake behaviour                     |
//! | `.agents/skills/` | Reusable skills (`<name>/SKILL.md` + frontmatter)|
//! | `scripts/`        | Canonical build and verification commands       |
//! | `docs/`           | Architecture, decisions, failures, incidents    |
//!
//! The contract digest covers the instruction-bearing files, so two orbs of
//! the same commit provably start with identical instructions, and a reviewed
//! merge provably reaches orbs created afterwards. Each orb works on its own
//! branch (`orb/<name>`), and only one agent run may mutate an orb's working
//! tree at a time.

use crate::docker::docker;
use crate::host::Host;
use crate::util::{now_ms, sha256_hex};
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde_json::{json, Value};

const SCAN: &str = r#"cd /workspace/project 2>/dev/null || { echo 'NOPROJECT'; exit 0; }
for f in AGENTS.md CLAUDE.md .agents/setup .agents/resume; do
  [ -f "$f" ] && printf 'F\t%s\t%s\t%s\n' "$(sha256sum "$f" | cut -d' ' -f1)" "$([ -x "$f" ] && echo x || echo -)" "$f"
done
for d in .agents/skills scripts; do
  [ -d "$d" ] && find "$d" -type f | LC_ALL=C sort | while read -r f; do
    printf 'F\t%s\t%s\t%s\n' "$(sha256sum "$f" | cut -d' ' -f1)" "$([ -x "$f" ] && echo x || echo -)" "$f"
  done
done
[ -d docs ] && printf 'D\tdocs\n'
for s in .agents/skills/*/SKILL.md; do
  [ -f "$s" ] && printf 'S\t%s\t%s\t%s\n' "$s" "$(sed -n 's/^name:[[:space:]]*//p' "$s" | head -1)" "$(sed -n 's/^description:[[:space:]]*//p' "$s" | head -1)"
done
[ -f CLAUDE.md ] && grep -q 'AGENTS.md' CLAUDE.md && printf 'C\tdefers\n'
printf 'B\t%s\n' "$(git branch --show-current 2>/dev/null)"
printf 'H\t%s\n' "$(git rev-parse HEAD 2>/dev/null)"
"#;

/// Inspect the contract inside a running orb's workspace.
pub fn inspect(h: &Host, orb: &str) -> Result<Value> {
    let rec = h.must(orb)?;
    let cid = rec.container_id.as_deref().context("orb has no container")?;
    if rec.state != "Running" {
        bail!("orb {orb} is {} (start it first)", rec.state);
    }
    crate::host::ensure_orb_isolation(&rec)?;
    let out = docker(&["exec", cid, "bash", "-c", SCAN])?;
    if out.trim() == "NOPROJECT" {
        bail!("orb {orb} has no /workspace/project");
    }
    let mut files = vec![];
    let mut skills = vec![];
    let (mut docs, mut defers, mut branch, mut head) = (false, false, String::new(), String::new());
    for line in out.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        match p.as_slice() {
            ["F", sha, x, path] => files.push(json!({ "path": path, "sha256": sha, "executable": *x == "x" })),
            ["S", path, name, desc] => skills.push(json!({ "path": path, "name": name, "description": desc })),
            ["D", _] => docs = true,
            ["C", _] => defers = true,
            ["B", b] => branch = b.to_string(),
            ["H", c] => head = c.to_string(),
            _ => {}
        }
    }
    let has = |p: &str| files.iter().any(|f| f["path"] == p);
    let mut problems: Vec<String> = vec![];
    if !has("AGENTS.md") {
        problems.push("AGENTS.md is missing: there are no shared agent instructions".into());
    }
    if has("CLAUDE.md") && !defers {
        problems.push("CLAUDE.md does not reference AGENTS.md; the two engines would get different instructions".into());
    }
    for f in &files {
        let path = f["path"].as_str().unwrap_or("");
        let must_exec = path == ".agents/setup" || path == ".agents/resume" || (path.starts_with("scripts/") && path.ends_with(".sh"));
        if must_exec && f["executable"] == false {
            problems.push(format!("{path} is not executable"));
        }
    }
    for s in &skills {
        if s["name"].as_str().unwrap_or("").is_empty() || s["description"].as_str().unwrap_or("").is_empty() {
            problems.push(format!("{} lacks name/description frontmatter", s["path"].as_str().unwrap_or("")));
        }
    }
    let canon: String = files.iter().map(|f| format!("{} {} {}\n", f["path"].as_str().unwrap_or(""), f["sha256"].as_str().unwrap_or(""), f["executable"])).collect();
    Ok(json!({
        "orb": orb, "branch": branch, "head": head,
        "digest": format!("sha256:{}", sha256_hex(canon.as_bytes())),
        "files": files, "skills": skills, "docs": docs, "claude_md_defers_to_agents_md": defers,
        "problems": problems,
    }))
}

/// Give a freshly created orb its own branch and record its contract.
/// Idempotent (safe to re-run after a crash).
pub fn init_workspace(h: &Host, orb: &str) -> Result<Value> {
    let rec = h.must(orb)?;
    let cid = rec.container_id.as_deref().context("orb has no container")?;
    let branch = format!("orb/{orb}");
    docker(&["exec", "-w", "/workspace/project", cid, "git", "checkout", "-q", "-B", &branch])
        .with_context(|| format!("create branch {branch} in orb {orb}"))?;
    let c = inspect(h, orb)?;
    h.conn.execute(
        "UPDATE orbs SET branch = ?1, contract_digest = ?2, updated_at = ?3 WHERE name = ?4",
        params![branch, c["digest"].as_str(), now_ms(), orb],
    )?;
    Ok(c)
}

/// The shared instructions for a new agent run: AGENTS.md (bounded) and the
/// skills index, read from the orb's workspace. None if the project has no
/// AGENTS.md. Engine-neutral: both engines receive the same text.
pub fn instructions(h: &Host, orb: &str) -> Result<Option<(String, Value)>> {
    let c = inspect(h, orb)?;
    let Some(agents) = c["files"].as_array().and_then(|f| f.iter().find(|f| f["path"] == "AGENTS.md")).cloned() else {
        return Ok(None);
    };
    let rec = h.must(orb)?;
    let cid = rec.container_id.as_deref().context("orb has no container")?;
    let text = docker(&["exec", "-w", "/workspace/project", cid, "head", "-c", "12000", "AGENTS.md"])?;
    let skills: String = c["skills"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|s| format!("- {} ({}): {}\n", s["name"].as_str().unwrap_or(""), s["path"].as_str().unwrap_or(""), s["description"].as_str().unwrap_or("")))
        .collect();
    let section = format!(
        "## Project instructions (AGENTS.md {}, reviewed in Git)\n\n{}\n{}",
        &agents["sha256"].as_str().unwrap_or("")[..12.min(agents["sha256"].as_str().unwrap_or("").len())],
        text.trim_end(),
        if skills.is_empty() { String::new() } else { format!("\n### Skills (read the SKILL.md before using one)\n{skills}") },
    );
    Ok(Some((section, json!({ "digest": c["digest"], "agents_md_sha256": agents["sha256"], "skills": c["skills"] }))))
}
