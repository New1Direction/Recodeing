//! Finishing a tool call, preparing built-in tools, and the paths a call read or wrote.

use crate::*;

/// Why existing files may not be replaced yet.
pub(crate) struct Unread {
    /// For the model.
    pub(crate) text: String,
    /// `not_read`, or `changed_since_read` when something else changed them meanwhile.
    code: &'static str,
}

impl Agent {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn finish_tool_call(
        &self,
        run: Option<&RunId>,
        tools: &mcp::Snapshot,
        call: ToolCall,
        output: ToolOutput,
        took: Took,
        cancel: &CancellationToken,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<Block, AgentError> {
        let ended = self.recorder.as_ref();
        let ended = ended.map(|recorder| {
            (
                call.id.clone(),
                recorder.ended(&call.id, &output, took.times),
            )
        });
        let ms = took.ms;
        let answer = self
            .answer_of_call(
                run,
                tools,
                call,
                output,
                ms,
                cancel,
                on_update,
                on_observation,
            )
            .await;
        if let Some((call, ended)) = ended {
            self.record(|recorder| recorder.tool_ended(&call, ended, answer.as_ref().ok()));
        }
        answer
    }

    /// What the model gets as the answer of a call, noted in the journal and shown.
    #[allow(clippy::too_many_arguments)]
    async fn answer_of_call(
        &self,
        run: Option<&RunId>,
        tools: &mcp::Snapshot,
        call: ToolCall,
        mut output: ToolOutput,
        duration_ms: u64,
        cancel: &CancellationToken,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<Block, AgentError> {
        // What a call found or did until the person stopped the turn is part of the conversation that goes on.
        if cancel.is_cancelled() && !self.is_stopped(cancel) {
            return Err(crate::check_run::interrupted());
        }
        for part in &mut output.parts {
            if let Part::Text { text } = part {
                *text = clean_text(text)?;
            }
        }
        if tools.external.contains_key(&call.name) {
            require_clean(&serde_json::to_value(&output)?)?;
        }
        if is_dedicated_workspace_tool(&call.name) {
            if let Ok(mut guard) = self.last_dedicated_tool_failure.lock() {
                if output.is_error {
                    *guard = Some((call.name.clone(), clipped_first_line(&output.text(), 160)));
                } else {
                    *guard = None;
                }
            }
        } else if call.name == "execute_command"
            && let Some((prev_tool, prev_reason)) = self
                .last_dedicated_tool_failure
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
            && let Some(map) = output.data.as_object_mut()
        {
            map.insert(
                "shell_fallback_after".to_string(),
                serde_json::json!({"tool": prev_tool, "reason": prev_reason}),
            );
        }
        // The files the call showed the model are noted before hooks run: a file that a hook then
        // changes counts as changed since the model saw it.
        if !output.is_error {
            let mut seen = Vec::new();
            push_seen_paths_for_call(&call, &self.root, &mut seen);
            self.record_read_paths(seen);
        }
        self.count_failure(&call, output.is_error);
        let from_hooks = self
            .after_tool_hooks(&call, &output, on_update, cancel)
            .await?;
        output.parts.extend(from_hooks.clone());
        let output_hash = checked_hash(&output.parts)?;
        if let (Some(session), Some(run)) = (&self.session, run) {
            let result = ToolResult {
                is_error: output.is_error,
                output_hash: Some(output_hash),
                duration_ms: None,
            };
            let run = run.clone();
            let call_id = call.id.clone();
            blocking(session.store.clone(), move |db| {
                db.tool_result(&run, &call_id, &result)?;
                Ok(())
            })
            .await?;
        }
        on_observation(TurnObservation::ToolFinished {
            call: &call,
            output: &output,
            duration_ms,
        });
        on_update(Update::ToolResult(&output));
        let programs = self.outside_sandbox.take_notice();
        for notice in programs.iter().chain(&self.folder_network.take_notices()) {
            on_update(Update::Notice(notice));
        }
        if call.name == "ask_choice"
            && output.data.get("answer_required").and_then(Value::as_bool) == Some(true)
        {
            return Err(AgentError::Stop(
                "an answer is required; start a new interactive conversation and review earlier changes"
                    .into(),
            ));
        }
        if let Some(error) = batch_read::interruption_for_unknown(&call, &output) {
            return Err(error);
        }
        if !output.is_error {
            self.record_preview(&call, &output);
            if self.dedup_unchanged_reads
                && call.name == "read_file"
                && let Some(raw_path) = call.input.get("path").and_then(Value::as_str)
            {
                let lexical =
                    recode_gate::paths::normalize(Path::new(raw_path), &self.root).lexical;
                let sha = self
                    .read_file_hashes
                    .lock()
                    .ok()
                    .and_then(|g| g.get(&lexical).copied());
                if let Some(sha) = sha
                    && let Ok(mut dedup) = self.read_dedup.lock()
                {
                    let replaced = dedup.record_or_dedup(&self.root, &call, sha, &mut output);
                    output.parts.extend(from_hooks.filter(|_| replaced));
                }
            }
        }
        match self.record_loop_breaker(&call, &output) {
            super::loop_breaker::BreakerAction::Hint(msg)
            | super::loop_breaker::BreakerAction::Tripped(msg) => {
                output.parts.push(Part::Text {
                    text: clean_text(&msg)?,
                });
            }
            super::loop_breaker::BreakerAction::None => {}
        }
        Ok(Block::ToolResult {
            call_id: call.id,
            is_error: output.is_error,
            parts: output.parts,
        })
    }

    pub(crate) async fn prepare_builtin_tool(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<BuiltinPrepared, AgentError> {
        let (can_ask, approvals) = gate_channels;
        if !self.profile.allows(&call.name) {
            return Ok(BuiltinPrepared::Finish(ToolOutput::error(
                "this tool is not available to this swarm role",
            )));
        }
        if !matches!(self.profile, AgentProfile::Normal)
            && call
                .input
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| {
                    let path = Path::new(path);
                    let relative = path.strip_prefix(&self.root).unwrap_or(path);
                    swarm::restricted_path(relative)
                })
        {
            return Ok(BuiltinPrepared::Finish(ToolOutput::error(
                "this path is not available to swarm roles",
            )));
        }
        let scratch_dir = self.provider.scratch_dir();
        let scratch = matches!(self.profile, AgentProfile::Normal)
            .then(|| scratch_target(call, &self.root, scratch_dir))
            .flatten();
        let call_root = scratch
            .as_ref()
            .map_or_else(|| self.root.clone(), |target| target.root.clone());
        let prepared = if let Some(target) = &scratch {
            recode_tools::prepare(&call_in_scratch(call, &target.relative), &target.root)
        } else if call.name == "patch"
            && matches!(
                self.gate.mode(),
                GateMode::Free | GateMode::Workspace | GateMode::Bypass
            )
        {
            let hashes = self
                .read_file_hashes
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            recode_tools::prepare_with_direct_patch(call, &self.root, Some(&hashes))
        } else {
            recode_tools::prepare(call, &self.root)
        };
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                return Ok(BuiltinPrepared::Finish(ToolOutput::error(
                    with_scratch_hint(error, call, scratch_dir),
                )));
            }
        };
        let mut facts = prepared.facts();
        // Asking to leave the sandbox means something only where a sandbox confines the command.
        facts.outside_sandbox &= matches!(
            self.execution.booth,
            recode_tools::Booth::Auto | recode_tools::Booth::Required
        );
        let mut kept_in = self.tries_inside_first(call, &facts);
        facts.outside_sandbox &= !kept_in;
        // A tool can report several paths rather than a single `input.path`. Apply the same
        // swarm restrictions to every prepared read and write before the tool can run.
        if !matches!(self.profile, AgentProfile::Normal)
            && facts.reads.iter().chain(&facts.writes).any(|path| {
                let relative = path.strip_prefix(&self.root).unwrap_or(path);
                swarm::restricted_path(relative)
            })
        {
            return Ok(BuiltinPrepared::Finish(ToolOutput::error(
                "this path is not available to swarm roles",
            )));
        }
        if let Some(refusal) = self.outside_research_scope(&facts) {
            return Ok(BuiltinPrepared::Finish(ToolOutput::error(refusal)));
        }
        if let Some(scope) = &self.swarm_write_scope {
            for target in &facts.writes {
                let root = self.root.clone();
                let scope = scope.clone();
                let target = target.clone();
                let checked = tokio::task::spawn_blocking(move || {
                    swarm::check_write_scope(&root, &scope.source, &scope.baseline, &target)
                })
                .await
                .map_err(|_| {
                    AgentError::Session("the swarm source check stopped unexpectedly".into())
                })?;
                if let Err(message) = checked {
                    return Ok(BuiltinPrepared::Finish(ToolOutput::error(message)));
                }
            }
        }
        // The gate protects writes. For this first version, also refuse reads of its known
        // credential-bearing and protected paths; it is not a general secret scanner.
        for path in facts.reads.iter().chain(&facts.writes) {
            let normal = recode_gate::paths::normalize(path, &self.root);
            if let Some(hit) = self.guarded.check_for_file_tool(&normal) {
                return Ok(BuiltinPrepared::Finish(ToolOutput::error(format!(
                    "protected path: {} ({})",
                    hit.path.display(),
                    hit.category
                ))));
            }
        }
        let effective_spec;
        let gate_spec = if call.name == "patch"
            && call.input.get("dry_run").and_then(Value::as_bool) != Some(false)
        {
            let mut cloned = spec.clone();
            cloned.effect = Effect::ReadOnly;
            effective_spec = cloned;
            &effective_spec
        } else {
            spec
        };
        let offers_network = self.folder_network.is_offered(self.execution.network);
        let request = GateRequest::new(call, gate_spec, &facts).offers_network(offers_network);
        let refused = self.admit(request, (can_ask, approvals), ask, cancel);
        if let Some(refused) = refused.await? {
            return Ok(BuiltinPrepared::Finish(refused));
        }
        // The person may have allowed the network instead of what the call asked for.
        kept_in |= self.folder_network.takes_kept_in(call);
        facts.outside_sandbox &= !kept_in;
        // Everything in the scratch folder was made during this session.
        if scratch.is_none()
            && let Some(refusal) = self.refusal_until_read(&prepared)
        {
            self.call_runs(call, false);
            let output = ToolOutput::error(refusal.text);
            let output = output.with_data(serde_json::json!({"code": refusal.code}));
            return Ok(BuiltinPrepared::Finish(output));
        }
        let mut options = self.execution.clone();
        if let Some(cancel) = cancel {
            options.cancel = Some(cancel.clone());
        }
        // The gate allowed a call that asked to leave the sandbox: the person said yes
        // to this call, or had already allowed its programs.
        options.outside_sandbox_approved = facts.outside_sandbox;
        options.kept_in_sandbox = kept_in;
        let network = self.execution.network;
        options.network = self.folder_network.network_of(call, network);
        self.note_run_inside(call, &facts);
        // Only tools that may spawn a sandboxed command need credential-store deny lists.
        let needs_command_unreadable = match call.name.as_str() {
            "execute_command" | "write_file" => true,
            "patch" => call.input.get("dry_run").and_then(Value::as_bool) == Some(false),
            _ => false,
        };
        options.unreadable_paths = if needs_command_unreadable {
            self.gate.command_unreadable()
        } else {
            Vec::new()
        };
        let guard = self.guarded.clone();
        let normalizer = recode_gate::paths::PathNormalizer::new(&self.root);
        options.read_allowed = Some(Arc::new(move |path| {
            guard.check(&normalizer.normalize(path)).is_none()
        }));
        Ok(BuiltinPrepared::Run(Box::new(prepared), options, call_root))
    }

