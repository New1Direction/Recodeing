//! Messages added to a running turn: steering, the unplugged meter and the history append.

use crate::*;
use recode_store::StoredMessage;

impl Agent {
    /// What the person wrote, as it is sent and saved: with the files it mentions, and without what looks like a
    /// credential. Also which files those are.
    async fn readied_input(
        &self,
        blocks: Vec<Block>,
        on_update: &mut impl FnMut(Update<'_>),
    ) -> Result<(Vec<Block>, Vec<PathBuf>), AgentError> {
        let (blocks, mention_paths) = if matches!(self.profile, AgentProfile::Normal) {
            let expanded = mentions::expand_prompt_mentions(
                self.root.clone(),
                self.pinned_checkout.clone(),
                self.guarded.clone(),
                blocks,
            )
            .await?;
            for notice in &expanded.notices {
                on_update(Update::Notice(notice));
            }
            (expanded.blocks, expanded.read_paths)
        } else {
            (blocks, Vec::new())
        };
        let (cleaned, redacted_any) = clean_user_blocks(blocks)?;
        if redacted_any {
            on_update(Update::Notice(
                "credential-like text was redacted before sending or saving",
            ));
        }
        Ok((cleaned, mention_paths))
    }

    /// Adds the message that begins a turn, and what it brings along: a riff, the hooks' context, guidance for the
    /// files that it mentions.
    pub(super) async fn begin_turn(
        &mut self,
        prompt: Vec<Block>,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<(), AgentError> {
        let typed = riff_engine::typed_text(&prompt);
        let (cleaned, mention_paths) = self.readied_input(prompt, on_update).await?;
        // A riff named after a slash is loaded first, so a riff that cannot be used stops the turn
        // with nothing saved or sent.
        let riff = self.prepare_riffs(&cleaned, &typed).await?;
        let message = Message::user_blocks(cleaned);
        self.append_message_for_request(&message).await?;
        on_observation(TurnObservation::UserMessage(&message));
        self.messages.push(message);
        if let Some(riff) = riff {
            on_update(Update::Notice(&riff.notice));
            if let Some(text) = riff.message {
                let mut message = Message::user(text);
                message.meta.kind = recode_core::MessageKind::Harness;
                self.append_message_for_request(&message).await?;
                self.messages.push(message);
            }
        }
        self.append_pending_context().await?;
        self.record_read_paths(mention_paths.iter().cloned());
        self.activate_nested_guidance(&mention_paths, true).await
    }

    pub(crate) async fn append_steering(
        &mut self,
        next: &mut impl FnMut() -> Option<Vec<Block>>,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
        cancel: &CancellationToken,
    ) -> Result<usize, AgentError> {
        let mut delivered = 0usize;
        let mut bytes = 0usize;
        while delivered < MAX_STEERING_MESSAGES {
            if cancel.is_cancelled() {
                return Err(AgentError::Stop(
                    "the turn was interrupted before steering was delivered".into(),
                ));
            }
            let Some(blocks) = next() else { break };
            let block_bytes: usize = blocks
                .iter()
                .map(|b| match b {
                    Block::Text { text } => text.len(),
                    Block::Image { source } => match source {
                        recode_core::ImageSource::Base64 { data, .. } => data.len(),
                        recode_core::ImageSource::Url { url } => url.len(),
                    },
                    Block::Document { data, .. } => data.len(),
                    _ => 0,
                })
                .sum();
            bytes = bytes
                .checked_add(block_bytes)
                .ok_or_else(|| AgentError::Stop("steering input exceeds its byte limit".into()))?;
            let has_content = blocks.iter().any(|b| match b {
                Block::Text { text } => !text.trim().is_empty(),
                Block::Image { .. } | Block::Document { .. } => true,
                _ => false,
            });
            if !has_content || bytes > MAX_STEERING_BYTES {
                return Err(AgentError::Stop(
                    "steering input is empty or exceeds its byte limit".into(),
                ));
            }
            let added = match self.prompt_hooks(&blocks, on_update, cancel).await {
                Err(AgentError::Hook(why)) => {
                    on_update(Update::Notice(&AgentError::Hook(why).to_string()));
                    continue;
                }
                added => added?,
            };
            let (cleaned, mention_paths) = self.readied_input(blocks, on_update).await?;
            let mut message = Message::user_blocks(cleaned);
            message.meta.kind = recode_core::MessageKind::PunchIn;
            self.append_message_for_request(&message).await?;
            on_observation(TurnObservation::SteeringMessage(&message));
            self.messages.push(message);
            self.pending_hook_context = added;
            self.append_pending_context().await?;
            self.record_read_paths(mention_paths.iter().cloned());
            self.activate_nested_guidance(&mention_paths, true).await?;
            delivered += 1;
        }
        Ok(delivered)
    }

    /// What the meter shows besides its own counts.
    pub(crate) fn meter_view(&self, step: usize) -> unplugged::MeterView {
        let ceiling = |budget: &budget::RunBudget| budget.spend_ceiling().ok().flatten();
        let ceiling = self.budget.as_deref().and_then(ceiling);
        let usage = self.budget.as_ref().and_then(|budget| budget.usage().ok());
        // Beside a ceiling stands what it is held against, and otherwise what this run cost.
        let spent = usage.map(|usage| match ceiling {
            Some(_) => usage.spent_under_ceiling(),
            None => usage.spent_micro_usd,
        });
        unplugged::MeterView {
            step,
            window: self
                .provider
                .caps(&self.model)
                .context_window
                .filter(|window| *window > 0),
            spent_micro_usd: spent,
            ceiling_micro_usd: ceiling,
            long_prompt_above: recode_llm::caps::lookup(&self.model)
                .and_then(|info| info.long_prompt)
                .map(|(threshold, _)| threshold),
        }
    }

    /// Make `view` the whole context, after a comp marker that says why. Stored as copies with new
    /// ids behind a bounce point, so nothing already stored changes (rule 8).
    pub(crate) async fn reframe_unplugged(
        &mut self,
        note: &str,
        view: Vec<Message>,
    ) -> Result<(), AgentError> {
        let marker = unplugged::marker(note);
        let rest: Vec<Message> = view
            .into_iter()
            .filter(|message| !unplugged::is_comp_marker(message))
            .map(|mut message| {
                message.id = recode_core::MessageId::new();
                message
            })
            .collect();
        require_clean(&serde_json::to_value(&marker)?)?;
        for message in &rest {
            require_clean(&serde_json::to_value(message)?)?;
        }
        if let Some(session) = &self.session {
            let take = session.take.clone();
            let (stored_marker, stored_rest) = (marker.clone(), rest.clone());
            blocking(session.store.clone(), move |db| {
                db.reframe_context(&take, &stored_marker, &stored_rest)?;
                Ok(())
            })
            .await?;
        }
        self.messages = std::iter::once(marker).chain(rest).collect();
        self.record(|recorder| recorder.cut("edited", None, None));
        Ok(())
    }

    pub(crate) async fn append_message(&self, message: &Message) -> Result<(), AgentError> {
        self.save_message(message, |db, take, message| {
            db.append_message(take, message)
        })
        .await
    }

    /// Save a message the next request carries. It reaches the disk with that request's own row,
    /// before the request leaves; until then only a power cut or a system crash can lose it.
    pub(crate) async fn append_message_for_request(
        &self,
        message: &Message,
    ) -> Result<(), AgentError> {
        self.save_message(message, |db, take, message| {
            db.append_message_for_request(take, message)
        })
        .await
    }

    async fn save_message(
        &self,
        message: &Message,
        save: impl FnOnce(&Store, &TakeId, &Message) -> recode_store::Result<StoredMessage>
        + Send
        + 'static,
    ) -> Result<(), AgentError> {
        require_clean(&serde_json::to_value(message)?)?;
        if let Some(session) = &self.session {
            let take = session.take.clone();
            let saved = message.clone();
            blocking(session.store.clone(), move |db| {
                save(db, &take, &saved)?;
                Ok(())
            })
            .await?;
            self.record(|recorder| recorder.saved(message));
        }
        Ok(())
    }
}
