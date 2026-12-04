//! Why an agent process stopped. Its error output is copied to the dashboard's own line by line,
//! so the log reads as before, and its last `Error: ` line is kept to show on the page: the Mac
//! app has no terminal to check.

use futures_util::StreamExt;
use recode_tape::redact::redact_string;
use std::time::Duration;
use tokio::{process::ChildStderr, task::JoinHandle};
use tokio_util::codec::{FramedRead, LinesCodec};

/// Longest error output line read, in bytes. A longer one is reported in the log, not copied.
const MAX_LINE_BYTES: usize = 64 * 1024;
/// Longest reason shown on the page, in characters. The whole line stays in the log.
const MAX_REASON_CHARS: usize = 400;
/// How long to wait for the agent's last error line once its output has ended.
const REASON_WAIT: Duration = Duration::from_millis(500);
/// What the page says when the agent left no reason.
const NO_REASON: &str = "The agent ended without a result. Check the launching terminal and inspect the project before retrying.";

/// Copies `stderr` to the dashboard's error output until it closes, and returns the agent's last
/// `Error: ` line, shortened and with secrets redacted.
pub(crate) fn relay(stderr: ChildStderr) -> JoinHandle<Option<String>> {
    tokio::spawn(async move {
        let mut lines = FramedRead::new(stderr, LinesCodec::new_with_max_length(MAX_LINE_BYTES));
        let mut reason = None;
        while let Some(line) = lines.next().await {
            match line {
                Ok(line) => {
                    eprintln!("{line}");
                    if let Some(found) = reason_in(&line) {
                        reason = Some(found);
                    }
                }
                Err(error) => eprintln!("[agent error output line not copied: {error}]"),
            }
        }
        reason
    })
}

/// What the page says when the agent ended without a result. Waits briefly for the agent's
/// reason, since its error output can close just after its normal output.
pub(crate) async fn ended_without_result(stderr: Option<JoinHandle<Option<String>>>) -> String {
    let reason = match stderr {
        Some(task) => tokio::time::timeout(REASON_WAIT, task)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten(),
        None => None,
    };
    match reason {
        Some(reason) => format!("The agent stopped: {reason}"),
        None => NO_REASON.to_owned(),
    }
}

/// The reason in an `Error: ` line, with secrets redacted and shortened for the page.
fn reason_in(line: &str) -> Option<String> {
    let reason = line.strip_prefix("Error: ")?.trim();
    if reason.is_empty() {
        return None;
    }
    let (clean, _) = redact_string(reason);
    Some(match clean.char_indices().nth(MAX_REASON_CHARS) {
        Some((end, _)) => format!("{}…", &clean[..end]),
        None => clean,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use tokio::process::Command;

    async fn reason_from(script: &str) -> String {
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let task = relay(child.stderr.take().unwrap());
        child.wait().await.unwrap();
        ended_without_result(Some(task)).await
    }

    #[tokio::test]
    async fn shows_the_agents_last_error_line() {
        let message = reason_from(
            "echo 'starting' >&2; echo 'Error: first' >&2; \
             echo 'Error: the last turn did not finish safely; start a new conversation' >&2; \
             echo 'Caused by: detail' >&2",
        )
        .await;
        assert_eq!(
            message,
            "The agent stopped: the last turn did not finish safely; start a new conversation"
        );
    }

    #[tokio::test]
    async fn falls_back_when_the_agent_gave_no_reason() {
        assert_eq!(reason_from("echo 'no error here' >&2").await, NO_REASON);
        assert_eq!(ended_without_result(None).await, NO_REASON);
    }

    #[test]
    fn redacts_secrets_and_shortens_long_reasons() {
        let secret = reason_in("Error: rejected key sk-abcdefghijklmnopqrstuvwxyz123456").unwrap();
        assert!(!secret.contains("abcdefghijklmnopqrstuvwxyz123456"));
        let long = reason_in(&format!("Error: {}", "é".repeat(MAX_REASON_CHARS + 50))).unwrap();
        assert_eq!(long.chars().count(), MAX_REASON_CHARS + 1);
        assert!(long.ends_with('…'));
        assert_eq!(reason_in("Error:   "), None);
        assert_eq!(reason_in("warning: not an error"), None);
    }
}
