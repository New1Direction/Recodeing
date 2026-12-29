//! Keeping the context in bounds: compaction, handoff to a new take, and the spend counted elsewhere for the take.

use crate::*;

impl Agent {
    pub(crate) fn effective_compact_ceiling(&self, window: u64) -> Option<u64> {
        if self.unplugged.is_some() {
            // The model manages its own context. This is only the last resort that keeps a full
            // window from ending the turn; the price cliff is on the meter for the model to weigh.
            return (window > 0).then(|| {
                window
                    .saturating_mul(unplugged::LAST_RESORT_PERCENT)
                    .saturating_div(100)
            });
        }
        if !self.bounce.enabled
            || self.bounce.threshold_percent == 0
            || self.bounce.threshold_percent > 100
            || window == 0
        {
            return None;
        }
        let pct_ceiling = window
            .saturating_mul(u64::from(self.bounce.threshold_percent))
            .saturating_div(100);
        let cliff_ceiling = recode_llm::caps::lookup(&self.model)
            .and_then(|info| info.long_prompt)
            .map(|(threshold, _)| threshold.saturating_mul(90).saturating_div(100));
        Some(match cliff_ceiling {
            Some(cliff) if cliff > 0 => pct_ceiling.min(cliff),
            _ => pct_ceiling,
        })
    }

    pub(super) fn compact_projection(
        &self,
        last: Option<(u64, u64)>,
        result_bytes: usize,
    ) -> Option<(u64, u64)> {
        let (used, window) = last?;
        let ceiling = self.effective_compact_ceiling(window)?;
        let projected =
            used.saturating_add(u64::try_from(result_bytes.div_ceil(4)).unwrap_or(u64::MAX));
        (projected >= ceiling).then_some((projected, window))
    }

    pub(crate) async fn auto_compact(
        &mut self,
        used: u64,
        cancel: &CancellationToken,
    ) -> Result<(u64, u64), AgentError> {
        self.compact_step(None, used, cancel).await
    }

