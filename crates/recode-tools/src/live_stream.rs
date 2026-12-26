//! Redacted real-time stdout/stderr tail ring-buffer for running foreground shell commands.
//!
//! Writes owner-private JSON snapshots to `<Dirs::data>/live-tool-stream/<project-hash>.json`
//! (or `RECODE_LIVE_STREAM_DIR`) so the native macOS/web Chat UI can stream live command output
//! while preserving full single-line and multi-line PEM credential redaction.

use crate::command::EnvSecrets;
use recode_core::CancellationToken;
use recode_ffi::{NativeError, ProcessOptions, ProcessResult};
use recode_tape::redact::redact_string;
use serde::Serialize;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_RETAINED_LINES: usize = 80;
const MAX_PARTIAL_LINE_BYTES: usize = 8 * 1024;
const MAX_DISPLAY_LINE_CHARS: usize = 400;
const FLUSH_INTERVAL: Duration = Duration::from_millis(85);

#[derive(Clone, Debug, Serialize)]
pub struct LiveStreamLine {
    pub seq: u64,
    pub stream: &'static str,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveStreamSnapshot {
    pub run_seq: u64,
    pub command: String,
    pub running: bool,
    pub started_ms: u64,
    pub updated_ms: u64,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub total_lines: u64,
    pub lines: Vec<LiveStreamLine>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn project_stream_hash(project_root: &Path) -> String {
    let canonical = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn resolve_stream_file(project_root: &Path) -> Option<PathBuf> {
    let base = if let Some(custom) = std::env::var_os("RECODE_LIVE_STREAM_DIR") {
        PathBuf::from(custom)
    } else {
        recode_core::paths::Dirs::from_env()
            .ok()
            .map(|d| d.data.join("live-tool-stream"))?
    };
    Some(base.join(format!("{}.json", project_stream_hash(project_root))))
}

fn sanitize_terminal_line(raw: &str) -> String {
    // Strip basic ANSI CSI escape sequences and non-printable control chars.
    let mut out = String::with_capacity(raw.len().min(MAX_DISPLAY_LINE_CHARS));
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            i += 1;
            continue;
        }
        let rest = &raw[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        i += ch.len_utf8();
        if ch == '\t' {
            out.push_str("  ");
        } else if !ch.is_control() {
            out.push(ch);
        }
        if out.chars().count() >= MAX_DISPLAY_LINE_CHARS {
            out.push('…');
            break;
        }
    }
    redact_string(&out).0
}

struct StreamCollector {
    target_path: Option<PathBuf>,
    run_seq: u64,
    command: String,
    started_at: Instant,
    started_ms: u64,
    last_flush: Instant,
    next_line_seq: u64,
    lines: VecDeque<LiveStreamLine>,
    stdout_partial: Vec<u8>,
    stderr_partial: Vec<u8>,
    pem_hold_stdout: bool,
    pem_hold_stderr: bool,
    secrets: EnvSecrets,
}

impl StreamCollector {
    fn new(project_root: &Path, command: &str, secrets: EnvSecrets) -> Self {
        let collector = Self::with_target(resolve_stream_file(project_root), command);
        Self {
            secrets,
            ..collector
        }
    }

    fn with_target(target_path: Option<PathBuf>, command: &str) -> Self {
        let now = Instant::now();
        let started_ms = now_ms();
        let redacted_cmd = redact_string(command).0;
        let s = Self {
            target_path,
            run_seq: started_ms ^ u64::from(std::process::id()),
            command: redacted_cmd,
            started_at: now,
            started_ms,
            last_flush: now,
            next_line_seq: 1,
            lines: VecDeque::with_capacity(MAX_RETAINED_LINES),
            stdout_partial: Vec::new(),
            stderr_partial: Vec::new(),
            pem_hold_stdout: false,
            pem_hold_stderr: false,
            secrets: EnvSecrets::default(),
        };
        s.write_snapshot(true, None);
        s
    }

    fn ingest(&mut self, is_stderr: bool, chunk: &[u8]) {
        if self.target_path.is_none() || chunk.is_empty() {
            return;
        }
        let mut emitted = false;
        for &b in chunk {
            if b == b'\n' || b == b'\r' {
                let raw_bytes = if is_stderr {
                    std::mem::take(&mut self.stderr_partial)
                } else {
                    std::mem::take(&mut self.stdout_partial)
                };
                if !raw_bytes.is_empty() {
                    let line = String::from_utf8_lossy(&raw_bytes).into_owned();
                    self.push_complete_line(is_stderr, &line);
                    emitted = true;
                }
            } else {
                let buf = if is_stderr {
                    &mut self.stderr_partial
                } else {
                    &mut self.stdout_partial
                };
                if buf.len() < MAX_PARTIAL_LINE_BYTES {
                    buf.push(b);
                }
            }
        }
        if emitted && self.last_flush.elapsed() >= FLUSH_INTERVAL {
            self.write_snapshot(true, None);
            self.last_flush = Instant::now();
        }
    }

