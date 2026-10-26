//! Progressive-disclosure task procedures and Agent Skills, shared by engines.
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use crate::{docker::docker, host::Host};

const BUILTINS: &[(&str, &str)] = &[
    ("bug-fix", include_str!("../agent/skills/bug-fixing/SKILL.md")),
    ("feature", include_str!("../agent/skills/feature-building/SKILL.md")),
    ("refactoring", include_str!("../agent/skills/refactoring/SKILL.md")),
    ("perf", include_str!("../agent/skills/optimizing-performance/SKILL.md")),
    ("investigation", include_str!("../agent/skills/investigating/SKILL.md")),
    ("session-pickup", include_str!("../agent/skills/resuming-session/SKILL.md")),
    ("pause-safely", include_str!("../agent/skills/pausing-safely/SKILL.md")),
    ("create-verification-skill", include_str!("../agent/skills/creating-verification-skill/SKILL.md")),
    ("maintain-verification-skill", include_str!("../agent/skills/maintaining-verification-skill/SKILL.md")),
    ("interrogate", include_str!("../agent/skills/interrogating/SKILL.md")),
];
const SCANNER: &str = include_str!("../worker/skills.ts");

pub fn metadata(text: &str, directory: &str) -> Result<Value> {
    let normalized = text.replace("\r\n", "\n");
    let front = normalized.strip_prefix("---\n").context("missing YAML frontmatter")?
        .split_once("\n---\n").context("unterminated YAML frontmatter")?.0;
    let v: Value = serde_yaml::from_str(front)?;
    let name = v["name"].as_str().context("skill name required")?;
    let description = v["description"].as_str().context("skill description required")?;
    if name != directory || name.is_empty() || name.len() > 64 || name.starts_with('-') || name.ends_with('-')
        || name.contains("--") || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || description.trim().is_empty() || description.len() > 1024 {
        bail!("invalid Agent Skills name/description for {directory}");
    }
    if let Some(cmd) = v.pointer("/metadata/imorb/verify-command") {
        if cmd.as_str().filter(|s| !s.trim().is_empty()).is_none() {
            bail!("metadata.imorb.verify-command must be a nonempty string");
        }
    }
    Ok(v)
}

pub fn builtin(name: &str) -> Option<&'static str> {
    BUILTINS.iter().find(|(alias, text)| *alias == name || text.lines().any(|l| l == format!("name: {name}")))
        .map(|(_, text)| *text)
}

fn host_resource(base: &std::path::Path, resource: &str) -> Result<String> {
    if std::path::Path::new(resource).is_absolute() { bail!("absolute skill resource refused"); }
    let root = base.canonicalize()?;
    let path = root.join(resource).canonicalize()?;
    if !path.starts_with(&root) { bail!("skill resource escapes its directory"); }
    let meta = path.metadata()?;
    if !meta.is_file() || meta.len() > 256 * 1024 { bail!("skill resource must be a file of at most 256 KiB"); }
    Ok(std::fs::read_to_string(path)?)
}

fn user_skills(home: &std::path::Path) -> Result<Vec<Value>> {
    let mut entries = vec![];
    // Only these instruction-bearing directories are inspected, never home
    // settings, provider credentials, hooks, or executable server configuration.
    for root in [home.join(".config/agents/skills"), home.join(".agents/skills")] {
        if !root.exists() || root.symlink_metadata()?.file_type().is_symlink() { continue; }
        let mut dirs = std::fs::read_dir(root)?.collect::<std::io::Result<Vec<_>>>()?;
        dirs.sort_by_key(|d| d.file_name());
        for dir in dirs {
            if !dir.file_type()?.is_dir() { continue; }
            let path = dir.path().join("SKILL.md");
            if !path.exists() || !path.symlink_metadata()?.is_file() { continue; }
            entries.push(json!({ "scope": "user", "location": "host", "path": path,
                "text": host_resource(&dir.path(), "SKILL.md")? }));
        }
    }
    Ok(entries)
}

pub fn discover(h: &Host, orb: &str) -> Result<Vec<Value>> {
    let rec = h.must(orb)?;
    let cid = rec.container_id.as_deref().context("orb has no container")?;
    let raw = docker(&["exec", cid, "bun", "-e", SCANNER])?;
    let orb_entries: Vec<Value> = serde_json::from_str(&raw)?;
    let mut entries: Vec<Value> = orb_entries.iter().filter(|e| e["scope"] == "project").cloned().collect();
    if let Some(home) = std::env::var_os("HOME") { entries.extend(user_skills(std::path::Path::new(&home))?); }
    entries.extend(orb_entries.into_iter().filter(|e| e["scope"] == "user"));
    for e in &mut entries {
        let path = std::path::Path::new(e["path"].as_str().context("skill path")?);
        let dir = path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()).context("skill directory")?;
        e["metadata"] = metadata(e["text"].as_str().unwrap_or(""), dir).with_context(|| format!("invalid skill {}", path.display()))?;
    }
    // Project wins over user; user roots are in documented precedence order.
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| seen.insert(e["metadata"]["name"].as_str().unwrap_or("").to_string()));
    Ok(entries)
}

pub fn index(entries: &[Value]) -> String {
    let mut out = String::from("## Task procedures and skills\nUse load_skill with the matching playbook alias before working; re-route when task type changes. Load only relevant procedures, not every principle. session-pickup applies to handoffs; pause-safely requires an explicit pause request. Read verify skills and their feature maps for project checks.\n");
    for (alias, text) in BUILTINS {
        out.push_str(&format!("- {alias}: {}\n", text.lines().find_map(|l| l.strip_prefix("description: ")).unwrap_or("")));
    }
    for e in entries {
        out.push_str(&format!("- {}:{}: {}\n", e["scope"].as_str().unwrap_or(""), e["metadata"]["name"].as_str().unwrap_or(""), e["metadata"]["description"].as_str().unwrap_or("")));
    }
    out
}