    pub(super) async fn compact_step(
        &mut self,
        run: Option<&RunId>,
        used: u64,
        cancel: &CancellationToken,
    ) -> Result<(u64, u64), AgentError> {
        // Read the revision BEFORE starting a possibly billed summary. A writer
        // racing with generation must invalidate it, never be summarized away.
        let checkpoint = if let Some(session) = self.session.clone() {
            let take = session.take.clone();
            let active = run.cloned();
            let ids: Vec<_> = self.messages.iter().map(|m| m.id.clone()).collect();
            let revision = blocking(session.store.clone(), move |db| {
                let snapshot = match &active {
                    Some(id) => db.compaction_snapshot_for_run(&take, id)?,
                    None => db.compaction_snapshot(&take)?,
                };
                if db.context_message_ids(&take)? != ids {
                    return Err(recode_store::StoreError::ContextChanged.into());
                }
                Ok(snapshot.revision)
            })
            .await?;
            Some((session, revision))
        } else {
            None
        };
        let summary = match self.bounce.mode {
            recode_core::config::BounceMode::Deterministic => {
                let projected_path = self.project_session_to_memory().await;
                let hint = projected_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                let take_id_str = self.current_take_id().to_string();
                let archived = checkpoint.as_ref().map_or_else(
                    || u64::try_from(self.messages.len()).unwrap_or(1),
                    |(_, rev)| rev.last_message_seq,
                );
                compaction::build_deterministic_chapter(
                    &take_id_str,
                    &self.messages,
                    archived,
                    hint.as_deref(),
                )?
            }
            recode_core::config::BounceMode::Llm => {
                let (compact_provider, compact_model) = match &self.delegate_backend {
                    Some((provider, model)) => (provider, model.as_str()),
                    None => (&self.provider, self.model.as_str()),
                };
                compaction::summarize(
                    compact_provider,
                    compact_model,
                    &self.messages,
                    None,
                    self.budget.as_ref(),
                    self.spend_target().as_ref(),
                    cancel,
                )
                .await?
            }
        };
        if cancel.is_cancelled() {
            return Err(crate::check_run::interrupted());
        }
        let waiting = self
            .background
            .get_mut()
            .map_err(|_| AgentError::Session("cannot inspect background helpers".into()))?
            .waiting_on();
        let mut header = String::from("[Recodeing compacted context]");
        if !waiting.is_empty() {
            header.push_str(&format!(
                "\nBackground helpers awaiting reports: {waiting}. Do not restart their work."
            ));
        }
        let summary_msg = compaction::build_summary_message(&header, None, &summary)?;
        let current_notes = self
            .notes
            .lock()
            .ok()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let preserved_notes_msg = if current_notes.trim().is_empty() {
            None
        } else {
            Some(
                Message::user(format!("[Recodeing preserved notes]\n{current_notes}"))
                    .with_kind(recode_core::MessageKind::Harness),
            )
        };
        let mut preserved_harness: Vec<Message> = self
            .messages
            .iter()
            .filter(|m| {
                m.meta.kind == recode_core::MessageKind::Harness
                    && !m.text().starts_with("[Recodeing preserved notes]")
                    && !m.text().starts_with("[Recodeing verified project lessons]")
            })
            .map(|m| {
                Message::user_blocks(m.blocks.clone()).with_kind(recode_core::MessageKind::Harness)
            })
            .collect();
        if let Some(notes_msg) = preserved_notes_msg.clone() {
            preserved_harness.push(notes_msg);
        }
        let lessons_msg = format_lessons_harness_block(&self.root)
            .map(|block| Message::user(block).with_kind(recode_core::MessageKind::Harness));
        if let Some(ref l_msg) = lessons_msg {
            preserved_harness.push(l_msg.clone());
        }
        let total_bytes: usize = summary_msg.text().len().saturating_add(
            preserved_harness
                .iter()
                .map(|m| m.text().len())
                .sum::<usize>(),
        );
        let est = (total_bytes as u64).div_ceil(4).max(1);
        let after = if used > 1 { est.min(used - 1) } else { 0 };
        if let Some((session, revision)) = checkpoint {
            let take = session.take;
            let active = run.cloned();
            let refreshed: Vec<_> = preserved_notes_msg.into_iter().chain(lessons_msg).collect();
            for message in &refreshed {
                require_clean(&serde_json::to_value(message)?)?;
            }
            let context = blocking(session.store, move |db| {
                db.bounce_automatic(
                    &take,
                    active.as_ref(),
                    &revision,
                    &summary_msg,
                    (used, after),
                    &refreshed,
                )?;
                let context = db
                    .context(&take)?
                    .into_iter()
                    .map(|stored| stored.message)
                    .collect::<Vec<_>>();
                Ok(context)
            })
            .await?;
            self.messages = context;
        } else {
            self.messages = std::iter::once(summary_msg)
                .chain(preserved_harness)
                .collect();
        }
        if let Ok(mut dedup) = self.read_dedup.lock() {
            dedup.clear();
        }
        Ok((used, after))
    }

