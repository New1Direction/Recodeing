//! Helpers that run in the background within a turn. A helper is started, the parent keeps
//! working, and before the turn ends each helper's report is delivered or a note says it stopped.

use crate::AgentError;
use recode_core::{CancellationToken, ToolOutput, ToolSpec};
use serde_json::{Value, json};
use std::future::Future;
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
#[allow(dead_code)] // Read when reports are delivered, which lands next.
pub(crate) struct Started {
    pub(crate) tool: String,
    pub(crate) kind: String,
    pub(crate) task: String,
    pub(crate) call_id: String,
}

#[allow(dead_code)] // Read when reports are delivered and helpers stopped, which land next.
struct Running {
    id: String,
    started: Started,
    cancel: CancellationToken,
    handle: JoinHandle<()>,
}

type Done = (String, Result<ToolOutput, AgentError>);

/// The background helpers of the current turn.
pub(crate) struct Background {
    count: u32,
    running: Vec<Running>,
    done_tx: mpsc::UnboundedSender<Done>,
    #[allow(dead_code)] // Read when reports are delivered, which lands next.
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
            let result = run.await;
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
    #[allow(dead_code)] // Used when reports are delivered, which lands next.
    pub(crate) fn is_empty(&self) -> bool {
        self.running.is_empty()
    }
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
