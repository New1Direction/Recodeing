//! The saved conversations on the command line: `--list-takes`, `--search-takes`, `--rename-take` and
//! `--export-take`. None of them contacts a model.

use crate::args::Args;
use crate::take_list;
use crate::terminal::terminal_safe;
use anyhow::{Context, Result, bail};
use recode_core::paths::Dirs;
use recode_core::{Block, Coded, MessageKind, Role};
use recode_store::Store;
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn require_saved_database(path: &Path) -> Result<()> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => bail!("the saved-conversation database is not a regular file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            bail!("no saved conversation database was found")
        }
        Err(_) => bail!("the saved-conversation database could not be inspected"),
    }
}

// Never echo an invalid or ambiguous identifier, which is user-provided text.
fn rename_error(error: recode_store::StoreError) -> anyhow::Error {
    let code = error.code();
    let description = match code {
        "no_such_take" => "no saved conversation matched that ID",
        "ambiguous_take" => "the ID matches multiple conversations; give more characters",
        _ => "the conversation title could not be updated",
    };
    anyhow::anyhow!("{description} ({code})")
}

// Query and database errors may contain untrusted text, so show only a fixed explanation and code.
fn search_error(error: recode_store::StoreError) -> anyhow::Error {
    let code = error.code();
    let description = match code {
        "query_unterminated_quote" => "a quoted phrase was not closed",
        "query_unknown_filter" => "the query contains an unknown filter",
        "query_empty_value" => "a filter needs a value",
        "query_bad_value" => "a filter has an invalid value",
        "query_bad_date" => "a date filter has an invalid value",
        "query_duplicate_filter" => "a single-value filter was given twice",
        "query_empty_term" => "a search term needs a letter or digit",
        "query_too_many_terms" => "the query has more than 64 terms and filters",
        _ => "the saved-conversation database could not be searched",
    };
    anyhow::anyhow!("{description} ({code})")
}

// This is a reading aid, not a restorable record. Render without shortening any text so the
// complete transcript can be redacted before it reaches the terminal or a redirected file.
fn conversation_transcript(take: &str, messages: &[recode_store::StoredMessage]) -> String {
    let mut out = format!(
        "# Conversation {take}\n\n> Text only; tool traffic, reasoning, guidance and attachments are omitted. This is not a restorable record.\n"
    );
    for entry in messages {
        let message = &entry.message;
        let speaker = match (message.role, message.meta.kind) {
            (_, MessageKind::BounceSummary) => "Conversation summary",
            (Role::User, MessageKind::Normal | MessageKind::PunchIn | MessageKind::LineUp) => "You",
            (Role::Assistant, MessageKind::Normal) => "Assistant",
            _ => continue,
        };
        let text: Vec<&str> = message
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if !text.is_empty() {
            out.push_str(&format!("\n## {}. {speaker}\n\n", entry.seq));
            out.push_str(&text.join("\n\n"));
            out.push('\n');
        }
    }
    out
}

pub(crate) async fn rename(args: &Args, take_id: &str) -> Result<()> {
    let title = args.title.as_deref().context("a title is required")?;
    if title.trim().is_empty() || title.len() > 256 || title.chars().any(char::is_control) {
        bail!("the title must be a nonblank single line of at most 256 UTF-8 bytes");
    }
    let (title, findings) = recode_tape::redact::redact_string(title.trim());
    if title.len() > 256 || recode_tape::redact::redact_string(&title).0 != title {
        bail!("the title could not be safely redacted within the size limit");
    }
    let path = Dirs::from_env()?.db_file();
    let take_id = take_id.to_owned();
    let updated = tokio::task::spawn_blocking(move || -> Result<_> {
        require_saved_database(&path)?;
        let store = Store::open(path).map_err(rename_error)?;
        let take = store.resolve_take(&take_id).map_err(rename_error)?;
        store.set_title(&take.id, &title).map_err(rename_error)?;
        Ok(take.id)
    })
    .await??;
    if !findings.is_empty() {
        eprintln!("[credential-like text was redacted from the title]");
    }
    println!("Updated the title of conversation {updated}.");
    Ok(())
}

pub(crate) async fn search(query: &str) -> Result<()> {
    if query.trim().is_empty() || query.len() > 8192 {
        bail!("the search query must not be blank and must be at most 8192 UTF-8 bytes");
    }
    let path = Dirs::from_env()?.db_file();
    let query = query.to_owned();
    let entries = tokio::task::spawn_blocking(move || -> Result<_> {
        require_saved_database(&path)?;
        let store = Store::open(path).map_err(search_error)?;
        store.search(&query, 50).map_err(search_error)
    })
    .await??;
    if entries.is_empty() {
        println!("No matching saved conversations.");
    } else {
        let capped = entries.len() == 50;
        take_list::print(entries.into_iter().map(|entry| entry.take))?;
        if capped {
            println!("Showing up to 50 matches; narrow the search for other results.");
        }
    }
    Ok(())
}

pub(crate) async fn list() -> Result<()> {
    let path = Dirs::from_env()?.db_file();
    tokio::task::spawn_blocking(move || take_list::print_newest(&path)).await?
}

pub(crate) async fn export(take_id: &str) -> Result<()> {
    let path = Dirs::from_env()?.db_file();
    let take_id = take_id.to_owned();
    let transcript = tokio::task::spawn_blocking(move || -> Result<String> {
        if !path.is_file() {
            bail!("no saved conversation database was found");
        }
        let store = Store::open(path)?;
        let take = store.resolve_take(&take_id)?;
        let messages = store.messages(&take.id)?;
        Ok(conversation_transcript(&take.id.to_string(), &messages))
    })
    .await??;
    let (redacted, _) = recode_tape::redact::redact_string(&transcript);
    if recode_tape::redact::redact_string(&redacted).0 != redacted {
        bail!("the transcript could not be redacted safely");
    }
    io::stdout()
        .lock()
        .write_all(terminal_safe(&redacted).as_bytes())?;
    Ok(())
}