    pub(crate) fn handle_find_mcp_tools(&self, call: &ToolCall, specs: &[ToolSpec]) -> ToolOutput {
        let query = call
            .input
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mut matched = Vec::new();
        for spec in specs.iter().filter(|s| s.deferred) {
            let name_lc = spec.name.to_ascii_lowercase();
            let desc_lc = spec.description.to_ascii_lowercase();
            if query.is_empty() || name_lc.contains(&query) || desc_lc.contains(&query) {
                matched.push(spec.clone());
                if matched.len() >= 16 {
                    break;
                }
            }
        }
        if matched.is_empty() {
            return ToolOutput::ok("No other MCP tool matched the query.");
        }
        let payload: Vec<Value> = matched
            .iter()
            .map(|spec| {
                serde_json::json!({
                    "name": spec.name,
                    "description": spec.description,
                    "input_schema": spec.input_schema,
                })
            })
            .collect();
        ToolOutput::ok(format!(
            "Found {} MCP tool(s). Call one with use_mcp_tool, giving its name as `tool` and its arguments as `input`:\n{}",
            matched.len(),
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        ))
    }

    pub(crate) fn record_read_paths(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let entries: Vec<(PathBuf, Option<[u8; 32]>)> = paths
            .into_iter()
            .map(|path| {
                let normal = recode_gate::paths::normalize(&path, &self.root);
                let hash = recode_tools::hash_file_for_patch(&self.root, &path);
                (normal.lexical, hash)
            })
            .collect();
        if let Ok(mut guard) = self.read_files.lock() {
            for (lexical, _) in &entries {
                guard.insert(lexical.clone());
            }
        }
        if let Ok(mut hash_guard) = self.read_file_hashes.lock() {
            for (lexical, hash) in entries {
                // An image has no text hash. An older hash must not stand in for this read, or the
                // file would count as changed however often it is read.
                match hash {
                    Some(hash) => hash_guard.insert(lexical, hash),
                    None => hash_guard.remove(&lexical),
                };
            }
        }
    }

