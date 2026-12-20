//! The search helper: a read-only turn that answers a question about the project.

use crate::*;

const SEARCH_SUBAGENT_MAX_QUESTION_BYTES: usize = 1024;
const SEARCH_SUBAGENT_MAX_OUTPUT_BYTES: usize = 8192;

pub(crate) fn search_subagent_spec() -> ToolSpec {
    ToolSpec::builtin(
        "search_subagent",
        "Run a bounded read-only subagent directly on the project (no repo copy) to answer a broad code search question and return only concise conclusions with file paths and line numbers.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "question": {"type": "string", "minLength": 1, "maxLength": SEARCH_SUBAGENT_MAX_QUESTION_BYTES},
                "path": {"type": "string"},
                "max_steps": {"type": "integer", "minimum": 1, "maximum": 6}
            },
            "required": ["question"],
            "additionalProperties": false
        }),
        Effect::ReadOnly,
    )
}

pub(crate) fn validate_subagent_scope(
    root: &Path,
    guarded: &GuardedSet,
    raw_path: Option<&str>,
) -> Result<(PathBuf, Option<String>), String> {
    let Some(raw) = raw_path else {
        return Ok((root.to_path_buf(), None));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return Err("`path` must be a non-empty relative path without control characters".into());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::RootDir
            )
        })
    {
        return Err("`path` must stay inside the project root without `..`".into());
    }
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        if let std::path::Component::Normal(part) = comp {
            cur.push(part);
            let meta = std::fs::symlink_metadata(&cur)
                .map_err(|_| format!("`path` `{trimmed}` does not exist inside the project"))?;
            if meta.file_type().is_symlink() {
                return Err("`path` cannot traverse a symlink".into());
            }
        }
    }
    if guarded.is_guarded(&cur) {
        return Err("`path` is in a protected location".into());
    }
    Ok((cur, Some(trimmed.to_owned())))
}

pub(crate) fn run_subagent_turn<'a>(
    sub: &'a mut Agent,
    prompt: &'a str,
    cancel: CancellationToken,
    final_text: &'a mut String,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AgentError>> + Send + 'a>> {
    Box::pin(sub.turn_asking_with_cancel(
        prompt,
        |ev| {
            if let Update::Text(text) = ev {
                final_text.clear();
                final_text.push_str(text);
            }
        },
        false,
        |_: &Question| Answer::Unavailable,
        cancel,
    ))
}

