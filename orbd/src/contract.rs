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
use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde_json::{Value, json};

// An observation checkpoint, not an execution snapshot or permission grant.
// Ignored build outputs are excluded; tracked deletions and symlink targets count.
const WORKSPACE: &str = r#"
const fs = require('node:fs'), cp = require('node:child_process'), crypto = require('node:crypto'), path = require('node:path');
process.chdir('/workspace/project');
const git = (...args) => cp.execFileSync('git', ['--no-optional-locks', '-c', 'core.fsmonitor=false', ...args], {maxBuffer: 4*1024*1024, timeout: 5000});
const decode = bytes => new TextDecoder('utf-8', {fatal:true}).decode(bytes);
const root = fs.realpathSync('.'), head = git('rev-parse', 'HEAD').toString().trim();
const status = decode(git('status', '--porcelain=v1', '--branch', '-z', '--untracked-files=all'));
const index = decode(git('ls-files', '--stage', '-z'));
const names = [...new Set(decode(git('ls-files', '-z', '--cached', '--others', '--exclude-standard')).split('\0').filter(Boolean))].sort();
if (names.length > 20000) throw Error('workspace checkpoint exceeds 20000 files');
let bytes = 0;
const files = [];
for (const name of names) {
  if (path.isAbsolute(name) || name.split('/').includes('..')) throw Error('invalid workspace path');
  let stat;
  try { stat = fs.lstatSync(name); } catch(e) {
    if (e.code !== 'ENOENT') throw e;
    files.push([name, 'missing']); continue;
  }
  const parent = fs.realpathSync(path.dirname(name));
  if (parent !== root && !parent.startsWith(root + '/')) throw Error('workspace parent escapes root');
  if (stat.isSymbolicLink()) { files.push([name, 'link', fs.readlinkSync(name, {encoding:'buffer'}).toString('hex')]); continue; }
  if (!stat.isFile()) throw Error('unsupported workspace entry: ' + name);
  const fd = fs.openSync(name, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
  try {
    const before = fs.fstatSync(fd);
    if (!before.isFile() || (bytes += before.size) > 256*1024*1024) throw Error('workspace checkpoint exceeds 256 MiB');
    const hash = crypto.createHash('sha256'), buf = Buffer.alloc(65536);
    let n, read = 0;
    while ((n = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      if ((read += n) > before.size) throw Error('workspace changed during checkpoint');
      hash.update(buf.subarray(0,n));
    }
    const after = fs.fstatSync(fd);
    if (read !== before.size || before.mtimeMs !== after.mtimeMs || before.ctimeMs !== after.ctimeMs) throw Error('workspace changed during checkpoint');
    files.push([name, 'file', before.mode & 0o777, hash.digest('hex')]);
  } finally { fs.closeSync(fd); }
}
if (head !== git('rev-parse', 'HEAD').toString().trim() || index !== decode(git('ls-files', '--stage', '-z')) || status !== decode(git('status', '--porcelain=v1', '--branch', '-z', '--untracked-files=all'))) throw Error('workspace changed during checkpoint');
const manifest = JSON.stringify({head, status, index, files});
if (manifest.length > 4*1024*1024) throw Error('workspace manifest exceeds 4 MiB');
console.log(JSON.stringify({policy:1, head, files:files.length, sha256:crypto.createHash('sha256').update(manifest).digest('hex')}));
"#;

/// Bounded identity of source bytes at a safe pause/resume boundary.
pub fn workspace_identity(h: &Host, orb: &str) -> Result<Value> {
    let rec = h.must(orb)?;
    crate::host::ensure_orb_isolation(&rec)?;
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
    let out = std::process::Command::new("timeout")
        .args([
            "-k", "2", "20", "docker", "exec", cid, "timeout", "-k", "2", "15", "bun", "-e",
            WORKSPACE,
        ])
        .output()?;
    if !out.status.success() {
        bail!(
            "workspace checkpoint unavailable (exit {:?})",
            out.status.code()
        );
    }
    let identity: Value =
        serde_json::from_slice(&out.stdout).context("invalid workspace checkpoint")?;
    Ok(identity)
}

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
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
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
            ["F", sha, x, path] => {
                files.push(json!({ "path": path, "sha256": sha, "executable": *x == "x" }))
            }
            ["S", path, name, desc] => {
                skills.push(json!({ "path": path, "name": name, "description": desc }))
            }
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
        let must_exec = path == ".agents/setup"
            || path == ".agents/resume"
            || (path.starts_with("scripts/") && path.ends_with(".sh"));
        if must_exec && f["executable"] == false {
            problems.push(format!("{path} is not executable"));
        }
    }
    for s in &skills {
        if s["name"].as_str().unwrap_or("").is_empty()
            || s["description"].as_str().unwrap_or("").is_empty()
        {
            problems.push(format!(
                "{} lacks name/description frontmatter",
                s["path"].as_str().unwrap_or("")
            ));
        }
    }
    let canon: String = files
        .iter()
        .map(|f| {
            format!(
                "{} {} {}\n",
                f["path"].as_str().unwrap_or(""),
                f["sha256"].as_str().unwrap_or(""),
                f["executable"]
            )
        })
        .collect();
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
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
    let branch = format!("orb/{orb}");
    docker(&[
        "exec",
        "-w",
        "/workspace/project",
        cid,
        "git",
        "checkout",
        "-q",
        "-B",
        &branch,
    ])
    .with_context(|| format!("create branch {branch} in orb {orb}"))?;
    let c = inspect(h, orb)?;
    h.conn.execute(
        "UPDATE orbs SET branch = ?1, contract_digest = ?2, updated_at = ?3 WHERE name = ?4",
        params![branch, c["digest"].as_str(), now_ms(), orb],
    )?;
    Ok(c)
}

/// The shared instructions for a new agent run: bounded AGENTS.md. Skill
/// metadata is rendered separately from the admitted manifest, never from this
/// legacy contract scan. None if the project has no AGENTS.md.
pub fn instructions(h: &Host, orb: &str) -> Result<Option<(String, Value)>> {
    let c = inspect(h, orb)?;
    let Some(agents) = c["files"]
        .as_array()
        .and_then(|f| f.iter().find(|f| f["path"] == "AGENTS.md"))
        .cloned()
    else {
        return Ok(None);
    };
    let rec = h.must(orb)?;
    let cid = rec
        .container_id
        .as_deref()
        .context("orb has no container")?;
    let text = docker(&[
        "exec",
        "-w",
        "/workspace/project",
        cid,
        "head",
        "-c",
        "12000",
        "AGENTS.md",
    ])?;
    let section = format!(
        "## Project instructions (AGENTS.md {}, reviewed in Git)\n\n{}",
        &agents["sha256"].as_str().unwrap_or("")
            [..12.min(agents["sha256"].as_str().unwrap_or("").len())],
        text.trim_end(),
    );
    Ok(Some((
        section,
        json!({ "digest": c["digest"], "agents_md_sha256": agents["sha256"], "skills": c["skills"] }),
    )))
}
