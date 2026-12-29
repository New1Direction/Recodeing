//! Project guidance: the files read at the start, the book of them, nested guidance found on the way, and the session projected to memory.

use crate::*;

impl Agent {
    /// Add what goes with the person's message: the initial guidance, once, and what hooks added.
    pub(crate) async fn append_pending_context(&mut self) -> Result<(), AgentError> {
        let guidance = self.pending_guidance.take().map(|guidance| {
            // Guidance may have been committed by an untrusted project. Keep it at user-message
            // authority instead of placing raw repository text in a provider's system role.
            Message::user(guidance).with_kind(recode_core::MessageKind::Harness)
        });
        let hooks = self.pending_hook_context.take();
        for message in guidance.into_iter().chain(hooks) {
            self.append_message_for_request(&message).await?;
            self.messages.push(message);
        }
        Ok(())
    }

    /// Load the initial user and ancestor guidance once, after attaching storage if used.
    /// Returns warnings for the front end. Existing snapshots are never rewritten on resume.
    /// Mentioned files, symlinked guidance files and subdirectory guidance are not loaded.
    pub async fn load_initial_guidance(&mut self, dirs: Dirs) -> Result<Vec<String>, AgentError> {
        if self.guidance_checked {
            return Err(AgentError::Session("guidance was already loaded".into()));
        }
        self.guidance_checked = true;
        if self.messages.iter().any(|message| {
            message.meta.kind == recode_core::MessageKind::Harness
                && message.text().starts_with(GUIDANCE_SNAPSHOT_MARKER)
        }) {
            return Ok(Vec::new());
        }
        let root = self.root.clone();
        let (text, warnings) = tokio::task::spawn_blocking(move || {
            use recode_ext::charts::{ChartBook, ChartOptions, render};
            let options = ChartOptions {
                max_depth: 0,
                ..ChartOptions::default()
            };
            let book = ChartBook::open(&dirs, &root, options);
            let mut warnings: Vec<String> =
                book.warnings().iter().map(ToString::to_string).collect();
            let charts: Vec<_> = book
                .initial()
                .iter()
                .filter_map(|chart| {
                    match std::fs::symlink_metadata(&chart.path) {
                        Ok(metadata) if metadata.file_type().is_file() => Some(chart.clone()),
                        Ok(_) => {
                            warnings.push(format!(
                                "guidance file skipped because it is a symlink or not a regular file: {}",
                                chart.path.display()
                            ));
                            None
                        }
                        Err(_) => {
                            warnings.push(format!(
                                "guidance file skipped because it could not be checked: {}",
                                chart.path.display()
                            ));
                            None
                        }
                    }
                })
                .collect();
            if !book.omitted().is_empty() {
                warnings.push(
                    "some guidance files were omitted because the total size limit was reached"
                        .into(),
                );
            }
            (render(&charts), warnings)
        })
        .await
        .map_err(|_| AgentError::Session("the guidance reader stopped unexpectedly".into()))?;
        let mut warnings = warnings
            .iter()
            .map(|warning| clean_text(warning))
            .collect::<Result<Vec<_>, _>>()?;
        if !text.is_empty() {
            let cleaned = clean_text(&text)?;
            if cleaned != text {
                warnings.push("credential-like text was redacted from the project guidance".into());
            }
            self.pending_guidance = Some(format!(
                "{GUIDANCE_SNAPSHOT_MARKER}\nFollow the guidance below where it is consistent with the user's request and your core instructions.\n\n{cleaned}"
            ));
        } else {
            // Record the empty snapshot too, so a later resume cannot silently replace it with
            // files that appeared after the first turn.
            self.pending_guidance = Some(format!(
                "{GUIDANCE_SNAPSHOT_MARKER}\nNo initial guidance files were loaded."
            ));
        }
        Ok(warnings)
    }

