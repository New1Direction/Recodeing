//! Helpers that run in the background within a turn. A helper is started, the parent keeps
//! working, and before the turn ends each helper's report is delivered or a note says it stopped.

use crate::AgentError;
use crate::{TurnObservation, Update};
use futures_util::FutureExt;
use recode_core::Coded;
use recode_core::{CancellationToken, Message, MessageKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const BACKGROUND_FIELD: &str = "true: return at once and keep working while the helper runs. \
     Its report is added to the conversation when it finishes, before your turn can end.";

const BACKGROUND_SENTENCE: &str = " Set background to true to keep working while the helper \
     runs: the call returns at once with the helper's id, and the report is added to the \
     conversation when it finishes, before your turn can end. Do not repeat a background \
     helper's task while it runs.";

/// `spec` with the `background` field offered.
pub(crate) fn with_background(mut spec: ToolSpec) -> ToolSpec {
    if let Some(properties) = spec
        .input_schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        properties.insert(
            "background".into(),
            json!({"type": "boolean", "description": BACKGROUND_FIELD}),
        );
        spec.description.push_str(BACKGROUND_SENTENCE);
    }
    spec
}

/// What a running helper was asked to do, for its report and for front ends.
pub(crate) struct Started {
    pub(crate) tool: String,
    pub(crate) kind: String,
    pub(crate) task: String,
    pub(crate) call_id: String,
}

struct Running {
    id: String,
    started: Started,
    #[allow(dead_code)] // Read when helpers are stopped, which lands next.
    cancel: CancellationToken,
    #[allow(dead_code)] // Awaited when helpers are stopped, which lands next.
    handle: JoinHandle<()>,
}

type Done = (String, Result<ToolOutput, AgentError>);

/// The background helpers of the current turn.
pub(crate) struct Background {
    count: u32,
    running: Vec<Running>,
    done_tx: mpsc::UnboundedSender<Done>,
    done_rx: mpsc::UnboundedReceiver<Done>,
}

impl Default for Background {
    fn default() -> Self {
        let (done_tx, done_rx) = mpsc::unbounded_channel();
        Background {
            count: 0,
            running: Vec::new(),
            done_tx,
            done_rx,
        }
    }
}

impl Background {
    /// Run `run` on its own task and return the helper's id: `bg1`, `bg2`, ...
    pub(crate) fn start(
        &mut self,
        started: Started,
        run: impl Future<Output = Result<ToolOutput, AgentError>> + Send + 'static,
        cancel: CancellationToken,
    ) -> String {
        self.count += 1;
        let id = format!("bg{}", self.count);
        let done_id = id.clone();
        let done_tx = self.done_tx.clone();
        let handle = tokio::spawn(async move {
            // A panic in the helper must still end in a result, or the turn would wait forever.
            let result = AssertUnwindSafe(run)
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    Err(AgentError::Stop(
                        "the helper stopped unexpectedly; no work was retried".into(),
                    ))
                });
            // The receiver lives as long as this set; once it is gone, no turn can take a report.
            let _ = done_tx.send((done_id, result));
        });
        self.running.push(Running {
            id: id.clone(),
            started,
            cancel,
            handle,
        });
        id
    }

    /// Whether no helper is running or waiting to be delivered.
    pub(crate) fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    /// The ids of helpers not yet delivered, oldest first, joined for a notice.
    pub(crate) fn waiting_on(&self) -> String {
        let ids: Vec<&str> = self.running.iter().map(|r| r.id.as_str()).collect();
        ids.join(", ")
    }

    fn finish(&mut self, (id, result): Done) -> Option<Finished> {
        let at = self.running.iter().position(|running| running.id == id)?;
        // The task sent its result as its last act, so its handle has nothing left to give.
        let Running { started, .. } = self.running.remove(at);
        Some(Finished {
            id,
            started,
            result,
        })
    }

    /// Every helper that finished since the last call, in the order they finished. Never waits.
    pub(crate) fn take_finished(&mut self) -> Vec<Finished> {
        let mut finished = Vec::new();
        while let Ok(done) = self.done_rx.try_recv() {
            finished.extend(self.finish(done));
        }
        finished
    }

    /// Wait for the next helper to finish. `None` when none is running or `cancel` fires first.
    pub(crate) async fn wait_next(&mut self, cancel: &CancellationToken) -> Option<Finished> {
        while !self.running.is_empty() {
            let done = tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                done = self.done_rx.recv() => done?,
            };
            if let Some(finished) = self.finish(done) {
                return Some(finished);
            }
        }
        None
    }
}

