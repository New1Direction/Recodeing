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

    /// Compacts in the middle of a turn when the next request, with `result_bytes` more of tool results, would
    /// pass the limit. `last_context` is the size and the window that the last reply reported, and the new size
    /// afterwards.
    pub(super) async fn compact_if_due(
        &mut self,
        last_context: &mut Option<(u64, u64)>,
        result_bytes: usize,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
        cancel: &CancellationToken,
    ) {
        let Some((used, window)) = *last_context else {
            return;
        };
        let Some(ceiling) = self.effective_compact_ceiling(window) else {
            return;
        };
        let projected = used.saturating_add(u64::try_from(result_bytes / 4).unwrap_or(0));
        if cancel.is_cancelled() || projected < ceiling {
            return;
        }
        if let Ok(after) = self.auto_compact(Some(projected), cancel).await {
            *last_context = Some((after, window));
            on_observation(TurnObservation::Bounced {
                before_tokens: Some(projected),
                after_tokens: Some(after),
            });
            on_update(Update::Notice(
                "Mid-turn automatic context compaction completed.",
            ));
        }
    }

    /// After a turn that failed because the conversation does not fit the model any more. The next one would fail too.
    pub(super) async fn shorten_what_did_not_fit(
        &mut self,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
        cancel: &CancellationToken,
    ) {
        if !self.bounce.enabled && self.unplugged.is_none() {
            return;
        }
        // How long it was is not known: the provider counted nothing.
        let Ok(after) = self.auto_compact(None, cancel).await else {
            on_update(Update::Notice(
                "This conversation is too long for the model and could not be shortened. Go on in a new one.",
            ));
            return;
        };
        on_observation(TurnObservation::Bounced {
            before_tokens: None,
            after_tokens: Some(after),
        });
        on_update(Update::Notice(
            "This conversation was too long for the model, so it was shortened. Send your message again.",
        ));
    }

    /// Puts a summary in the place of the conversation, which took `used` tokens where that is known, and gives
    /// about how many it takes now.
    pub(crate) async fn auto_compact(
        &mut self,
        used: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<u64, AgentError> {
        let summary = match self.bounce.mode {
            recode_core::config::BounceMode::Deterministic => {
                let projected_path = self.project_session_to_memory().await;
                let hint = projected_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                let take_id_str = self.current_take_id().to_string();
                let approx_seq = u64::try_from(self.messages.len()).unwrap_or(1);
                compaction::build_deterministic_chapter(
                    &take_id_str,
                    &self.messages,
                    approx_seq,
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
        let summary_msg =
            compaction::build_summary_message("[Recodeing compacted context]", None, &summary)?;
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
        let after = used.map_or(est, |used| est.min(used.saturating_sub(1)));
        if let Some(session) = &self.session {
            let take = session.take.clone();
            let msg_clone = summary_msg.clone();
            let context = blocking(session.store.clone(), move |db| {
                let snapshot = db.compaction_snapshot(&take)?;
                db.bounce_if_unchanged_with_tokens(
                    &take,
                    &snapshot.revision,
                    &msg_clone,
                    used,
                    Some(after),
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
            if let Some(notes_msg) = preserved_notes_msg {
                self.append_message(&notes_msg).await?;
                self.messages.push(notes_msg);
            }
            if let Some(l_msg) = lessons_msg {
                self.append_message(&l_msg).await?;
                self.messages.push(l_msg);
            }
        } else {
            self.messages = std::iter::once(summary_msg)
                .chain(preserved_harness)
                .collect();
        }
        if let Ok(mut dedup) = self.read_dedup.lock() {
            dedup.clear();
        }
        self.record(|recorder| recorder.cut("compacted", used, Some(after)));
        Ok(after)
    }

    /// Summarize the active conversation into a fresh thread (creating a `TakeKind::Splice` child
    /// take when persistence is attached) while preserving existing harness guidance.
    pub async fn handoff(
        &mut self,
        goal: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<HandoffOutcome, AgentError> {
        if self.failed {
            return Err(AgentError::Stop(super::stopped::NOT_WHOLE.into()));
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