impl Agent {
    pub(crate) async fn call_search_subagent(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(obj) = call.input.as_object() else {
            return Ok(ToolOutput::error(
                "search_subagent input must be a JSON object",
            ));
        };
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "question" | "path" | "max_steps"))
        {
            return Ok(ToolOutput::error(
                "unexpected input field for search_subagent; allowed: question, path, max_steps",
            ));
        }
        let Some(question) = obj
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
        else {
            return Ok(ToolOutput::error(
                "`question` must be a non-empty string describing what to find",
            ));
        };
        if question.len() > SEARCH_SUBAGENT_MAX_QUESTION_BYTES {
            return Ok(ToolOutput::error(format!(
                "`question` exceeds {SEARCH_SUBAGENT_MAX_QUESTION_BYTES} bytes"
            )));
        }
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
        let (scope_path, scope_rel) =
            match validate_subagent_scope(&self.root, &self.guarded, path_arg) {
                Ok(v) => v,
                Err(err) => return Ok(ToolOutput::error(err)),
            };

        let scope_dir = scope_rel.as_ref().map(|_| scope_path.clone());
        let facts = recode_core::CallFacts {
            reads: vec![scope_path],
            ..recode_core::CallFacts::default()
        };
        let (can_ask, approvals) = gate_channels;
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, spec, &facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        let decision = self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await;
        match decision {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error(
                    "approval is required before running search_subagent",
                ));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error(
                    "modified search_subagent calls are not supported",
                ));
            }
        }

        let mut sub = self.helper_agent(self.helper_model(), &self.root)?;
        sub.profile = AgentProfile::SearchSubagent;
        sub.normal_turn_request_limit = max_steps;
        sub.guarded = self.guarded.clone();
        if let Some(budget) = &self.budget {
            sub.set_budget(budget.clone());
        }
        let guarded_check = self.guarded.clone();
        let parent_allowed = self.execution.read_allowed.clone();
        let read_allowed: Arc<dyn Fn(&Path) -> bool + Send + Sync> = Arc::new(move |p| {
            !guarded_check.is_guarded(p) && parent_allowed.as_ref().is_none_or(|f| f(p))
        });
        sub.set_execution_options(recode_tools::ExecutionOptions {
            cancel: cancel.cloned().or_else(|| self.execution.cancel.clone()),
            read_allowed: Some(Arc::clone(&read_allowed)),
            ..Default::default()
        });

        let scope_note = scope_rel
            .as_deref()
            .map(|rel| format!("Focus search under relative path `{rel}`."))
            .unwrap_or_else(|| "Search anywhere under the project root.".into());
        let prompt = format!(
            "Question: {question}\n{scope_note}\nUse read-only tools only and reply strictly with concise conclusions, file paths, and line numbers."
        );
        let mut final_text = String::new();
        let sub_cancel = cancel.cloned().unwrap_or_default();
        let turn_res =
            run_subagent_turn(&mut sub, &prompt, sub_cancel.clone(), &mut final_text).await;
        let mut hit_limit = match turn_res {
            Ok(()) => false,
            Err(AgentError::Limit(_)) if !final_text.is_empty() => true,
            Err(err @ AgentError::Stop(_)) => return Err(err),
            Err(other) => {
                return Ok(ToolOutput::error(format!(
                    "search_subagent stopped: {other}"
                )));
            }
        };
        if final_text.trim().is_empty() {
            return citations::failed_call("search helper", &citations::Unverified::empty());
        }
        let files = citations::Files {
            root: self.root.clone(),
            scope: scope_dir,
            readable: read_allowed,
        };
        let bad = citations::check_report(&final_text, &files).await?;
        if !bad.is_empty() {
            let unverified = |reason, bad| citations::Unverified { reason, bad };
            if sub.cap_next_turn_to_what_is_left() == 0 {
                let failed = unverified(citations::Reason::NoRequestsLeft, bad);
                return citations::failed_call("search helper", &failed);
            }
            // Sent back once; the corrected report replaces the first.
            let mut again = String::new();
            let correction = citations::correction(&bad);
            hit_limit = match run_subagent_turn(&mut sub, &correction, sub_cancel, &mut again).await
            {
                Ok(()) => false,
                Err(AgentError::Limit(_)) if !again.is_empty() => true,
                Err(err @ AgentError::Stop(_)) => return Err(err),
                Err(other) => {
                    return Ok(ToolOutput::error(format!(
                        "search_subagent stopped while correcting its citations: {other}"
                    )));
                }
            };
            if again.trim().is_empty() {
                let failed = unverified(citations::Reason::EmptyCorrection, bad);
                return citations::failed_call("search helper", &failed);
            }
            let still = citations::check_report(&again, &files).await?;
            if !still.is_empty() {
                let failed = unverified(citations::Reason::StillBad, still);
                return citations::failed_call("search helper", &failed);
            }
            final_text = again;
        }
        // The one exit for the helper's text, however its turns ended.
        let out = helper_output::bounded(
            &final_text,
            SEARCH_SUBAGENT_MAX_OUTPUT_BYTES,
            Some("[conclusion truncated at 8 KiB]"),
        )?;
        Ok(ToolOutput::ok(out.text).with_data(serde_json::json!({
            "steps_budget": max_steps,
            "truncated": out.omitted_bytes > 0,
            "stopped_at_step_limit": hit_limit,
        })))
    }
}

pub(crate) fn is_dedicated_workspace_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "write_file"
            | "patch"
            | "list_files"
            | "search_code"
            | "find_files"
            | "code_graph"
            | "code_impact"
            | "list_symbols"
    )
}

pub(crate) fn clipped_first_line(text: &str, max_chars: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let count = line.chars().count();
    if count <= max_chars {
        line.to_string()
    } else {
        let mut out: String = line.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}