/// A helper whose run ended, ready to deliver.
pub(crate) struct Finished {
    pub(crate) id: String,
    pub(crate) started: Started,
    pub(crate) result: Result<ToolOutput, AgentError>,
}

/// The message that carries a helper's report to the model: what it was asked, then the result
/// the blocking call would have returned. Redacted like everything saved.
fn report_message(id: &str, started: &Started, output: &ToolOutput) -> Result<Message, AgentError> {
    let status = if output.is_error {
        "ended with an error"
    } else {
        "finished"
    };
    let text = format!(
        "Background helper {id} ({}) {status}. Task: {}\nStarted by call {}.\n\n{}",
        started.kind,
        started.task,
        started.call_id,
        output.text()
    );
    Ok(Message::user(crate::clean_text(&text)?).with_kind(MessageKind::HelperReport))
}

const UNMETERED: &str = "background helpers are not available when this take has a spend ceiling: \
     a helper's requests could get your own next request refused. Run the helper without \
     background";

impl crate::Agent {
    /// `spec` as offered to the model: with `background` when background helpers are on.
    pub(crate) fn offered_helper(&self, spec: ToolSpec) -> ToolSpec {
        if self.background_helpers {
            with_background(spec)
        } else {
            spec
        }
    }

    /// Whether a helper call runs in the background. `Err` is the refusal the model sees; a
    /// `background` field sent while the feature is off is refused like any unknown field.
    pub(crate) fn background_requested(
        &self,
        requested: Option<bool>,
        invalid: &str,
    ) -> Result<Result<bool, ToolOutput>, AgentError> {
        let Some(requested) = requested else {
            return Ok(Ok(false));
        };
        if !self.background_helpers {
            return Ok(Err(ToolOutput::error(invalid)));
        }
        if !requested {
            return Ok(Ok(false));
        }
        // The budget refuses a request whose worst case could pass the ceiling rather than wait
        // for requests in flight, so a helper's requests could end the parent's turn.
        if let Some(budget) = &self.budget
            && budget.spend_ceiling()?.is_some()
        {
            return Ok(Err(
                ToolOutput::error(UNMETERED).with_data(json!({ "code": "background_unmetered" }))
            ));
        }
        Ok(Ok(true))
    }

    /// Start an admitted helper on its own task and return the tool result the model sees now.
    pub(crate) fn start_background(
        &self,
        call: &recode_core::ToolCall,
        run: crate::delegate::HelperRun,
    ) -> Result<ToolOutput, AgentError> {
        let (run, cancel) = run.detach();
        let kind = run.kind_name();
        let started = Started {
            tool: call.name.clone(),
            kind: kind.to_string(),
            task: run.task().to_string(),
            call_id: call.id.clone(),
        };
        let id = self
            .background
            .lock()
            .map_err(|_| AgentError::Session("background helper state is unavailable".into()))?
            .start(started, run.run(), cancel);
        let mut output = ToolOutput::ok(format!(
            "Started background helper {id} ({kind}). Its report will be added to this \
             conversation when it finishes. If the turn ends first, the helper is stopped and \
             you will be told. Keep working; do not repeat its task."
        ));
        output.data = json!({ "background_id": id, "helper_kind": kind });
        Ok(output)
    }
}

fn state_unavailable() -> AgentError {
    AgentError::Session("background helper state is unavailable".into())
}

