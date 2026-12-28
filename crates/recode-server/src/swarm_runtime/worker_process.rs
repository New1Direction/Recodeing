//! The `recode` process behind a live worker turn, and what it streams.

use super::{
    MAX_LIVE_STREAM_BYTES, MAX_STDERR_TAIL_BYTES, SwarmManager, WORKER_TURN_TIMEOUT, now_ms,
};
use crate::Shared;
use crate::run_access::RunAccess;
use crate::stop_signal::StopSignal;
use recode_gate::programs::Program;
use recode_line::{
    ContentBlock, Delta, OutMessage, Parsed, StreamEvent, SystemMessage, parse_out_line,
};
use recode_tape::redact::redact_string;
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};

fn summarize_tool_activity(name: &str, input: &Value) -> String {
    let target = input
        .get("path")
        .or_else(|| input.get("pattern"))
        .or_else(|| input.get("command"))
        .or_else(|| input.get("action"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let short_target = if target.chars().count() > 48 {
        let s: String = target.chars().take(48).collect();
        format!("{s}…")
    } else {
        target.to_string()
    };
    let clean_target = redact_string(&short_target).0;
    if clean_target.is_empty() {
        name.to_string()
    } else {
        format!("{name} {clean_target}")
    }
}

struct WorkerOutput {
    last_assistant_text: String,
    final_result_text: String,
    result_error: Option<String>,
    last_stream_emit: tokio::time::Instant,
}

impl SwarmManager {
    fn update_member_activity(&self, swarm_id: &str, member_name: &str, label: &str) {
        let emit_seq = if let Ok(mut guard) = self.swarms.lock()
            && let Some(rec) = guard.get_mut(swarm_id)
            && let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name)
        {
            if m.current_activity == label {
                None
            } else {
                m.current_activity = label.to_string();
                m.updated_at_ms = now_ms();
                rec.next_seq = rec.next_seq.saturating_add(1);
                Some(rec.next_seq)
            }
        } else {
            None
        };
        if let Some(seq) = emit_seq {
            self.emit(swarm_id, seq);
        }
    }

    fn append_member_stream(&self, swarm_id: &str, member_name: &str, chunk: &str, emit_now: bool) {
        if chunk.is_empty() {
            return;
        }
        let clean = redact_string(chunk).0;
        let emit_seq = if let Ok(mut guard) = self.swarms.lock()
            && let Some(rec) = guard.get_mut(swarm_id)
            && let Some(m) = rec.members.iter_mut().find(|m| m.name == member_name)
        {
            m.live_stream.push_str(&clean);
            if m.live_stream.len() > MAX_LIVE_STREAM_BYTES {
                let mut start = m.live_stream.len() - MAX_LIVE_STREAM_BYTES;
                while start < m.live_stream.len() && !m.live_stream.is_char_boundary(start) {
                    start += 1;
                }
                m.live_stream.drain(..start);
            }
            m.updated_at_ms = now_ms();
            if emit_now {
                rec.next_seq = rec.next_seq.saturating_add(1);
                Some(rec.next_seq)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(seq) = emit_seq {
            self.emit(swarm_id, seq);
        }
    }

    /// Shows what a line of the worker's output says, and keeps what its answer will need.
    fn take_line(
        &self,
        swarm_id: &str,
        member_name: &str,
        line: &str,
        line_no: u64,
        output: &mut WorkerOutput,
        observed_tools: &mut Vec<String>,
    ) {
        if let Ok(Parsed::Known(boxed)) = parse_out_line(line, line_no) {
            match *boxed {
                OutMessage::System(SystemMessage::ToolStarted { name, input, .. }) => {
                    let label = summarize_tool_activity(&name, &input);
                    if observed_tools.len() < 32 {
                        observed_tools.push(label.clone());
                    }
                    self.update_member_activity(swarm_id, member_name, &label);
                }
                OutMessage::Assistant(a) => {
                    let mut buf = String::new();
                    for block in a.message.content {
                        match block {
                            ContentBlock::Text { text } => {
                                if !buf.is_empty() {
                                    buf.push('\n');
                                }
                                buf.push_str(&text);
                            }
                            ContentBlock::ToolUse { name, input, .. } => {
                                let label = summarize_tool_activity(&name, &input);
                                if observed_tools.len() < 32 {
                                    observed_tools.push(label.clone());
                                }
                                self.update_member_activity(swarm_id, member_name, &label);
                            }
                            _ => {}
                        }
                    }
                    if !buf.trim().is_empty() {
                        output.last_assistant_text = buf;
                    }
                }
                OutMessage::StreamEvent(ev) => {
                    if let StreamEvent::ContentBlockDelta { delta, .. } = ev.event {
                        let chunk = match delta {
                            Delta::TextDelta { text } => Some(text),
                            Delta::ThinkingDelta { thinking } => Some(thinking),
                            _ => None,
                        };
                        if let Some(chunk) = chunk {
                            let emit_now =
                                output.last_stream_emit.elapsed() >= Duration::from_millis(250);
                            if emit_now {
                                output.last_stream_emit = tokio::time::Instant::now();
                            }
                            self.append_member_stream(swarm_id, member_name, &chunk, emit_now);
                        }
                    }
                }
                OutMessage::Result(res) => {
                    if res.is_error
                        && let Some(err) = res.error
                        && !err.trim().is_empty()
                    {
                        output.result_error = Some(err);
                    }
                    if let Some(txt) = res.result
                        && !txt.trim().is_empty()
                    {
                        output.final_result_text = txt;
                    }
                }
                _ => {}
            }
        } else if let Ok(val) = serde_json::from_str::<Value>(line) {
            if val.get("is_error").and_then(Value::as_bool) == Some(true)
                && let Some(err) = val.get("error").and_then(Value::as_str)
                && !err.trim().is_empty()
            {
                output.result_error = Some(err.to_string());
            }
            if let Some(txt) = val.get("result").and_then(Value::as_str)
                && !txt.trim().is_empty()
            {
                output.final_result_text = txt.to_string();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_live_child_turn(
        &self,
        state: &Arc<Shared>,
        swarm_id: &str,
        member_name: &str,
        workdir: &Path,
        prompt: &str,
        provider: Option<&str>,
        model: &str,
        access: &RunAccess,
        stop: &StopSignal,
        observed_tools: &mut Vec<String>,
    ) -> Result<String, String> {
        let not_started = |why| format!("Failed to start worker process: {why}");
        let agent = state.agent_in(workdir).map_err(not_started)?;
        let (mut command, held) = agent;
        set_up_worker(
            &mut command,
            state,
            swarm_id,
            member_name,
            prompt,
            provider,
            model,
        );
        command.args(access.for_a_worker().args());
        let started = Program::start(&mut command, Stdio::null());
        let mut worker = started.map_err(not_started)?;
        drop(held);
        let stderr_task = worker
            .take_stderr()
            .map(|stderr| tokio::spawn(read_stderr_tail(stderr)));
        let Some(stdout) = worker.take_stdout() else {
            return Err("Worker stdout unavailable".to_string());
        };
        let mut lines = BufReader::new(stdout).lines();

        let mut line_no = 0_u64;
        let deadline = tokio::time::Instant::now() + WORKER_TURN_TIMEOUT;
        let mut output = WorkerOutput {
            last_assistant_text: String::new(),
            final_result_text: String::new(),
            result_error: None,
            last_stream_emit: tokio::time::Instant::now() - Duration::from_secs(1),
        };
        loop {
            if stop.is_stopped() {
                stop_worker(worker, lines).await;
                return Err("Stopped by user".to_string());
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                stop_worker(worker, lines).await;
                return Err(format!(
                    "Worker timed out after {}s",
                    WORKER_TURN_TIMEOUT.as_secs()
                ));
            }
            let next_line = tokio::select! {
                res = tokio::time::timeout(remaining, lines.next_line()) => res,
                _ = stop.stopped() => {
                    stop_worker(worker, lines).await;
                    return Err("Stopped by user".to_string());
                }
            };
            match next_line {
                Ok(Ok(Some(line))) => {
                    line_no = line_no.saturating_add(1);
                    self.take_line(
                        swarm_id,
                        member_name,
                        &line,
                        line_no,
                        &mut output,
                        observed_tools,
                    );
                }
                Ok(Ok(None)) => break,
                Ok(Err(e)) => return Err(format!("Reading worker stream: {e}")),
                Err(_) => {
                    stop_worker(worker, lines).await;
                    return Err(format!(
                        "Worker timed out after {}s",
                        WORKER_TURN_TIMEOUT.as_secs()
                    ));
                }
            }
        }

        let status = worker
            .wait()
            .await
            .map_err(|e| format!("Waiting on worker exit: {e}"))?;
        let stderr_tail = match stderr_task {
            Some(handle) => match tokio::time::timeout(Duration::from_secs(2), handle).await {
                Ok(Ok(tail)) => tail,
                _ => String::new(),
            },
            None => String::new(),
        };
        worker_answer(status, &stderr_tail, output, member_name)
    }
}

/// Stops a worker and reads on until then: one that nobody listens to is stuck on what it says last.
async fn stop_worker(mut worker: Program, lines: Lines<BufReader<ChildStdout>>) {
    worker.give_back_stdout(lines.into_inner().into_inner());
    worker.stop().await;
}

async fn read_stderr_tail<R: AsyncRead + Unpin>(mut reader: R) -> String {
    let mut tail = Vec::new();
    let mut buf = [0_u8; 2048];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > MAX_STDERR_TAIL_BYTES * 2 {
                    let drop_to = tail.len().saturating_sub(MAX_STDERR_TAIL_BYTES);
                    tail.drain(..drop_to);
                }
            }
        }
    }
    if tail.len() > MAX_STDERR_TAIL_BYTES {
        let drop_to = tail.len() - MAX_STDERR_TAIL_BYTES;
        tail.drain(..drop_to);
    }
    redact_string(&String::from_utf8_lossy(&tail)).0
}

fn set_up_worker(
    cmd: &mut Command,
    state: &Shared,
    swarm_id: &str,
    member_name: &str,
    prompt: &str,
    provider: Option<&str>,
    model: &str,
) {
    cmd.args([
        "-x",
        prompt,
        "--stream-json",
        "--partial-messages",
        "--no-save",
        "--max-requests",
        "24",
    ]);
    if let Some(p) = provider.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--provider", p]);
    }
    if !model.trim().is_empty() && model != "default" {
        cmd.args(["--model", model]);
    }
    cmd.env("RECODE_SWARM_API_URL", &state.origin)
        .env("RECODE_SWARM_API_TOKEN", &state.token)
        .env("RECODE_SWARM_ID", swarm_id)
        .env("RECODE_SWARM_MEMBER", member_name);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
}

/// What a worker that ended has to say, or why it failed. One that failed after it answered still counts by its answer.
fn worker_answer(
    status: std::process::ExitStatus,
    stderr_tail: &str,
    output: WorkerOutput,
    member_name: &str,
) -> Result<String, String> {
    let text = if !output.final_result_text.trim().is_empty() {
        output.final_result_text
    } else {
        output.last_assistant_text
    };
    if !status.success() && text.trim().is_empty() {
        let code = status.code().unwrap_or(-1);
        let msg = if let Some(err) = output.result_error {
            err
        } else if !stderr_tail.trim().is_empty() {
            format!("Worker exited with status {code}: {}", stderr_tail.trim())
        } else {
            format!("Worker exited with status {code}")
        };
        return Err(redact_string(&msg).0);
    }
    Ok(if text.trim().is_empty() {
        format!("@coordinator [DONE] @{member_name} finished.")
    } else {
        text
    })
}