    /// Forget every file and preview the open conversation has shown the model. Another conversation
    /// has not seen them.
    pub(crate) fn forget_reads(&self) {
        if let Ok(mut files) = self.read_files.lock() {
            files.clear();
        }
        if let Ok(mut hashes) = self.read_file_hashes.lock() {
            hashes.clear();
        }
        if let Ok(mut dedup) = self.read_dedup.lock() {
            dedup.clear();
        }
        if let Ok(mut previewed) = self.previewed_reviews.lock() {
            previewed.clear();
        }
    }

    /// After a write, a file the model had read stays read, under its new hash, and a file that
    /// is gone is forgotten. A write never makes an unread file read: an apply by a previewed
    /// `review_id` changes a file the model saw only in part (`recode_tools` `patch::reads`).
    /// A file the call created or wrote whole is recorded as read when the call finishes.
    ///
    /// `changed_elsewhere` are the files something else had changed since the model read them. They
    /// keep the hash of that read: the model has still not seen the other change, so an edit that
    /// can reach text it did not write out needs a new read first.
    pub(crate) fn refresh_post_write_paths(
        &self,
        writes: &[PathBuf],
        changed_elsewhere: &[PathBuf],
    ) {
        let updates: Vec<(PathBuf, Option<[u8; 32]>)> = writes
            .iter()
            .map(|path| {
                let normal = recode_gate::paths::normalize(path, &self.root);
                let hash = recode_tools::hash_file_for_patch(&self.root, path);
                (normal.lexical, hash)
            })
            .collect();
        let mut known = Vec::new();
        if let Ok(mut read_guard) = self.read_files.lock() {
            for (lexical, hash) in updates {
                if hash.is_none() {
                    read_guard.remove(&lexical);
                    known.push((lexical, hash));
                } else if read_guard.contains(&lexical) {
                    known.push((lexical, hash));
                }
            }
        }
        if let Ok(mut dedup) = self.read_dedup.lock() {
            for (lexical, _) in &known {
                dedup.invalidate_path(lexical);
            }
        }
        if let Ok(mut hash_guard) = self.read_file_hashes.lock() {
            for (lexical, hash) in known {
                match hash {
                    Some(_) if changed_elsewhere.contains(&lexical) => {}
                    Some(digest) => {
                        hash_guard.insert(lexical, digest);
                    }
                    None => {
                        hash_guard.remove(&lexical);
                    }
                }
            }
        }
    }