    fn push_complete_line(&mut self, is_stderr: bool, raw_line: &str) {
        let hold = if is_stderr {
            &mut self.pem_hold_stderr
        } else {
            &mut self.pem_hold_stdout
        };
        if raw_line.contains("-----BEGIN ") {
            *hold = true;
            self.append_line(is_stderr, "[REDACTED PEM BLOCK]");
            return;
        }
        if *hold {
            if raw_line.contains("-----END ") {
                *hold = false;
            }
            return;
        }
        // Before a long line is cut, which could leave a part of a value.
        let clean = sanitize_terminal_line(&self.secrets.hide(raw_line));
        if clean.trim().is_empty() {
            return;
        }
        self.append_line(is_stderr, &clean);
    }

    fn append_line(&mut self, is_stderr: bool, text: &str) {
        if self.lines.len() >= MAX_RETAINED_LINES {
            self.lines.pop_front();
        }
        let seq = self.next_line_seq;
        self.next_line_seq = self.next_line_seq.saturating_add(1);
        self.lines.push_back(LiveStreamLine {
            seq,
            stream: if is_stderr { "stderr" } else { "stdout" },
            text: text.to_owned(),
        });
    }

    fn finish(&mut self, exit_code: Option<i32>) {
        for is_stderr in [false, true] {
            let leftover = if is_stderr {
                std::mem::take(&mut self.stderr_partial)
            } else {
                std::mem::take(&mut self.stdout_partial)
            };
            if !leftover.is_empty() {
                let line = String::from_utf8_lossy(&leftover).into_owned();
                self.push_complete_line(is_stderr, &line);
            }
        }
        self.write_snapshot(false, exit_code);
    }

    fn write_snapshot(&self, running: bool, exit_code: Option<i32>) {
        let Some(ref path) = self.target_path else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        let snap = LiveStreamSnapshot {
            run_seq: self.run_seq,
            command: self.command.clone(),
            running,
            started_ms: self.started_ms,
            updated_ms: now_ms(),
            elapsed_ms: self.started_at.elapsed().as_millis() as u64,
            exit_code,
            total_lines: self.next_line_seq.saturating_sub(1),
            lines: self.lines.iter().cloned().collect(),
        };
        let Ok(payload) = serde_json::to_vec(&snap) else {
            return;
        };
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        if fs::write(&tmp, payload).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
            }
            let _ = fs::rename(&tmp, path);
        }
    }
}

pub(crate) fn run_with_live_stream(
    project_root: &Path,
    command: &str,
    process_options: &ProcessOptions,
    secrets: &EnvSecrets,
    cancel: Option<&CancellationToken>,
) -> Result<ProcessResult, NativeError> {
    let mut collector = StreamCollector::new(project_root, command, secrets.clone());
    let cancel_fn = cancel.map(|tok| move || tok.is_cancelled());
    let cancel_ref = cancel_fn.as_ref().map(|f| f as &dyn Fn() -> bool);
    let res = recode_ffi::run_streaming(process_options, cancel_ref, &mut |is_stderr, bytes| {
        collector.ingest(is_stderr, bytes);
    });
    match &res {
        Ok(r) => collector.finish(r.exit_code),
        Err(_) => collector.finish(None),
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn live_stream_captures_process_output_and_redacts_secrets_and_pem_blocks() {
        let tmp = tempfile::tempdir().unwrap();
        let out_file = tmp.path().join("stream.json");
        let fake_secret = format!("sk-ant-api03-{}", "B".repeat(48));
        let script = format!(
            "printf 'step 1 ok\\nTOKEN={fake_secret}\\n-----BEGIN RSA PRIVATE KEY-----\\nMIIBOgIBAAJBAL\\n-----END RSA PRIVATE KEY-----\\ndone\\n'"
        );
        let opts = ProcessOptions {
            argv: vec![
                OsString::from("/bin/sh"),
                OsString::from("-c"),
                OsString::from(&script),
            ],
            env: Vec::new(),
            cwd: tmp.path().to_path_buf(),
            timeout_ms: 5_000,
        };
        let mut collector = StreamCollector::with_target(Some(out_file.clone()), "test-script");
        let res = recode_ffi::run_streaming(&opts, None, &mut |is_stderr, bytes| {
            collector.ingest(is_stderr, bytes);
        })
        .unwrap();
        collector.finish(res.exit_code);

        let saved = fs::read_to_string(&out_file).unwrap();
        assert!(!saved.contains(&fake_secret), "secret leaked: {saved}");
        assert!(
            !saved.contains("MIIBOgIBAAJBAL"),
            "PEM body leaked: {saved}"
        );
        assert!(saved.contains("[REDACTED PEM BLOCK]"));
        assert!(saved.contains("step 1 ok"));
        assert!(saved.contains("done"));
    }
}
