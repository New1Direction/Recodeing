//! The Librarian subagent: shallow-clones an external repository into an isolated temporary
//! cache and runs a bounded read-only subagent turn to study upstream code, APIs, and history
//! without polluting the main conversation's context window.

use crate::*;
use std::hash::{Hash, Hasher};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const LIBRARIAN_MAX_QUESTION_BYTES: usize = 1024;
const LIBRARIAN_MAX_OUTPUT_BYTES: usize = 8192;
const CLONE_TIMEOUT: Duration = Duration::from_secs(45);

pub(crate) fn librarian_subagent_spec() -> ToolSpec {
    ToolSpec::builtin(
        "librarian_subagent",
        "Shallow-clone or reuse an external repository (e.g. `owner/repo` or `https://github.com/owner/repo`) in an isolated read-only cache and run a bounded subagent to inspect upstream source code, types, and patterns.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "repo": {
                    "type": "string",
                    "description": "External repository shorthand (`owner/repo`), HTTPS git URL (`https://github.com/owner/repo`), or `file:///abs/path` local git repo.",
                    "minLength": 3,
                    "maxLength": 512
                },
                "question": {
                    "type": "string",
                    "description": "Specific upstream code or architecture question to answer with file paths and line numbers.",
                    "minLength": 1,
                    "maxLength": LIBRARIAN_MAX_QUESTION_BYTES
                },
                "rev": {
                    "type": "string",
                    "description": "Optional branch or tag name to check out."
                },
                "path": {
                    "type": "string",
                    "description": "Optional relative subdirectory inside the external repository."
                },
                "max_steps": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 6
                }
            },
            "required": ["repo", "question"],
            "additionalProperties": false
        }),
        Effect::ReadOnly,
    )
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedRepoSpec {
    pub display: String,
    pub clone_source: String,
    pub network_url: Option<String>,
    pub local_source: Option<PathBuf>,
    pub cache_slug: String,
}

fn valid_slug_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && part != "."
        && part != ".."
        && !part.starts_with('-')
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub(crate) fn parse_repo_spec(raw: &str) -> Result<ResolvedRepoSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        return Err("`repo` must be a valid `owner/repo` shorthand or `https://` git URL".into());
    }

    if let Some(rest) = trimmed.strip_prefix("file://") {
        let local = PathBuf::from(rest);
        if !local.is_absolute() {
            return Err("`file://` repository path must be absolute".into());
        }
        let canon = local
            .canonicalize()
            .map_err(|_| "`file://` repository path does not exist".to_string())?;
        if !canon.is_dir() {
            return Err("`file://` repository path is not a directory".into());
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        canon.to_string_lossy().hash(&mut hasher);
        let digest = format!("{:016x}", hasher.finish());
        let name = canon
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| valid_slug_part(s))
            .unwrap_or("local")
            .to_owned();
        let cache_slug = format!("local__{name}__{digest}");
        return Ok(ResolvedRepoSpec {
            display: format!("local:{name}"),
            clone_source: canon.to_string_lossy().into_owned(),
            network_url: None,
            local_source: Some(canon),
            cache_slug,
        });
    }

    if let Some(rest) = trimmed.strip_prefix("https://") {
        let clean = rest.trim_end_matches('/').trim_end_matches(".git");
        let parts: Vec<&str> = clean.split('/').collect();
        if parts.len() < 3 {
            return Err("HTTPS repository URL must include host, owner, and repo".into());
        }
        let host = parts[0].to_ascii_lowercase();
        if !matches!(
            host.as_str(),
            "github.com" | "gitlab.com" | "codeberg.org" | "bitbucket.org"
        ) {
            return Err(
                "HTTPS repository host must be github.com, gitlab.com, codeberg.org, or bitbucket.org"
                    .into(),
            );
        }
        if !parts[1..].iter().all(|p| valid_slug_part(p)) {
            return Err("HTTPS repository URL contains invalid path segments".into());
        }
        let owner_repo = parts[1..].join("/");
        let url = format!("https://{host}/{owner_repo}.git");
        let slug = format!(
            "{}__{}",
            host.replace('.', "_"),
            owner_repo.replace('/', "__")
        );
        return Ok(ResolvedRepoSpec {
            display: format!("{host}/{owner_repo}"),
            clone_source: url.clone(),
            network_url: Some(url),
            local_source: None,
            cache_slug: slug,
        });
    }

    let clean = trimmed.trim_end_matches('/').trim_end_matches(".git");
    let mut split = clean.split('/');
    let (Some(owner), Some(repo), None) = (split.next(), split.next(), split.next()) else {
        return Err(
            "`repo` must be `owner/repo` (GitHub) or an `https://github.com/owner/repo` URL".into(),
        );
    };
    if !valid_slug_part(owner) || !valid_slug_part(repo) {
        return Err("`owner/repo` contains unsupported characters".into());
    }
    let url = format!("https://github.com/{owner}/{repo}.git");
    Ok(ResolvedRepoSpec {
        display: format!("{owner}/{repo}"),
        clone_source: url.clone(),
        network_url: Some(url),
        local_source: None,
        cache_slug: format!("github_com__{owner}__{repo}"),
    })
}

