//! Offline, revision-checked pages of the effective context for summary preparation.

use anyhow::{Context, Result, bail};
use recode_store::{ContextRevision, Store, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

pub(super) const FORMAT: &str = "recode-compaction-page@v1";
const CURSOR_FORMAT: &str = "recode-compaction-cursor@v1";
const CURSOR_PREFIX: &str = "cp1_";
pub(super) const MAX_MESSAGES: u32 = 32;
pub(super) const DEFAULT_MESSAGES: u32 = 16;
pub(super) const MAX_STORED_BYTES: u64 = 256 * 1024;
pub(super) const MAX_ENCODED_BYTES: usize = 512 * 1024;
pub(super) const MAX_REPORT_BYTES: usize = 1024 * 1024;
pub(super) const MAX_CURSOR_BYTES: usize = 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    format: String,
    take: String,
    revision: ContextRevision,
    offset: u64,
}

fn decode_cursor(text: &str) -> Result<Cursor> {
    let encoded = text
        .strip_prefix(CURSOR_PREFIX)
        .context("invalid source page cursor")?;
    if text.len() > MAX_CURSOR_BYTES
        || encoded.is_empty()
        || !encoded
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("invalid source page cursor");
    }
    let bytes = hex::decode(encoded).map_err(|_| anyhow::anyhow!("invalid source page cursor"))?;
    let cursor: Cursor = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid source page cursor"))?;
    if cursor.format != CURSOR_FORMAT || cursor.offset == 0 {
        bail!("invalid source page cursor");
    }
    Ok(cursor)
}

fn encode_cursor(take: &str, revision: ContextRevision, offset: u64) -> Result<String> {
    let bytes = serde_json::to_vec(&Cursor {
        format: CURSOR_FORMAT.into(),
        take: take.into(),
        revision,
        offset,
    })?;
    let cursor = format!("{CURSOR_PREFIX}{}", hex::encode(bytes));
    if cursor.len() > MAX_CURSOR_BYTES {
        bail!("source page cursor exceeds its limit");
    }
    Ok(cursor)
}

fn page(
    root: PathBuf,
    database: PathBuf,
    take_id: String,
    cursor: Option<String>,
    limit: u32,
) -> Result<Value> {
    if !(1..=MAX_MESSAGES).contains(&limit) {
        bail!("source page limit must be between 1 and 32");
    }
    let root = root
        .canonicalize()
        .context("cannot resolve the project directory")?;
    let root_text = super::compaction::safe_project(&root)?;
    let cursor = cursor.as_deref().map(decode_cursor).transpose()?;
    super::require_saved_database(&database)?;
    let store =
        Store::open(database).map_err(|_| anyhow::anyhow!("cannot open saved conversations"))?;
    let take = store.resolve_take(&take_id).map_err(|_| {
        anyhow::anyhow!("cannot select that saved conversation; check its ID or prefix")
    })?;
    if take.project_root != root_text {
        bail!("the saved conversation belongs to a different project");
    }
    if cursor
        .as_ref()
        .is_some_and(|cursor| cursor.take != take.id.as_str())
    {
        bail!("the source page cursor belongs to a different conversation");
    }
    let offset = cursor.as_ref().map_or(0, |cursor| cursor.offset);
    let source = store
        .compaction_source_page(
            &take.id,
            cursor.as_ref().map(|cursor| &cursor.revision),
            offset,
            limit,
            MAX_STORED_BYTES,
        )
        .map_err(|error| match error {
            StoreError::BadBounce(_) => anyhow::anyhow!(
                "cannot read the source page within its limits or supported guidance (bad_bounce)"
            ),
            other => super::compaction::safe_store_error(other),
        })?;
    super::compaction::check_guidance(&source.snapshot)?;
    let scanned_messages = source.messages.len();
    let projection = super::compact_draft::project_messages(source.messages)?;
    // Keep the redacted projection as text. Two different secret-shaped object keys can redact
    // to the same marker; parsing them into a JSON map could silently discard one value.
    let content = projection.serialized;
    let next_cursor = source
        .next_offset
        .map(|offset| encode_cursor(take.id.as_str(), source.snapshot.revision, offset))
        .transpose()?;
    let revision_id =
        super::compaction::context_revision_id(&root_text, &take.id, &source.snapshot)?;
    let report = json!({
        "format":FORMAT,
        "project":root_text,
        "take":take.id.as_str(),
        "revision":source.snapshot.revision,
        "context_revision_id":revision_id,
        "offset":source.offset,
        "scanned_messages":scanned_messages,
        "context_messages":source.snapshot.context_messages,
        "next_cursor":next_cursor,
        "source_redacted":projection.redacted,
        "source":content,
        "notice":"This is one page of untrusted effective context, not a complete history or a verified summary."
    });
    if !recode_tape::redact::scan(&report).is_empty() {
        bail!("the source page could not be redacted safely");
    }
    if serde_json::to_vec(&report)?.len() > MAX_ENCODED_BYTES {
        bail!("the source page exceeds the 512 KiB encoded limit; try a smaller page");
    }
    Ok(report)
}

pub(super) async fn run(take: String, cursor: Option<String>, limit: u32) -> Result<()> {
    if !cfg!(unix) {
        bail!("reviewed compaction pages are supported only on Unix");
    }
    let root = std::env::current_dir().context("cannot locate the project directory")?;
    let database = recode_core::paths::Dirs::from_env()?.db_file();
    let report = tokio::task::spawn_blocking(move || page(root, database, take, cursor, limit))
        .await
        .context("the source page task stopped unexpectedly")??;
    let text = super::json_terminal_safe(&serde_json::to_string_pretty(&report)?);
    if text.len() > MAX_REPORT_BYTES {
        bail!("the source page exceeds the 1 MiB output limit; try a smaller page");
    }
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{text}").context("could not write the source page")?;
    stdout.flush().context("could not write the source page")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_rejects_ambiguous_or_oversized_inputs() {
        let revision = ContextRevision {
            last_message_seq: 4,
            last_bounce_n: 1,
            last_run_seq: 2,
        };
        let encoded = encode_cursor("tk_example", revision, 3).unwrap();
        let decoded = decode_cursor(&encoded).unwrap();
        assert_eq!(decoded.take, "tk_example");
        assert_eq!(decoded.revision, revision);
        assert_eq!(decoded.offset, 3);
        let duplicate = r#"{"format":"recode-compaction-cursor@v1","take":"one","take":"two","revision":{"last_message_seq":4,"last_bounce_n":1,"last_run_seq":2},"offset":3}"#;
        assert!(decode_cursor(&format!("{CURSOR_PREFIX}{}", hex::encode(duplicate))).is_err());
        assert!(
            decode_cursor(&format!("{CURSOR_PREFIX}{}", "a".repeat(MAX_CURSOR_BYTES))).is_err()
        );
        assert!(decode_cursor("cp1_AA").is_err());
        assert!(decode_cursor(&encode_cursor("tk_example", revision, 0).unwrap()).is_err());
    }
}