pub fn load(h: &Host, orb: &str, name: &str, resource: &str) -> Result<Value> {
    if let Some(text) = builtin(name) {
        if resource != "SKILL.md" { bail!("bundled procedures contain only SKILL.md"); }
        return Ok(json!({ "name": name, "scope": "builtin", "text": text, "license": include_str!("../agent/skills/LICENSE") }));
    }
    let entries = discover(h, orb)?;
    let e = entries.iter().find(|e| name == format!("{}:{}", e["scope"].as_str().unwrap_or(""), e["metadata"]["name"].as_str().unwrap_or("")))
        .context("skill not found; use the scoped name from the index")?;
    let base = std::path::Path::new(e["path"].as_str().unwrap()).parent().unwrap().to_string_lossy();
    let text = if e["location"] == "host" {
        host_resource(std::path::Path::new(base.as_ref()), resource)?
    } else {
        let rec = h.must(orb)?;
        docker(&["exec", rec.container_id.as_deref().context("orb has no container")?, "bun", "-e", SCANNER, "--", "resource", &base, resource])?
    };
    Ok(json!({ "name": name, "base": base, "resource": resource, "text": text }))
}

pub fn verification_command(operator: &str, entries: &[Value]) -> String {
    let mut commands = vec![operator.to_string()];
    for e in entries.iter().filter(|e| e["scope"] == "project") {
        if let Some(cmd) = e.pointer("/metadata/metadata/imorb/verify-command").and_then(Value::as_str) {
            if !commands.iter().any(|c| c == cmd) { commands.push(cmd.to_string()); }
        }
    }
    commands.iter().map(|c| format!("bash -o pipefail -c {}", crate::coder::shell_quote(c))).collect::<Vec<_>>().join(" && ")
}

pub fn review_model(writer: &str, reviewer: &str) -> Result<()> {
    let normalize = |s: &str| s.trim().split(':').next().unwrap_or("").rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    let w = normalize(writer);
    let r = normalize(reviewer);
    if r.is_empty() || r == w || ["auto", "inherit-parent"].contains(&r.as_str()) || ["auto", "inherit-parent"].contains(&w.as_str()) {
        bail!("ORBD_REVIEW_MODEL must name a concrete model different from the writer");
    }
    Ok(())
}

/// Fail closed on malformed prose, missing buckets, or unsupported approval.
pub fn review_verdict(text: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(text).context("review must return JSON")?;
    for bucket in ["act_on", "consider", "noted", "dismissed"] {
        let findings = v[bucket].as_array().with_context(|| format!("review lacks {bucket} array"))?;
        for finding in findings {
            for field in ["location", "finding", "evidence"] {
                if finding[field].as_str().filter(|s| !s.trim().is_empty()).is_none() {
                    bail!("review {bucket} finding lacks {field}");
                }
            }
        }
    }
    if v["agreement"].as_str().filter(|s| !s.trim().is_empty()).is_none() {
        bail!("review lacks agreement rationale");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn procedures_have_valid_metadata_and_stay_out_of_index() {
        for (alias, text) in BUILTINS {
            let name = text.lines().find_map(|s| s.strip_prefix("name: ")).unwrap();
            assert_eq!(metadata(text, name).unwrap()["name"], name);
            assert_eq!(builtin(alias), Some(*text));
            assert_eq!(builtin(name), Some(*text));
        }
        assert!(!index(&[]).contains("Binary-search"));
        assert!(!index(&[]).contains("Capture a baseline on the matching user surface"));
    }

    #[test]
    fn agent_skills_yaml_and_declared_checks_preserve_failures_and_scope() {
        let text = "---\r\nname: verifying-app\r\ndescription: >\r\n  Checks the app:\r\n  use before completion.\r\nmetadata:\r\n  imorb:\r\n    verify-command: \"test 7 -eq 9\"\r\n---\r\nBody\r\n";
        let m = metadata(text, "verifying-app").unwrap();
        assert_eq!(m["description"], "Checks the app: use before completion.\n");
        assert!(metadata(text, "other").is_err());
        assert!(metadata("name: invalid\ndescription: not frontmatter", "invalid").is_err());
        let entry = json!({ "scope": "project", "metadata": m });
        let command = verification_command("true", &[entry.clone()]);
        assert!(!Command::new("bash").args(["-c", &command]).status().unwrap().success());
        let user = json!({ "scope": "user", "metadata": entry["metadata"] });
        assert!(Command::new("bash").args(["-c", &verification_command("true", &[user])]).status().unwrap().success());
        assert!(!Command::new("bash").args(["-c", &verification_command("false | true", &[])]).status().unwrap().success());
    }

    #[test]
    fn review_requires_different_concrete_model_and_evidenced_verdict() {
        for other in ["vendor/writer", "WRITER", "vendor/writer:online", "auto", "inherit-parent", "openrouter/auto", ""] {
            assert!(review_model("vendor/writer", other).is_err(), "{other}");
        }
        assert!(review_model("vendor/writer", "other/reviewer").is_ok());
        assert!(review_model("auto", "other/reviewer").is_err());
        assert!(review_verdict("looks good").is_err());
        assert!(review_verdict(r#"{"act_on":[]}"#).is_err());
        let mut good = json!({ "act_on": [], "consider": [], "noted": [], "dismissed": [], "agreement": "No reachable defects found in supplied context" });
        assert!(review_verdict(&good.to_string()).is_ok());
        good["act_on"] = json!([{"finding":"broken"}]);
        assert!(review_verdict(&good.to_string()).is_err());
    }
}