fn validate_git_rev(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.len() > 128
        || s.starts_with('-')
        || s.contains("..")
        || s.contains("@{")
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err("`rev` must be a clean branch or tag name".into());
    }
    Ok(Some(s.to_owned()))
}

async fn ensure_shallow_checkout(
    spec: &ResolvedRepoSpec,
    rev: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let base = std::env::temp_dir().join("recode-librarian");
    std::fs::create_dir_all(&base)
        .map_err(|e| format!("could not create librarian cache directory: {e}"))?;
    let slug = match rev {
        Some(r) => format!("{}__{}", spec.cache_slug, r.replace('/', "_")),
        None => spec.cache_slug.clone(),
    };
    let dest = base.join(slug);
    if !dest.join(".git").exists() {
        if dest.exists() {
            let _ = std::fs::remove_dir_all(&dest);
        }
        let mut cmd = Command::new("git");
        if spec.local_source.is_some() {
            cmd.args(["-c", "protocol.file.allow=always"]);
        } else {
            cmd.env("GIT_PROTOCOL_FROM_USER", "0");
        }
        cmd.arg("clone")
            .arg("--depth")
            .arg("1")
            .arg("--single-branch");
        if let Some(r) = rev {
            cmd.arg("--branch").arg(r);
        }
        cmd.arg("--")
            .arg(&spec.clone_source)
            .arg(&dest)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let out = tokio::time::timeout(CLONE_TIMEOUT, cmd.output())
            .await
            .map_err(|_| "git clone timed out after 45s".to_string())?
            .map_err(|e| format!("failed to run git clone: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let line = stderr
                .lines()
                .rfind(|l| !l.trim().is_empty())
                .unwrap_or("clone failed")
                .trim();
            return Err(format!("could not clone `{}`: {line}", spec.display));
        }
    }

    let canon = dest
        .canonicalize()
        .map_err(|e| format!("could not resolve cloned repository path: {e}"))?;
    let head = read_head_short(&canon)
        .await
        .unwrap_or_else(|| "HEAD".into());
    Ok((canon, head))
}

async fn read_head_short(repo_dir: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .arg("rev-parse")
        .arg("--short")
        .arg("HEAD")
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

impl Agent {
    pub(crate) async fn call_librarian_subagent(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(obj) = call.input.as_object() else {
            return Ok(ToolOutput::error(
                "librarian_subagent input must be a JSON object",
            ));
        };
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "repo" | "question" | "rev" | "path" | "max_steps"
            )
        }) {
            return Ok(ToolOutput::error(
                "unexpected input field for librarian_subagent; allowed: repo, question, rev, path, max_steps",
            ));
        }
        let Some(raw_repo) = obj.get("repo").and_then(Value::as_str) else {
            return Ok(ToolOutput::error("`repo` must be a non-empty string"));
        };
        let repo_spec = match parse_repo_spec(raw_repo) {
            Ok(s) => s,
            Err(e) => return Ok(ToolOutput::error(e)),
        };
        if let Some(local_src) = &repo_spec.local_source
            && self.guarded.is_guarded(local_src)
        {
            return Ok(ToolOutput::error(
                "`repo` points to a protected local directory",
            ));
        }
        let Some(question) = obj
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
        else {
            return Ok(ToolOutput::error("`question` must be a non-empty string"));
        };
        if question.len() > LIBRARIAN_MAX_QUESTION_BYTES {
            return Ok(ToolOutput::error(format!(
                "`question` exceeds {LIBRARIAN_MAX_QUESTION_BYTES} bytes"
            )));
        }
        let rev = match obj.get("rev") {
            None => None,
            Some(Value::String(s)) => match validate_git_rev(Some(s)) {
                Ok(v) => v,
                Err(e) => return Ok(ToolOutput::error(e)),
            },
            Some(_) => return Ok(ToolOutput::error("`rev` must be a string")),
        };
        let path_arg = match obj.get("path") {
            None => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => return Ok(ToolOutput::error("`path` must be a string")),
        };
        let max_steps = match obj.get("max_steps") {
            None => 4usize,
            Some(v) => match v.as_u64().filter(|n| (1..=6).contains(n)) {
                Some(n) => n as usize,
                None => {
                    return Ok(ToolOutput::error(
                        "`max_steps` must be an integer between 1 and 6",
                    ));
                }
            },
        };

        let mut facts = recode_core::CallFacts::default();
        if let Some(url) = &repo_spec.network_url {
            facts.urls.push(url.clone());
        }
        if let Some(local) = &repo_spec.local_source {
            facts.reads.push(local.clone());
        }
        let (can_ask, approvals) = gate_channels;
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, spec, &facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        match self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await
        {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error(
                    "approval is required before running librarian_subagent",
                ));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error(
                    "modified librarian_subagent calls are not supported",
                ));
            }
        }

        let (repo_root, head_sha) = match ensure_shallow_checkout(&repo_spec, rev.as_deref()).await
        {
            Ok(v) => v,
            Err(e) => return Ok(ToolOutput::error(e)),
        };

        let mut sub = self.helper_agent(self.helper_model(), &repo_root)?;
        sub.profile = AgentProfile::SearchSubagent;
        sub.normal_turn_request_limit = max_steps;
        if let Some(budget) = &self.budget {
            sub.set_budget(budget.clone());
        }
        let (scope_path, scope_rel) =
            match validate_subagent_scope(&repo_root, &sub.guarded, path_arg) {
                Ok(v) => v,
                Err(e) => return Ok(ToolOutput::error(e)),
            };
        let scope_dir = scope_rel.as_ref().map(|_| scope_path);

        let guarded_check = sub.guarded.clone();
        let read_allowed: Arc<dyn Fn(&Path) -> bool + Send + Sync> =
            Arc::new(move |p| !guarded_check.is_guarded(p));
        sub.set_execution_options(recode_tools::ExecutionOptions {
            cancel: cancel.cloned().or_else(|| self.execution.cancel.clone()),
            read_allowed: Some(Arc::clone(&read_allowed)),
            ..Default::default()
        });

        let scope_note = scope_rel
            .as_deref()
            .map(|rel| format!("Focus inside relative path `{rel}`."))
            .unwrap_or_else(|| "Inspect anywhere inside this external repository.".into());
        let prompt = format!(
            "External repository: {} (commit {})\nQuestion: {question}\n{scope_note}\nUse read-only tools only and reply with concise conclusions citing relative file paths and line numbers.",
            repo_spec.display, head_sha
        );

        let mut final_text = String::new();
        let sub_cancel = cancel.cloned().unwrap_or_default();
        let hit_limit =
            match run_subagent_turn(&mut sub, &prompt, sub_cancel, &mut final_text).await {
                Ok(()) => false,
                Err(AgentError::Limit(_)) if !final_text.is_empty() => true,
                Err(err @ AgentError::Stop(_)) => return Err(err),
                Err(other) => {
                    return Ok(ToolOutput::error(format!(
                        "librarian_subagent stopped: {other}"
                    )));
                }
            };
        if final_text.trim().is_empty() {
            return citations::failed_call("librarian helper", &citations::Unverified::empty());
        }
        let _ = scope_dir;
        let header = format!("[Librarian · {} @ {}]\n", repo_spec.display, head_sha);
        let combined = format!("{header}{final_text}");
        let out = helper_output::bounded(
            &combined,
            LIBRARIAN_MAX_OUTPUT_BYTES,
            Some("[conclusion truncated at 8 KiB]"),
        )?;
        Ok(ToolOutput::ok(out.text).with_data(serde_json::json!({
            "repo": repo_spec.display,
            "commit": head_sha,
            "steps_budget": max_steps,
            "truncated": out.omitted_bytes > 0,
            "stopped_at_step_limit": hit_limit,
        })))
    }
}
