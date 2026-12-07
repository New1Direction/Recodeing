//! Project registry (Mission 2).
//!
//! A project is a reviewed description of a repository: where it lives, how
//! to prepare an orb for it, which test commands are approved, which one
//! verification uses, and what an agent working on it must never do. Specs
//! live in Git (`projects/<id>.toml`), reviewed like code, and are loaded into
//! host.db with `orbd host project add --file …`; the digest of the loaded
//! spec is recorded so every run can say which rules it ran under.
//!
//! Enforcement layers for `restrictions`, strongest first:
//! 1. no secrets in the orb (nothing to sign or pay with, no production URLs);
//! 2. the network: `restricted` runs reach only `allow_egress`, audited;
//! 3. effects: connector effects (deploy, payment, …) are refused unless listed;
//!    pushes are refused unless `push = true`;
//! 4. `forbidden_commands`: regexes refused before a command reaches the orb
//!    (defence in depth; a determined shell can evade a denylist, which is why
//!    1–3 come first).

use crate::util::{now_ms, sha256_hex};
use anyhow::{Context, Result, bail};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCommand {
    pub name: String,
    pub command: String,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

fn default_timeout() -> u64 {
    900
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verification {
    /// Name of the approved test command verification runs.
    pub test: String,
    /// Paths whose existing files no run may change (e.g. the test suite):
    /// restored before independent verification; new files are allowed.
    #[serde(default)]
    pub protect: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restrictions {
    #[serde(default = "default_network")]
    pub network: String,
    #[serde(default)]
    pub allow_egress: Vec<String>,
    #[serde(default)]
    pub forbidden_commands: Vec<String>,
    /// Connector effect kinds agents may request (with human approval). Empty: none.
    #[serde(default)]
    pub effects: Vec<String>,
    #[serde(default)]
    pub push: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_network() -> String {
    "restricted".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spec {
    pub id: String,
    pub url: String,
    pub identity: String,
    pub default_branch: String,
    #[serde(default)]
    pub setup: Option<String>,
    pub tests: Vec<TestCommand>,
    pub verification: Verification,
    pub restrictions: Restrictions,
}

impl Spec {
    pub fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            bail!("project id must be [A-Za-z0-9._-]+");
        }
        if !crate::host::is_url(&self.url) {
            bail!("project url must be a git URL");
        }
        if !matches!(self.restrictions.network.as_str(), "restricted" | "full") {
            bail!("restrictions.network must be restricted or full");
        }
        if !self.tests.iter().any(|t| t.name == self.verification.test) {
            bail!(
                "verification.test {:?} is not one of the approved tests",
                self.verification.test
            );
        }
        for test in &self.tests {
            if test.command.trim().is_empty() {
                bail!(
                    "test command for {:?} cannot be empty or whitespace-only",
                    test.name
                );
            }
        }
        for p in &self.restrictions.forbidden_commands {
            Regex::new(p).with_context(|| format!("forbidden_commands: bad regex {p:?}"))?;
        }
        Ok(())
    }

    pub fn test(&self, name: &str) -> Option<&TestCommand> {
        self.tests.iter().find(|t| t.name == name)
    }

    pub fn verification_test(&self) -> &TestCommand {
        self.test(&self.verification.test).expect("validated")
    }

    /// The first forbidden pattern a command matches, if any.
    pub fn forbidden(&self, cmd: &str) -> Option<String> {
        self.restrictions
            .forbidden_commands
            .iter()
            .find(|p| Regex::new(p).map(|r| r.is_match(cmd)).unwrap_or(true))
            .cloned()
    }
}

pub fn parse(text: &str) -> Result<Spec> {
    let s: Spec = toml::from_str(text).context("project spec")?;
    s.validate()?;
    Ok(s)
}

pub fn add(conn: &Connection, text: &str) -> Result<Spec> {
    let s = parse(text)?;
    conn.execute(
        "INSERT INTO projects (id, url, identity, default_branch, setup, tests, verification, restrictions, spec_sha256, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
         ON CONFLICT(id) DO UPDATE SET url = ?2, identity = ?3, default_branch = ?4, setup = ?5, tests = ?6, verification = ?7,
           restrictions = ?8, spec_sha256 = ?9, updated_at = ?10",
        params![s.id, s.url, s.identity, s.default_branch, s.setup, serde_json::to_string(&s.tests)?,
                serde_json::to_string(&s.verification)?, serde_json::to_string(&s.restrictions)?,
                sha256_hex(text.as_bytes()), now_ms()],
    )?;
    Ok(s)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<(Spec, String)>> {
    conn.query_row(
        "SELECT id, url, identity, default_branch, setup, tests, verification, restrictions, spec_sha256 FROM projects WHERE id = ?1",
        [id],
        |r| {
            let j = |i: usize| -> rusqlite::Result<String> { r.get(i) };
            Ok((
                Spec {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    identity: r.get(2)?,
                    default_branch: r.get(3)?,
                    setup: r.get(4)?,
                    tests: serde_json::from_str(&j(5)?).unwrap_or_default(),
                    verification: serde_json::from_str(&j(6)?).unwrap_or(Verification { test: String::new(), protect: vec![] }),
                    restrictions: serde_json::from_str(&j(7)?).unwrap_or(Restrictions {
                        network: "restricted".into(), allow_egress: vec![], forbidden_commands: vec![], effects: vec![], push: false, notes: None,
                    }),
                },
                r.get(8)?,
            ))
        },
    )
    .optional()
    .map_err(Into::into)
}

pub fn must(conn: &Connection, id: &str) -> Result<(Spec, String)> {
    get(conn, id)?.with_context(|| {
        format!(
            "no project {id:?} in the registry (orbd host project add --file projects/<id>.toml)"
        )
    })
}

pub fn list(conn: &Connection) -> Result<Vec<Value>> {
    let mut st = conn.prepare(
        "SELECT id, identity, default_branch, spec_sha256, updated_at FROM projects ORDER BY id",
    )?;
    let v = st
        .query_map([], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "identity": r.get::<_, String>(1)?, "default_branch": r.get::<_, String>(2)?,
            "spec_sha256": r.get::<_, String>(3)?, "updated_at": r.get::<_, i64>(4)? })))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(v)
}

/// Resolve a user's words ("repo.ing", "New1Direction/repo.ing", a URL) to a
/// registered project. Never guesses: no match is an error the caller must
/// surface (Pilot asks the user).
pub fn resolve(conn: &Connection, needle: &str) -> Result<Option<String>> {
    let n = needle
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_ascii_lowercase();
    let n = n
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .to_string();
    let mut st = conn.prepare("SELECT id, url, identity FROM projects")?;
    let rows: Vec<(String, String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, url, identity) in rows {
        let url_n = url
            .to_ascii_lowercase()
            .trim_end_matches(".git")
            .trim_start_matches("https://")
            .to_string();
        let ident = identity.to_ascii_lowercase();
        let short = ident.split('/').skip(1).collect::<Vec<_>>().join("/");
        if n == id.to_ascii_lowercase() || n == url_n || n == ident || n == short {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = r#"
id = "demo"
url = "https://github.com/acme/demo"
identity = "github.com/acme/demo"
default_branch = "main"
setup = "npm ci"
[[tests]]
name = "quick"
command = "node --test"
[verification]
test = "quick"
[restrictions]
allow_egress = ["registry.npmjs.org"]
forbidden_commands = ['npm\s+run\s+(worker|deploy)', '\bgit\s+push\b']
"#;

    #[test]
    fn specs_validate_resolve_and_forbid() {
        let c = crate::db::open_with(
            std::path::Path::new(":memory:"),
            crate::host::HOST_MIGRATIONS,
        )
        .unwrap();
        let s = add(&c, SPEC).unwrap();
        assert_eq!(
            s.restrictions.network, "restricted",
            "restricted by default"
        );
        for n in [
            "demo",
            "acme/demo",
            "https://github.com/acme/demo.git",
            "github.com/acme/demo",
        ] {
            assert_eq!(resolve(&c, n).unwrap().as_deref(), Some("demo"), "{n}");
        }
        assert_eq!(
            resolve(&c, "repo.ing").unwrap(),
            None,
            "unknown projects are never guessed"
        );
        assert!(s.forbidden("npm run worker").is_some());
        assert!(s.forbidden("cd x && git push origin main").is_some());
        assert!(s.forbidden("npm run test:trade").is_none());
        assert!(
            parse(&SPEC.replace("test = \"quick\"", "test = \"nope\"")).is_err(),
            "verification must name an approved test"
        );
        assert!(
            parse(&SPEC.replace("'\\bgit\\s+push\\b'", "'(('")).is_err(),
            "bad regex rejected"
        );
        let (got, sha) = must(&c, "demo").unwrap();
        assert_eq!(got.verification_test().command, "node --test");
        assert_eq!(sha, sha256_hex(SPEC.as_bytes()));
    }

    #[test]
    fn reject_empty_and_whitespace_only_test_commands() {
        // Valid command should pass
        assert!(parse(SPEC).is_ok(), "valid command should pass");

        // Empty command should fail
        let empty = SPEC.replace(r#"command = "node --test""#, r#"command = """#);
        assert!(parse(&empty).is_err(), "empty command should be rejected");

        // Whitespace-only command should fail
        let whitespace = SPEC.replace(r#"command = "node --test""#, r#"command = "   ""#);
        assert!(
            parse(&whitespace).is_err(),
            "whitespace-only command should be rejected"
        );

        // Tab-only command should fail
        let tabs = SPEC.replace(r#"command = "node --test""#, r#"command = "\t\t""#);
        assert!(parse(&tabs).is_err(), "tab-only command should be rejected");

        // Command with valid text should pass
        let valid = SPEC.replace(r#"command = "node --test""#, r#"command = "  npm test  ""#);
        assert!(
            parse(&valid).is_ok(),
            "command with valid text should pass even with surrounding whitespace"
        );
    }
}