    /// Which of these files are no longer what the model read. A file it never read is not one, nor
    /// is one that is gone. A file that is there but can no longer be hashed as text is one.
    pub(crate) fn changed_since_read(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let Ok(hashes) = self.read_file_hashes.lock() else {
            return Vec::new();
        };
        paths
            .iter()
            .filter_map(|path| {
                let lexical = recode_gate::paths::normalize(path, &self.root).lexical;
                let read = hashes.get(&lexical)?;
                let now = recode_tools::hash_file_for_patch(&self.root, path);
                (now != Some(*read) && path.exists()).then_some(lexical)
            })
            .collect()
    }

    /// Tells the model that its patch landed on a file something else had changed.
    pub(crate) fn note_changed_elsewhere(&self, changed: &[PathBuf], output: &mut ToolOutput) {
        if changed.is_empty() {
            return;
        }
        output.parts.push(Part::Text {
            text: format!(
                "Changed by something else since you read it: {}. Your edit was applied to the current text and the other change was kept.",
                self.quoted_names(changed)
            ),
        });
    }

    /// These files as the model names them: relative to the project, in backticks.
    fn quoted_names(&self, paths: &[PathBuf]) -> String {
        let names: Vec<String> = paths
            .iter()
            .map(|path| {
                let rel = path.strip_prefix(&self.root).unwrap_or(path);
                format!("`{}`", rel.display())
            })
            .collect();
        names.join(", ")
    }

