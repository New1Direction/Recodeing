//! Keeps a rewind, an undo or a redo and a turn of the agent from writing the project's files at the same
//! time, and two of the first three from running at once. A revert, a hunk that is staged and the winner of
//! a bake-off wait here too. That is for this server. What keeps other programs away is in
//! [`recode_ext::turn_undo`].

use axum::extract::ws::{Message, WebSocket};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// How long a message or a revert waits for a rewind. A rewind takes a second or two in most projects.
const REWIND_WAIT: Duration = Duration::from_secs(20);

/// Why a line from the page did not reach the agent: the kind of notice, and what it says.
type Refused = (&'static str, &'static str);

/// Tell the page why `line` did not reach the agent.
pub(crate) async fn tell_refused(socket: &mut WebSocket, refused: Refused, line: &str) {
    let told = Message::Text(refused_event(refused, line).to_string().into());
    // A page that is gone is noticed by the next read.
    let _ = tokio::time::timeout(crate::SOCKET_TIMEOUT, socket.send(told)).await;
}

/// A message goes back with its text, for the page to put into the message box again.
fn refused_event((subtype, message): Refused, line: &str) -> Value {
    let line: Value = serde_json::from_str(line).unwrap_or_default();
    let text = match line["type"] == "user" {
        true => line["message"]["content"].as_str(),
        false => None,
    };
    json!({
        "type": "dashboard",
        "format": "recode-dashboard@v2",
        "subtype": subtype,
        "message": message,
        "refused": text,
    })
}

/// Held for as long as nobody else may change the files.
pub(crate) type Alone<'a> = (MutexGuard<'a, ()>, RwLockWriteGuard<'a, ()>);

#[derive(Default)]
pub(crate) struct FilesGate {
    /// Held by whoever changes files alone, and shared by messages while they are handed to the agent.
    files: RwLock<()>,
    /// Held by whoever saves a checkpoint or moves files.
    checkpoints: Mutex<()>,
}

impl FilesGate {
    /// Hold this while `line` is handed to the agent. A message, which starts a turn or steers one,
    /// waits for a rewind to end first. Other lines, such as stopping a turn, never wait.
    pub(crate) async fn message(
        &self,
        line: &str,
    ) -> Result<Option<RwLockReadGuard<'_, ()>>, Refused> {
        self.message_within(line, REWIND_WAIT).await
    }

    async fn message_within(
        &self,
        line: &str,
        wait: Duration,
    ) -> Result<Option<RwLockReadGuard<'_, ()>>, Refused> {
        let parsed = recode_line::parse_in_line(line, 1);
        if !matches!(parsed, Ok(Some(recode_line::InMessage::User { .. }))) {
            return Ok(None);
        }
        let entered = tokio::time::timeout(wait, self.files.read()).await;
        entered.map(Some).map_err(|_| {
            let message = "The project's files are being put back to a checkpoint. Your message was not \
                           sent and is back in the message box: send it when that is done.";
            ("input_rejected", message)
        })
    }

    /// Hold this while a checkpoint is saved.
    pub(super) async fn one_at_a_time(&self) -> MutexGuard<'_, ()> {
        self.checkpoints.lock().await
    }

    /// As [`one_at_a_time`](Self::one_at_a_time), for a commit: it reads the files and does not move them, and can
    /// wait minutes for a hook or for a signature. A message goes to the agent meanwhile. `None` when something else
    /// takes too long.
    pub(in crate::changes_api) async fn one_soon(&self) -> Option<MutexGuard<'_, ()>> {
        let one = tokio::time::timeout(REWIND_WAIT, self.one_at_a_time()).await;
        one.ok()
    }

    /// Hold this from before the look for a running turn until the last file is written.
    pub(crate) async fn alone(&self) -> Alone<'_> {
        let one = self.checkpoints.lock().await;
        (one, self.files.write().await)
    }

    /// As [`alone`](Self::alone), for a change that a person asked for while something else may be under
    /// way. `None` when that takes too long.
    pub(in crate::changes_api) async fn alone_soon(&self) -> Option<Alone<'_>> {
        self.alone_within(REWIND_WAIT).await
    }

    async fn alone_within(&self, wait: Duration) -> Option<Alone<'_>> {
        tokio::time::timeout(wait, self.alone()).await.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &str = r#"{"type":"user","delivery":"line_up","message":{"content":"do it"}}"#;
    const A_MOMENT: Duration = Duration::from_millis(50);

    #[tokio::test]
    async fn a_message_is_refused_when_a_rewind_takes_too_long() {
        let gate = FilesGate::default();
        let rewind = gate.alone().await;
        let refused = gate.message_within(MESSAGE, A_MOMENT).await.err();
        let refused = refused.expect("it does not reach the agent");
        let told = refused_event(refused, MESSAGE);
        assert_eq!(told["subtype"], "input_rejected");
        assert_eq!(told["refused"], "do it", "for the message box");
        let other = r#"{"type":"cut"}"#;
        assert!(gate.message_within(other, A_MOMENT).await.is_ok());
        drop(rewind);
        assert!(gate.message_within(MESSAGE, A_MOMENT).await.is_ok());
    }

    #[tokio::test]
    async fn a_message_is_sent_while_a_commit_waits_for_its_hooks() {
        let gate = FilesGate::default();
        let commit = gate.one_soon().await.expect("nothing else is under way");
        assert!(gate.message_within(MESSAGE, A_MOMENT).await.is_ok());
        assert!(gate.alone_within(A_MOMENT).await.is_none(), "no rewind");
        drop(commit);
        assert!(gate.alone_within(A_MOMENT).await.is_some());
    }

    #[tokio::test]
    async fn a_revert_does_not_wait_for_ever() {
        let gate = FilesGate::default();
        let rewind = gate.alone().await;
        assert!(gate.alone_within(A_MOMENT).await.is_none());
        drop(rewind);
        assert!(gate.alone_within(A_MOMENT).await.is_some());
    }

    #[test]
    fn only_a_message_comes_back() {
        let refused = ("input_rejected", "Not sent.");
        for line in [r#"{"type":"cut"}"#, r#"{"type":"answer","id":"1"}"#, "no"] {
            assert_eq!(refused_event(refused, line)["refused"], Value::Null);
        }
    }
}