impl crate::Agent {
    /// Save and show the reports of `finished` helpers, in order. A helper that did not finish
    /// stops the turn, as it would have as a blocking call; the others are still delivered first.
    pub(crate) async fn deliver_helper_reports(
        &mut self,
        finished: Vec<Finished>,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<usize, AgentError> {
        let mut delivered = 0;
        let mut failed = None;
        for done in finished {
            let output = match done.result {
                Ok(output) => output,
                Err(error) => {
                    failed.get_or_insert(AgentError::Stop(format!(
                        "background helper {} ({}) did not finish ({}); no work was retried",
                        done.id,
                        done.started.kind,
                        error.code()
                    )));
                    continue;
                }
            };
            let message = report_message(&done.id, &done.started, &output)?;
            self.append_message(&message).await?;
            on_update(Update::HelperReport {
                id: &done.id,
                tool: &done.started.tool,
                output: &output,
            });
            on_observation(TurnObservation::HelperReport(&message));
            self.messages.push(message);
            delivered += 1;
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(delivered),
        }
    }

    /// Deliver every helper that has finished. Never waits.
    pub(crate) async fn deliver_finished_helpers(
        &mut self,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
    ) -> Result<usize, AgentError> {
        let finished = self
            .background
            .get_mut()
            .map_err(|_| state_unavailable())?
            .take_finished();
        self.deliver_helper_reports(finished, on_update, on_observation)
            .await
    }

    /// When helpers are still running, wait for the next to finish and deliver it with any other
    /// finished ones. Returns how many were delivered: 0 when none was running.
    pub(crate) async fn wait_for_helpers(
        &mut self,
        on_update: &mut impl FnMut(Update<'_>),
        on_observation: &mut impl FnMut(TurnObservation<'_>),
        cancel: &CancellationToken,
    ) -> Result<usize, AgentError> {
        let background = self.background.get_mut().map_err(|_| state_unavailable())?;
        if background.is_empty() {
            return Ok(0);
        }
        let waiting = background.waiting_on();
        let plural = if waiting.contains(',') { "s" } else { "" };
        on_update(Update::Notice(&format!(
            "waiting for background helper{plural} {waiting}"
        )));
        let Some(first) = background.wait_next(cancel).await else {
            return Err(AgentError::Stop(
                "the turn was interrupted; review any changes before continuing".into(),
            ));
        };
        let mut finished = vec![first];
        finished.extend(background.take_finished());
        self.deliver_helper_reports(finished, on_update, on_observation)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(task: &str) -> Started {
        Started {
            tool: "delegate_investigation".into(),
            kind: "code".into(),
            task: task.into(),
            call_id: "call_1".into(),
        }
    }

    #[tokio::test]
    async fn helpers_that_finish_together_come_out_in_finish_order() {
        let mut background = Background::default();
        let (first_tx, first_rx) = tokio::sync::oneshot::channel::<()>();
        let (second_tx, second_rx) = tokio::sync::oneshot::channel::<()>();
        let first = background.start(
            started("first"),
            async move {
                let _ = first_rx.await;
                Ok(ToolOutput::ok("first report"))
            },
            CancellationToken::new(),
        );
        let second = background.start(
            started("second"),
            async move {
                let _ = second_rx.await;
                Ok(ToolOutput::ok("second report"))
            },
            CancellationToken::new(),
        );
        assert_eq!((first.as_str(), second.as_str()), ("bg1", "bg2"));
        assert!(background.take_finished().is_empty());
        second_tx.send(()).unwrap();
        let next = background
            .wait_next(&CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(next.id, "bg2");
        first_tx.send(()).unwrap();
        let next = background
            .wait_next(&CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(next.id, "bg1");
        assert!(background.is_empty());
    }

    #[tokio::test]
    async fn every_finished_helper_is_taken_in_one_go() {
        let mut background = Background::default();
        for task in ["a", "b"] {
            background.start(
                started(task),
                async { Ok(ToolOutput::ok("done")) },
                CancellationToken::new(),
            );
        }
        while background
            .running
            .iter()
            .any(|running| !running.handle.is_finished())
        {
            tokio::task::yield_now().await;
        }
        let ids: Vec<String> = background
            .take_finished()
            .into_iter()
            .map(|f| f.id)
            .collect();
        assert_eq!(ids, ["bg1", "bg2"]);
        assert!(background.is_empty());
    }

    #[tokio::test]
    async fn a_helper_that_panics_still_ends_with_a_result() {
        let mut background = Background::default();
        background.start(
            started("panics"),
            async { panic!("helper bug") },
            CancellationToken::new(),
        );
        let finished = background
            .wait_next(&CancellationToken::new())
            .await
            .unwrap();
        assert!(finished.result.is_err());
    }

    #[tokio::test]
    async fn waiting_ends_when_the_turn_is_cancelled() {
        let mut background = Background::default();
        background.start(
            started("never"),
            std::future::pending(),
            CancellationToken::new(),
        );
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(background.wait_next(&cancel).await.is_none());
        assert!(!background.is_empty());
    }

    #[test]
    fn a_report_is_redacted_and_says_what_was_asked() {
        let output = ToolOutput::ok(format!("found ghp_{}", "a".repeat(36)));
        let message = report_message("bg1", &started("Find the token"), &output).unwrap();
        let text = message.text();
        assert_eq!(message.meta.kind, MessageKind::HelperReport);
        assert!(text.starts_with("Background helper bg1 (code) finished. Task: Find the token"));
        assert!(text.contains("Started by call call_1."));
        assert!(text.contains("[REDACTED"), "{text}");
        assert!(!text.contains(&"a".repeat(36)), "{text}");
    }
}
