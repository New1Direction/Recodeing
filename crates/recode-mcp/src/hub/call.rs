//! Tool calls, for the agent and for a person.

use super::ask_clock::{AskClock, ClockedAsker};
use super::{Hub, NAME_IN_WARNING_BYTES, ToolRevision};
use crate::client::{Asker, CallOptions, CallResult, HostAsker};
use crate::convert;
use crate::error::McpError;
use crate::util::{clip, lock};
use recode_core::{Coded, ToolCx, ToolOutput, ToolSpec};
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

struct CallFailure {
    error: McpError,
    may_have_dispatched: bool,
}

fn requests_chromium(tool: &str, arguments: &Map<String, Value>) -> bool {
    tool == "screenshot"
        || arguments
            .get("tier")
            .is_some_and(|v| !matches!(v.as_str(), Some("1" | "2" | "auto")))
        || ["require_visual", "auto_escalate"]
            .iter()
            .any(|key| arguments.get(*key).is_some_and(|v| v != false))
}

#[test]
fn marrow_native_reads_and_visual_opt_ins_are_distinct() {
    use serde_json::json;
    let needs_opt_in = |v: Value| requests_chromium("open", v.as_object().unwrap());
    assert!(!needs_opt_in(json!({})));
    assert!(!needs_opt_in(json!({"tier":"2","auto_escalate":false})));
    assert!(needs_opt_in(json!({"tier":"3"})));
    assert!(needs_opt_in(json!({"tier":"auto-escalate"})));
    assert!(needs_opt_in(json!({"require_visual":true})));
    assert!(needs_opt_in(json!({"auto_escalate":true})));
    assert!(requests_chromium("screenshot", &Map::new()));
}

impl CallFailure {
    fn before(error: McpError) -> Self {
        Self {
            error,
            may_have_dispatched: false,
        }
    }

    fn after(error: McpError) -> Self {
        Self {
            error,
            may_have_dispatched: true,
        }
    }
}

impl Hub {
    /// Whether `tool` of `server` is on offer right now. A server that is not ready says why
    /// first.
    pub(super) fn offered(&self, server: &str, tool: &str) -> Result<ToolRevision, McpError> {
        self.ready_client(server)?;
        let state = lock(&self.inner.state);
        if state
            .slots
            .get(server)
            .is_some_and(|slot| slot.tools_uncertain || slot.relisting || slot.relist_again)
        {
            return Err(McpError::NotReady {
                server: server.into(),
                state: "tool list is being refreshed or could not be verified".into(),
            });
        }
        let entry = state
            .catalog
            .entries
            .iter()
            .find(|entry| entry.server == server && entry.tool == tool)
            .ok_or_else(|| McpError::ToolNotOffered {
                server: server.to_string(),
                tool: clip(tool, NAME_IN_WARNING_BYTES),
            })?;
        Ok(ToolRevision {
            spec: entry.spec.clone(),
            remote_name: entry.tool.clone(),
            revision: entry.revision,
        })
    }

    /// Call the tool the model knows as `public_name`. Never fails: whatever goes wrong becomes
    /// a [`ToolOutput`] with `is_error` set and text that names the server.
    pub async fn call(&self, public_name: &str, input: Value, cx: &ToolCx) -> ToolOutput {
        match self.resolve(public_name) {
            Some((server, tool)) => self.call_tool(&server, &tool, input, cx).await,
            None => {
                let error = McpError::UnknownTool(public_name.to_string());
                ToolOutput::error(format!(
                    "{error}. Its MCP server may have stopped or changed its tools; the current \
                     tools are listed by `find_tools`."
                ))
                .with_data(serde_json::json!({"error": error.code()}))
            }
        }
    }

    /// Call `tool` on `server` for the agent: the input comes from the model, questions the
    /// server asks go to `cx.host`, and `cx.cancel` stops the call. Only a tool that is on
    /// offer right now (see [`Hub::specs`]) is called; anything else is an error output.
    pub async fn call_tool(
        &self,
        server: &str,
        tool: &str,
        input: Value,
        cx: &ToolCx,
    ) -> ToolOutput {
        self.call_tool_with_revision(server, tool, input, cx, None)
            .await
    }

    pub(crate) async fn call_registered(
        &self,
        server: &str,
        tool: &str,
        spec: &ToolSpec,
        revision: u64,
        input: Value,
        cx: &ToolCx,
    ) -> ToolOutput {
        let expected = ToolRevision {
            spec: spec.clone(),
            remote_name: tool.to_string(),
            revision,
        };
        self.call_tool_with_revision(server, tool, input, cx, Some(expected))
            .await
    }

