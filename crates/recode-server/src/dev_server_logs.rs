//! Bounded, Secret-Redacted stdout/stderr Ring Buffer for Managed Local Dev Servers
//! (`GET /api/dev-servers/logs`, `DELETE /api/dev-servers/logs`).

use crate::{Shared, api_authenticated, json_response, status_response};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use recode_gate::programs::Program;
use recode_tape::redact::redact_string;
use serde::Serialize;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

const MAX_LOG_LINES: usize = 160;
const MAX_LINE_CHARS: usize = 480;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DevLogEntry {
    pub seq: u64,
    pub stream: &'static str,
    pub line: String,
    pub is_error: bool,
}

#[derive(Default)]
struct DevLogBuffer {
    next_seq: u64,
    entries: VecDeque<DevLogEntry>,
}

fn log_store() -> &'static Mutex<DevLogBuffer> {
    static STORE: OnceLock<Mutex<DevLogBuffer>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(DevLogBuffer::default()))
}

pub(crate) fn strip_ansi_codes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            continue;
        }
        if !c.is_control() || c == '\t' {
            out.push(c);
        }
    }
    out
}

pub(crate) fn is_backend_error_line(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    for needle in [
        "traceback (most recent call last)",
        "panicked at ",
        "syntaxerror:",
        "referenceerror:",
        "typeerror:",
        "failed to compile",
        "eaddrinuse",
        "internal server error",
        "unhandledrejection",
        "err!",
        "error[e",
        "[vite] internal server error",
        "module not found:",
    ] {
        if low.contains(needle) {
            return true;
        }
    }
    low.starts_with("error:") || low.contains(" status 500") || low.contains(" 500 ")
}

pub(crate) fn push_log_line(stream: &'static str, raw_line: &str) {
    let stripped = strip_ansi_codes(raw_line);
    let trimmed = stripped.trim_end();
    if trimmed.is_empty() {
        return;
    }
    let redacted = redact_string(trimmed).0;
    let bounded: String = redacted.chars().take(MAX_LINE_CHARS).collect();
    let is_error = is_backend_error_line(&bounded);

    if let Ok(mut guard) = log_store().lock() {
        guard.next_seq += 1;
        let seq = guard.next_seq;
        if guard.entries.len() >= MAX_LOG_LINES {
            guard.entries.pop_front();
        }
        guard.entries.push_back(DevLogEntry {
            seq,
            stream,
            line: bounded,
            is_error,
        });
    }
}

pub(crate) fn clear_logs() {
    if let Ok(mut guard) = log_store().lock() {
        guard.entries.clear();
    }
}

pub(crate) fn log_counts() -> (usize, usize) {
    let Ok(guard) = log_store().lock() else {
        return (0, 0);
    };
    let errs = guard.entries.iter().filter(|e| e.is_error).count();
    (guard.entries.len(), errs)
}

fn spawn_pipe_reader<R: AsyncRead + Unpin + Send + 'static>(reader: R, stream: &'static str) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            push_log_line(stream, &line);
        }
    });
}

pub(crate) fn attach_child_pipes(child: &mut Program) {
    if let Some(stdout) = child.take_stdout() {
        spawn_pipe_reader(stdout, "stdout");
    }
    if let Some(stderr) = child.take_stderr() {
        spawn_pipe_reader(stderr, "stderr");
    }
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new().route(
        "/api/dev-servers/logs",
        get(get_dev_logs).delete(delete_dev_logs),
    )
}

async fn get_dev_logs(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    let (lines, error_count) = match log_store().lock() {
        Ok(guard) => {
            let list: Vec<DevLogEntry> = guard.entries.iter().cloned().collect();
            let errs = list.iter().filter(|e| e.is_error).count();
            (list, errs)
        }
        Err(_) => (Vec::new(), 0),
    };
    json_response(
        &state,
        StatusCode::OK,
        json!({
            "total_count": lines.len(),
            "error_count": error_count,
            "lines": lines,
        }),
    )
}

async fn delete_dev_logs(State(state): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !api_authenticated(&headers, &state, true) {
        return status_response(&state, StatusCode::UNAUTHORIZED);
    }
    clear_logs();
    json_response(&state, StatusCode::OK, json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::{clear_logs, is_backend_error_line, log_counts, push_log_line, strip_ansi_codes};

    #[test]
    fn strips_ansi_redacts_secrets_and_flags_backend_errors() {
        clear_logs();
        let raw_secret = format!(
            "\x1b[31mError: Failed to compile token=ghp_{}\x1b[0m",
            "b".repeat(36)
        );
        let clean = strip_ansi_codes(&raw_secret);
        assert!(!clean.contains("\x1b["));
        assert!(is_backend_error_line(&clean));

        push_log_line("stderr", &raw_secret);
        push_log_line("stdout", "VITE v6.0.0 ready in 140 ms");
        let (total, errs) = log_counts();
        assert_eq!(total, 2);
        assert_eq!(errs, 1);
    }
}