    /// Summarize the active conversation into a fresh thread (creating a `TakeKind::Splice` child
    /// take when persistence is attached) while preserving existing harness guidance.
    pub async fn handoff(
        &mut self,
        goal: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<HandoffOutcome, AgentError> {
        if self.failed {
            return Err(AgentError::Stop(
                "the previous turn failed; start a new conversation".into(),
            ));
        }
        if !compaction::has_substantive_messages(&self.messages) {
            return Err(AgentError::Session(
                "nothing to hand off yet; start a conversation before using /handoff".into(),
            ));
        }
        // What other processes spent for this take since the last turn is counted before the
        // conversation moves to a new take, whose overdubs are then counted from nothing.
        self.count_spend_elsewhere().await?;
        let summary = compaction::summarize(
            &self.provider,
            &self.model,
            &self.messages,
            goal,
            self.budget.as_ref(),
            self.spend_target().as_ref(),
            cancel,
        )
        .await?;
        // The summary was paid for the take that is left.
        let counted = self.count_before_leaving().await?;
        let handoff_msg =
            compaction::build_summary_message("[Recodeing handoff summary]", goal, &summary)?;
        let preserved_harness: Vec<Message> = self
            .messages
            .iter()
            .filter(|m| m.meta.kind == recode_core::MessageKind::Harness)
            .map(|m| {
                Message::user_blocks(m.blocks.clone()).with_kind(recode_core::MessageKind::Harness)
            })
            .collect();
        let goal_title = goal
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .and_then(|g| clean_text(g).ok())
            .map(|clean| {
                clean
                    .chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .take(200)
                    .collect::<String>()
            })
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        if let Some(session) = &mut self.session {
            let parent_id = session.take.clone();
            let model = session.model.clone();
            let root_str = self.root.to_string_lossy().into_owned();
            // The servers this conversation turned off stay off in the new take.
            let mcp_off = (!self.mcp_off.is_empty()).then(|| self.mcp_off.clone());
            let (child, context) = blocking(session.store.clone(), move |db| {
                let mut spec = recode_store::NewTake::new(
                    root_str.clone(),
                    root_str,
                    recode_core::Gain::Hot,
                    model,
                )
                .child_of(recode_store::TakeKind::Splice, parent_id, None);
                if let Some(title) = goal_title {
                    spec = spec.with_title(title);
                }
                let child = db.create_take(&spec)?;
                if let Some(off) = &mcp_off {
                    db.kv_set_json(&crate::mcp_switch::off_key(child.id.as_str()), off)?;
                }
                db.append_message(&child.id, &handoff_msg)?;
                for harness in &preserved_harness {
                    db.append_message(&child.id, harness)?;
                }
                let context = db
                    .context(&child.id)?
                    .into_iter()
                    .map(|stored| stored.message)
                    .collect::<Vec<_>>();
                Ok((child, context))
            })
            .await?;
            self.takes_left
                .extend(counted.map(|counted| (session.take.clone(), counted)));
            session.take = child.id.clone();
            self.overdubs_counted = Some(recode_store::Totals::default());
            self.messages = context;
            Ok(HandoffOutcome {
                take: Some(child),
                summary,
            })
        } else {
            self.memory_take = TakeId::new();
            self.messages = std::iter::once(handoff_msg)
                .chain(preserved_harness)
                .collect();
            Ok(HandoffOutcome {
                take: None,
                summary,
            })
        }
    }

    /// Count against the budget what the take spent outside this process's requests: before this
    /// process, on a resumed take's first look, and in overdub takes, such as the dashboard's
    /// Oracle and Librarian, since the last look. A spend ceiling covers all of it; only the latter
    /// is a part of what this run cost.
    pub(crate) async fn count_spend_elsewhere(&mut self) -> Result<(), AgentError> {
        self.count_spend().await.map(|_| ())
    }

    /// What the take has cost, once all of it is in the budget. `None` when nothing of it was counted: there is
    /// no budget, or the take had no turn here.
    pub(crate) async fn count_before_leaving(
        &mut self,
    ) -> Result<Option<budget::TakeSpend>, AgentError> {
        if self.overdubs_counted.is_none() {
            return Ok(None);
        }
        self.count_spend().await
    }

    async fn count_spend(&mut self) -> Result<Option<budget::TakeSpend>, AgentError> {
        let (Some(budget), Some(session)) = (&self.budget, &self.session) else {
            return Ok(None);
        };
        let take = session.take.clone();
        let before = self.takes_left.get(&take).copied();
        let (own, overdubs, settled) = blocking(session.store.clone(), move |db| {
            Ok((
                db.take(&take)?.totals,
                db.overdub_totals(&take)?,
                db.settled_spend(&take)?,
            ))
        })
        .await?;
        let spent = budget::TakeSpend::of(&own, &overdubs, &settled);
        let (usage, cost) = match (before, &self.overdubs_counted) {
            // Back again. What it had cost when the agent left is counted.
            (Some(before), None) => (Some(recode_core::Usage::default()), spent.since(before)),
            (_, counted) => budget::uncounted_spend(&own, &overdubs, &settled, counted.as_ref()),
        };
        match self.overdubs_counted {
            Some(_) => budget.record_elsewhere(usage.as_ref(), cost)?,
            None => budget.record_spend(cost)?,
        }
        self.overdubs_counted = Some(overdubs);
        Ok(Some(spent))
    }
}