    async fn call_tool_with_revision(
        &self,
        server: &str,
        tool: &str,
        input: Value,
        cx: &ToolCx,
        expected: Option<ToolRevision>,
    ) -> ToolOutput {
        let arguments = match input {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => {
                let error = McpError::Unsupported {
                    server: server.to_string(),
                    reason: format!(
                        "tool input must be a JSON object, and this was {}",
                        convert::json_kind(&other)
                    ),
                };
                return convert::rejected_error_output(server, tool, &error);
            }
        };
        if let Err(error) = self.start_if_on_demand(server, &cx.cancel).await {
            return convert::rejected_error_output(server, tool, &error);
        }
        // The model may only call what is on offer right now. A handle from an earlier tool
        // list, or a name that was guessed, must not reach a tool that `include_tools` leaves
        // out, that the server dropped, or that was left out as unusable.
        let current = match self.offered(server, tool) {
            Ok(current) => current,
            Err(error) => return convert::rejected_error_output(server, tool, &error),
        };
        let expected = match expected {
            Some(expected) => match self.offer_now(server, expected, current) {
                Ok(expected) => Some(expected),
                Err(error) => return convert::rejected_error_output(server, tool, &error),
            },
            None => Some(current),
        };
        if server == "marrow" {
            let socket = lock(&self.inner.state)
                .slots
                .get(server)
                .and_then(|slot| slot.marrow_socket.clone());
            if let Some(path) = socket {
                let reason = if requests_chromium(tool, &arguments)
                    && (self.inner.options.env)("RECODE_MARROW_TIER3").as_deref() != Some("1")
                {
                    Some(
                        "Chromium is off for this preset. The user can opt in by launching Recodeing with RECODE_MARROW_TIER3=1 and configuring Tier 3 in marrowd.",
                    )
                } else {
                    recode_ext::mcp_catalog::marrow_socket_issue(&path)
                };
                if let Some(reason) = reason {
                    return convert::rejected_error_output(
                        server,
                        tool,
                        &McpError::NotReady {
                            server: server.into(),
                            state: reason.into(),
                        },
                    );
                }
            }
        }
        let options = CallOptions {
            cancel: Some(cx.cancel.clone()),
            asker: Some(Arc::new(HostAsker(cx.host.clone()))),
        };
        match self
            .call_raw_with_phase(server, tool, arguments, options, expected, true)
            .await
        {
            Ok((result, redacted)) => {
                let mut output =
                    convert::tool_output(server, tool, result, self.inner.options.limits);
                if redacted {
                    output.data["environment_redacted"] = serde_json::json!(true);
                }
                output
            }
            Err(failure) if failure.may_have_dispatched => {
                convert::attempted_error_output(server, tool, &failure.error)
            }
            Err(failure) => convert::rejected_error_output(server, tool, &failure.error),
        }
    }

    /// Call `tool` on `server` and return what the server sent, unconverted. Applies the call
    /// timeout and honours `options.cancel`. For front ends where a person calls a tool
    /// directly: unlike [`Hub::call_tool`] it sends any tool name to a ready server, listed or
    /// not, so it must not be handed input that came from a model.
    pub async fn call_raw(
        &self,
        server: &str,
        tool: &str,
        arguments: Map<String, Value>,
        options: CallOptions,
    ) -> Result<CallResult, McpError> {
        self.call_raw_with_phase(server, tool, arguments, options, None, false)
            .await
            .map(|(result, _)| result)
            .map_err(|failure| failure.error)
    }

    async fn call_raw_with_phase(
        &self,
        server: &str,
        tool: &str,
        arguments: Map<String, Value>,
        mut options: CallOptions,
        expected: Option<ToolRevision>,
        for_agent: bool,
    ) -> Result<(CallResult, bool), CallFailure> {
        let (deadline, timeout_ms) = self.call_deadline(server).map_err(CallFailure::before)?;
        let cancel = options.cancel.clone().unwrap_or_default();
        let client = self
            .checked_client(server, &cancel, deadline, timeout_ms, expected)
            .await
            .map_err(CallFailure::before)?;
        if cancel.is_cancelled() {
            return Err(CallFailure::before(McpError::Cancelled {
                server: server.into(),
            }));
        }
        Self::ensure_time(server, deadline, timeout_ms).map_err(CallFailure::before)?;
        // Time the person spends reading a question is not the server's time.
        let clock = Arc::new(AskClock::default());
        options.asker = options.asker.take().map(|inner| {
            Arc::new(ClockedAsker {
                inner,
                clock: clock.clone(),
            }) as Arc<dyn Asker>
        });
        let call = client.call_tool(tool, arguments, options);
        tokio::pin!(call);
        let mut deadline = deadline;
        let result = loop {
            tokio::select! {
                result = &mut call => break result,
                _ = cancel.cancelled() => break Err(McpError::Cancelled { server: server.to_string() }),
                _ = tokio::time::sleep_until(deadline) => {
                    let waited = clock.take_waited();
                    if !waited.is_zero() {
                        deadline = deadline.checked_add(waited).ok_or_else(|| CallFailure::after(McpError::Config {
                            server: server.into(), reason: "call deadline overflowed".into()
                        }))?;
                    } else if clock.asking() {
                        deadline = Instant::now() + Duration::from_millis(200);
                    } else {
                        break Err(McpError::Timeout {
                            server: server.to_string(),
                            millis: timeout_ms,
                        });
                    }
                }
            }
        };
        if let Err(McpError::NeedsLogin { challenge, .. }) = &result {
            let challenge = challenge.clone();
            let mut state = lock(&self.inner.state);
            if let Some(slot) = state.slots.get_mut(server) {
                slot.challenge = challenge.or(slot.challenge.take());
            }
        }
        let mut result = result.map_err(CallFailure::after)?;
        let redacted = if for_agent {
            client
                .redact_tool_result_for_agent(&mut result)
                .map_err(CallFailure::after)?
        } else {
            false
        };
        Ok((result, redacted))
    }
}