    /// Remember the `review_id` a successful patch preview handed out. It is not a read: only an
    /// apply by that id, of the regions the preview matched, is spared one.
    fn record_preview(&self, call: &ToolCall, output: &ToolOutput) {
        let is_preview = call.name == "patch"
            && call.input.get("dry_run").and_then(Value::as_bool) != Some(false);
        let id = output.data.get("review_id").and_then(Value::as_str);
        if let (true, Some(id)) = (is_preview, id)
            && let Ok(mut previewed) = self.previewed_reviews.lock()
        {
            previewed.insert(id.to_owned());
        }
    }

    /// Why this call must wait for a read, or `None` when it need not. A call that replaces or
    /// deletes text it did not write out needs every such file read, as the file is now: a read
    /// from before something else changed it would let the call erase a change nobody showed the
    /// model.
    fn refusal_until_read(&self, prepared: &recode_tools::PreparedCall) -> Option<Unread> {
        let required = prepared.requires_prior_read_paths(|id| {
            self.previewed_reviews
                .lock()
                .is_ok_and(|previewed| previewed.contains(id))
        });
        self.refusal_until_paths_read(&required)
    }

    /// Why these existing files may not be replaced yet, if they may not.
    pub(crate) fn refusal_until_paths_read(&self, required: &[PathBuf]) -> Option<Unread> {
        let unread = self.unread_paths(required);
        if !unread.is_empty() {
            let text = format!(
                "Read {} with read_file before editing or overwriting an existing file, then send the same call again; nothing was written.",
                self.quoted_names(&unread)
            );
            let code = "not_read";
            return Some(Unread { text, code });
        }
        let changed = self.changed_since_read(required);
        (!changed.is_empty()).then(|| Unread {
            text: format!(
                "Read {} again with read_file before overwriting or deleting it: it has changed since you read it. Keep what changed unless you were asked to remove it; nothing was written. If read_file can no longer read it, move it aside with a command first.",
                self.quoted_names(&changed)
            ),
            code: "changed_since_read",
        })
    }

    /// Which of these files the model has not read, in the order given. When the read list cannot
    /// be checked, every one counts as unread.
    fn unread_paths(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let Ok(guard) = self.read_files.lock() else {
            return paths.to_vec();
        };
        paths
            .iter()
            .filter(|path| {
                let normal = recode_gate::paths::normalize(path, &self.root);
                !guard.contains(&normal.lexical)
            })
            .cloned()
            .collect()
    }
}