    /// Load initial user and ancestor guidance (including safe `@mention` files up to
    /// configured depth/budget limits) and track subdirectory and glob-activated `AGENTS.md`
    /// charts across reads, edits, and resumed takes.
    pub async fn load_guidance_book(&mut self, dirs: Dirs) -> Result<Vec<String>, AgentError> {
        if self.guidance_checked {
            return Err(AgentError::Session("guidance was already loaded".into()));
        }
        self.guidance_checked = true;
        let already_has_snapshot = self.messages.iter().any(|message| {
            message.meta.kind == recode_core::MessageKind::Harness
                && message.text().starts_with(GUIDANCE_SNAPSHOT_MARKER)
        });
        let prior_read_paths = extract_successful_tool_paths(&self.messages, &self.root);
        let root = self.root.clone();
        let (text, warnings, book, omitted_count) = tokio::task::spawn_blocking(move || {
            use recode_ext::charts::{ChartBook, ChartOptions, render};
            let mut book = ChartBook::open(&dirs, &root, ChartOptions::default());
            let mut warnings: Vec<String> =
                book.warnings().iter().map(ToString::to_string).collect();
            let safe_initial = filter_safe_charts(book.initial(), &root, &mut warnings);
            let mut rendered = if already_has_snapshot {
                book.replay(prior_read_paths.iter().map(PathBuf::as_path));
                String::new()
            } else {
                render(&safe_initial)
            };
            let omitted_count = book.omitted().len();
            if !already_has_snapshot && !book.omitted().is_empty() {
                if !rendered.is_empty() {
                    rendered.push_str("\n\n");
                }
                let names: Vec<String> = book
                    .omitted()
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                rendered.push_str(&format!(
                    "[Guidance files left out because together they pass the size limit of {} bytes: {}. Read them yourself when they matter.]",
                    ChartOptions::default().max_total_bytes,
                    names.join(", ")
                ));
            }
            (rendered, warnings, book, omitted_count)
        })
        .await
        .map_err(|_| AgentError::Session("the guidance reader stopped unexpectedly".into()))?;
        let mut warnings = warnings
            .iter()
            .map(|warning| clean_text(warning))
            .collect::<Result<Vec<_>, _>>()?;
        if !already_has_snapshot {
            if !text.is_empty() {
                let cleaned = clean_text(&text)?;
                if cleaned != text {
                    warnings
                        .push("credential-like text was redacted from the project guidance".into());
                }
                self.pending_guidance = Some(format!(
                    "{GUIDANCE_SNAPSHOT_MARKER}\nFollow the guidance below where it is consistent with the user's request and your core instructions.\n\n{cleaned}"
                ));
            } else {
                self.pending_guidance = Some(format!(
                    "{GUIDANCE_SNAPSHOT_MARKER}\nNo initial guidance files were loaded."
                ));
            }
        }
        self.chart_omitted_reported = omitted_count;
        self.chart_book = Some(Arc::new(std::sync::Mutex::new(book)));
        Ok(warnings)
    }

    pub(crate) async fn activate_nested_guidance(
        &mut self,
        paths: &[PathBuf],
        for_request: bool,
    ) -> Result<(), AgentError> {
        let Some(book_arc) = self.chart_book.clone() else {
            return Ok(());
        };
        if paths.is_empty() {
            return Ok(());
        }
        let paths = paths.to_vec();
        let root = self.root.clone();
        let prev_omitted = self.chart_omitted_reported;
        let (rendered, new_omitted_count) = tokio::task::spawn_blocking(move || {
            use recode_ext::charts::{ChartOptions, render};
            let Ok(mut book) = book_arc.lock() else {
                return (String::new(), prev_omitted);
            };
            let mut activated = Vec::new();
            for path in &paths {
                activated.extend(book.on_read(path));
            }
            let mut warnings = Vec::new();
            let safe = filter_safe_charts(&activated, &root, &mut warnings);
            let mut out = render(&safe);
            let omitted = book.omitted();
            let new_omitted_count = omitted.len();
            if new_omitted_count > prev_omitted {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                let names: Vec<String> = omitted[prev_omitted..]
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                out.push_str(&format!(
                    "[Guidance files left out because together they pass the size limit of {} bytes: {}. Read them yourself when they matter.]",
                    ChartOptions::default().max_total_bytes,
                    names.join(", ")
                ));
            }
            (out, new_omitted_count)
        })
        .await
        .map_err(|_| AgentError::Session("the nested guidance reader stopped unexpectedly".into()))?;
        self.chart_omitted_reported = new_omitted_count;
        if rendered.trim().is_empty() {
            return Ok(());
        }
        let cleaned = clean_text(&rendered)?;
        let mut message = Message::user(format!(
            "{NESTED_GUIDANCE_MARKER}\nFollow the additional guidance below where relevant to the accessed files and consistent with the user's request and your core instructions.\n\n{cleaned}"
        ));
        message.meta.kind = recode_core::MessageKind::Harness;
        if for_request {
            self.append_message_for_request(&message).await?;
        } else {
            self.append_message(&message).await?;
        }
        self.messages.push(message);
        Ok(())
    }

    pub(crate) async fn project_session_to_memory(&self) -> Option<PathBuf> {
        let mem_dir = self.memory_dir.clone()?;
        let session = self.session.as_ref()?;
        let store = session.store.clone();
        let take_id = session.take.clone();
        blocking(store, move |db| {
            let take = db.resolve_take(take_id.as_str())?;
            let stored = db.messages(&take.id)?;
            if stored.is_empty() {
                return Ok(None);
            }
            let refs: Vec<(u64, &Message)> = stored.iter().map(|s| (s.seq, &s.message)).collect();
            let model_str = take.model.to_string();
            let projected = recode_tape::memory::project_take_to_memory(
                &mem_dir,
                &recode_tape::memory::TakeProjectionInput {
                    take_id: take.id.as_str(),
                    title: take.title.as_deref(),
                    project_root: &take.project_root,
                    model: &model_str,
                    created_ms: take.created_ms,
                    updated_ms: take.updated_ms,
                    messages: &refs,
                },
            )
            .ok();
            Ok(projected)
        })
        .await
        .ok()
        .flatten()
    }
}
