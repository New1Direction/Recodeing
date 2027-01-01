//! Keeping the context in bounds: compaction, handoff to a new take, and the spend counted elsewhere for the take.
//!
//! Compaction puts a summary in the place of the older part of the conversation, between two steps of a turn or after
//! it. The last steps stay as they are. Nothing that is stored is touched.

use super::turn_so_far::{last_steps, length};
use crate::*;

/// The most of the last steps that stays as it is, except for the very last one.
const MOST_KEPT_BYTES: u64 = 64 * 1024;
/// The most notes that stay and are neither guidance nor from the beginning of the turn.
const OTHER_NOTES: usize = 8;
const OTHER_NOTES_BYTES: usize = 32 * 1024;
/// How the notes begin that are written new each time.
const MADE_ANEW: [&str; 3] = [
    "[Recodeing preserved notes]",
    "[Recodeing verified project lessons]",
    background::STILL_RUNNING,
];

pub(super) fn not_shortened(error: &AgentError) -> String {
    format!("The conversation could not be shortened: {error}. The agent goes on with all of it.")
}

/// About how many tokens `messages` are.
fn tokens<'a>(messages: impl IntoIterator<Item = &'a Message>) -> u64 {
    let bytes: usize = messages.into_iter().map(length).sum();
    (bytes as u64).div_ceil(4)
}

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
        (result_bytes, run): (usize, Option<&RunId>),
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
        cancel: &CancellationToken,
    ) {
        let Some((used, window)) = *last_context else {
            return;
        };
        let projected = used.saturating_add(u64::try_from(result_bytes / 4).unwrap_or(0));
        let Some(kept) = self.kept_when_due(used, projected, window) else {
            return;
        };
        if cancel.is_cancelled() {
            return;
        }
        match self.shorten(Some(projected), (kept, run), cancel).await {
            Ok(after) => {
                *last_context = Some((after, window));
                on_observation(TurnObservation::Bounced {
                    before_tokens: Some(projected),
                    after_tokens: Some(after),
                });
                on_update(Update::Notice(
                    "The conversation got long, so its older steps were summarized. The turn goes on with the summary.",
                ));
            }
            Err(error) if !self.turn.is_told && !cancel.is_cancelled() => {
                self.turn.is_told = true;
                on_update(Update::Notice(&not_shortened(&error)));
            }
            Err(_) => {}
        }
    }

    /// Where the part of the conversation begins that stays, when it is to be made shorter: it will have `size`
    /// tokens, and the last request had `last`.
    pub(super) fn kept_when_due(&mut self, last: u64, size: u64, window: u64) -> Option<usize> {
        let ceiling = self.effective_compact_ceiling(window)?;
        if !self.turn.is_due(last, size, ceiling, window) {
            return None;
        }
        // The instructions and the tools are sent as well. Of what they leave, the last steps get a quarter, at
        // four bytes a token.
        let other = size.saturating_sub(tokens(&self.messages));
        let most = ceiling.saturating_sub(other).min(MOST_KEPT_BYTES);
        let most = usize::try_from(most).unwrap_or(usize::MAX);
        Some(last_steps(&self.messages, most))
    }

    /// After a turn that failed because the conversation does not fit the model any more. The next one would fail too.
    /// Gives what helps the person now.
    pub(super) async fn shorten_what_did_not_fit(
        &mut self,
        on_observation: &mut impl FnMut(TurnObservation<'_>),
        cancel: &CancellationToken,
    ) -> &'static str {
        if !self.bounce.enabled && self.unplugged.is_none() {
            return "Go on in a new conversation.";
        }
        // How long it was is not known: the provider counted nothing.
        let Ok(after) = self.auto_compact(None, cancel).await else {
            return "The conversation could not be shortened. Go on in a new one.";
        };
        on_observation(TurnObservation::Bounced {
            before_tokens: None,
            after_tokens: Some(after),
        });
        "The conversation was shortened. Send your message again."
    }

    /// Puts a summary in the place of the whole conversation, which took `used` tokens where that is known, and
    /// gives about how many it takes now.
    pub(crate) async fn auto_compact(
        &mut self,
        used: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<u64, AgentError> {
        let kept = self.messages.len();
        self.shorten(used, (kept, None), cancel).await
    }

    /// Puts a summary in the place of the first `kept` messages. `run` is the run of a saved conversation that goes
    /// on. What the person wrote in this turn stays word for word, and so do the notes that are still needed.
    pub(super) async fn shorten(
        &mut self,
        used: Option<u64>,
        (kept, run): (usize, Option<&RunId>),
        cancel: &CancellationToken,
    ) -> Result<u64, AgentError> {
        // However it ends: it is not tried again at once.
        self.turn.tried();
        let said = self.turn.said_before(&self.messages, kept);
        let summary = self.summary_of(kept, cancel).await?;
        let (summary, shown) = chapter::with_words(&summary, &said)?;
        let mut summary =
            compaction::build_summary_message("[Recodeing compacted context]", None, &summary)?;
        summary.blocks.extend(shown);

        let stays = &self.messages[kept..];
        let notes = self.notes_that_stay(kept);
        let ids: Vec<_> = notes
            .iter()
            .map(|(before, copy)| (before.clone(), copy.id.clone()))
            .collect();
        let copies: Vec<Message> = notes
            .into_iter()
            .map(|(_, copy)| copy)
            .chain(self.notes_made_anew(stays))
            .collect();
        for message in std::iter::once(&summary).chain(&copies) {
            require_clean(&serde_json::to_value(message)?)?;
        }

        let now = tokens([&summary]) + tokens(stays) + tokens(&copies);
        let after = match used {
            // The instructions and the tools are sent as before.
            Some(used) => {
                (used.saturating_sub(tokens(&self.messages)) + now).min(used.saturating_sub(1))
            }
            None => now,
        };
        let after = after.max(1);
        if let Some(session) = &self.session {
            let take = session.take.clone();
            let run = run.cloned();
            let ids = self.messages.iter().map(|message| message.id.clone());
            let context: Vec<_> = ids.collect();
            let (summary, copies) = (summary.clone(), copies.clone());
            blocking(session.store.clone(), move |db| {
                let keeping = recode_store::Keeping {
                    run: run.as_ref(),
                    context: &context,
                    keep_from: context.get(kept),
                    copies: &copies,
                    before_tokens: used,
                    after_tokens: Some(after),
                };
                db.bounce_keeping(&take, &summary, &keeping)?;
                Ok(())
            })
            .await?;
        }
        self.turn.cut(&self.messages, kept, said, &ids);
        let stays = self.messages.split_off(kept);
        self.messages = std::iter::once(summary)
            .chain(stays)
            .chain(copies)
            .collect();
        if let Ok(mut dedup) = self.read_dedup.lock() {
            dedup.clear();
        }
        self.record(|recorder| recorder.cut("compacted", used, Some(after)));
        Ok(after)
    }

    /// What the first `kept` messages say, in short.
    async fn summary_of(
        &self,
        kept: usize,
        cancel: &CancellationToken,
    ) -> Result<String, AgentError> {
        let gone = &self.messages[..kept];
        if matches!(self.bounce.mode, recode_core::config::BounceMode::Llm) {
            let (provider, model) = match &self.delegate_backend {
                Some((provider, model)) => (provider, model.as_str()),
                None => (&self.provider, self.model.as_str()),
            };
            let (budget, target) = (self.budget.as_ref(), self.spend_target());
            return compaction::summarize(
                provider,
                model,
                gone,
                None,
                budget,
                target.as_ref(),
                cancel,
            )
            .await;
        }
        let log = self.project_session_to_memory().await;
        let log = log.map(|log| log.to_string_lossy().into_owned());
        // Where the last of them stands in the whole conversation, which a pointer has to name.
        let upto = match (&self.session, gone.last()) {
            (Some(session), Some(last)) => {
                let (take, id) = (session.take.clone(), last.id.clone());
                let seq = move |db: &Store| Ok(db.message(&take, &id)?.seq);
                blocking(session.store.clone(), seq).await?
            }
            _ => u64::try_from(gone.len()).unwrap_or(1),
        };
        let take = self.current_take_id().to_string();
        chapter::Chapter::of(gone)?.text(&take, upto, log.as_deref())
    }

    /// Copies of the notes among the first `kept` messages that are still needed, in their order and each with the
    /// id that it had: all guidance, what came with the beginning of the turn, and the newest of the others.
    fn notes_that_stay(&self, kept: usize) -> Vec<(recode_core::MessageId, Message)> {
        let (mut count, mut bytes) = (0usize, 0usize);
        let mut stay = Vec::new();
        for message in self.messages[..kept].iter().rev() {
            let text = message.text();
            if message.meta.kind != recode_core::MessageKind::Harness
                || MADE_ANEW.iter().any(|title| text.starts_with(title))
            {
                continue;
            }
            let is_needed = text.starts_with(GUIDANCE_SNAPSHOT_MARKER)
                || text.starts_with(NESTED_GUIDANCE_MARKER)
                || self.turn.brief.contains(&message.id);
            if !is_needed {
                (count, bytes) = (count + 1, bytes + text.len());
                if count > OTHER_NOTES || bytes > OTHER_NOTES_BYTES {
                    continue;
                }
            }
            let copy = Message::user(text).with_kind(recode_core::MessageKind::Harness);
            stay.push((message.id.clone(), copy));
        }
        stay.reverse();
        stay
    }

    /// The notes that are written new behind each summary, unless one that `stays` says the same: the agent's own
    /// notes, what it learned about the project, and which helpers still run.
    fn notes_made_anew(&self, stays: &[Message]) -> Vec<Message> {
        let notes = self.notes.lock().ok().map(|notes| notes.clone());
        let notes = notes.filter(|notes| !notes.trim().is_empty());
        let helpers = self.background.lock().ok();
        let all = [
            notes.map(|notes| format!("[Recodeing preserved notes]\n{notes}")),
            format_lessons_harness_block(&self.root),
            helpers.and_then(|helpers| clean_text(&helpers.still_running()?).ok()),
        ];
        let is_new = |text: &String| !stays.iter().any(|message| message.text() == *text);
        all.into_iter()
            .flatten()
            .filter(is_new)
            .map(|text| Message::user(text).with_kind(recode_core::MessageKind::Harness))
            .collect()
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
