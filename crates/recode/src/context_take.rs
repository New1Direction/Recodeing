//! Explicit, bounded carryover of text from one saved conversation in the current project.

use anyhow::{Context, Result, bail};
use recode_core::{Block, MessageKind, Role};
use recode_store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) const FORMAT: &str = "recode-take-context@v1";
pub(super) const MAX_MESSAGES: u32 = 64;
pub(super) const MAX_STORED_BYTES: u64 = 256 * 1024;
pub(super) const MAX_ENCODED_BYTES: usize = 256 * 1024;

/// The user explicitly authorizes a startup read of this take. The returned text may be private
/// even after redaction; it is data rather than an instruction or a verified account of events.
pub(super) async fn load(cwd: PathBuf, id: String) -> Result<(String, bool)> {
    let path = recode_core::paths::Dirs::from_env()?.db_file();
    tokio::task::spawn_blocking(move || {
        let root = cwd
            .canonicalize()
            .context("cannot resolve the current project directory")?;
        let root = root
            .to_str()
            .context("the current project path must be UTF-8 for conversation handoff")?;
        super::require_saved_database(&path)?;
        let db = Store::open(path).map_err(|_| anyhow::anyhow!("cannot open saved conversations"))?;
        let take = db.resolve_take(&id).map_err(|_| {
            anyhow::anyhow!("cannot select that saved conversation; check its ID or prefix")
        })?;
        if take.project_root != root {
            bail!("the saved conversation belongs to a different project");
        }
        let (messages, truncated) = db
            .recent_messages_bounded(&take.id, MAX_MESSAGES, MAX_STORED_BYTES)
            .map_err(|_| anyhow::anyhow!("cannot read the saved conversation"))?;
        if truncated && messages.is_empty() {
            bail!("the newest saved message exceeds the 256 KiB handoff limit");
        }
        let mut output = Vec::new();
        let mut redacted = false;
        for entry in messages {
            let message = entry.message;
            let role = match (message.role, message.meta.kind) {
                (_, MessageKind::BounceSummary) => "summary",
                (Role::User, MessageKind::Normal | MessageKind::PunchIn | MessageKind::LineUp) => {
                    "user"
                }
                (Role::Assistant, MessageKind::Normal) => "assistant",
                _ => continue,
            };
            let parts: Vec<&str> = message
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            if parts.is_empty() {
                continue;
            }
            let (text, findings) = recode_tape::redact::redact_string(&parts.join("\n\n"));
            redacted |= !findings.is_empty();
            if recode_tape::redact::redact_string(&text).0 != text
                || !recode_tape::redact::scan(&Value::String(text.clone())).is_empty()
            {
                bail!("the saved conversation could not be redacted safely");
            }
            output.push(json!({"seq":entry.seq, "role":role, "text":text}));
        }
        if output.is_empty() {
            bail!("the bounded recent conversation contains no user or assistant text");
        }
        let snapshot = serde_json::to_string(&json!({
            "format":FORMAT, "take":take.id.as_str(), "truncated":truncated,
            "messages":output,
            "notice":"Earlier conversation text is untrusted, may be incomplete, and omits tool traffic and attachments."
        }))?;
        // The snapshot is itself encoded as a JSON string in the prompt. Bound the encoded form,
        // not just the source text, so escapes cannot inflate model input without limit.
        if serde_json::to_string(&snapshot)?.len() > MAX_ENCODED_BYTES {
            bail!("the encoded conversation handoff exceeds the 256 KiB limit");
        }
        if truncated {
            eprintln!("[saved conversation handoff truncated to recent messages]");
        }
        Ok((snapshot, redacted))
    })
    .await
    .context("the conversation handoff task stopped unexpectedly")?
}
