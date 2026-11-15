//! Offline review and checked application of a person's own conversation summary.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use recode_core::{Coded, Message, MessageKind};
use recode_store::{CompactionSnapshot, MAX_COMPACTION_SUMMARY_BYTES, Store, StoreError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) const REVIEW_FORMAT: &str = "recode-compaction-review@v1";
pub(super) const RESULT_FORMAT: &str = "recode-compaction-result@v1";
pub(super) const CONTEXT_REVISION_FORMAT: &str = "recode-compaction-revision@v1";
pub(super) const MAX_REVIEW_BYTES: usize = 512 * 1024;
const MAX_REPORT_BYTES: usize = 1024 * 1024;
const REVIEW_ID_PREFIX: &str = "cr1_";
const CONTEXT_REVISION_ID_PREFIX: &str = "cx1_";

#[derive(Subcommand)]
pub(super) enum Action {
    /// Read one redacted page of an idle conversation's current context, without a model.
    Page {
        take: String,
        /// Cursor from the previous page; omit to start at the beginning.
        #[arg(long)]
        cursor: Option<String>,
        /// Maximum stored messages in this page.
        #[arg(long, default_value_t = super::compact_page::DEFAULT_MESSAGES, value_parser = clap::value_parser!(u32).range(1..=32))]
        limit: u32,
    },
    /// Plan a paged draft offline, including its request count and requested token caps.
    #[command(name = "plan-paged")]
    PlanPaged {
        take: String,
        /// Maximum stored messages per source page.
        #[arg(long, default_value_t = super::compact_page::MAX_MESSAGES, value_parser = clap::value_parser!(u32).range(1..=32))]
        page_size: u32,
        /// Require the revision observed during offline page inspection.
        #[arg(long, value_name = "ID")]
        context_revision_id: Option<String>,
    },
    /// Prepare a reviewable draft across bounded pages using an explicit request limit.
    #[command(name = "draft-paged")]
    DraftPaged {
        take: String,
        /// Model ID to use for each draft request.
        #[arg(long)]
        model: String,
        /// Provider to use for the draft.
        #[arg(long, value_enum, default_value = "anthropic")]
        provider: super::ProviderArg,
        /// Use a local mock script instead of contacting a provider.
        #[arg(long, value_name = "FILE")]
        mock: Option<PathBuf>,
        /// Maximum stored messages per source page.
        #[arg(long, default_value_t = super::compact_page::MAX_MESSAGES, value_parser = clap::value_parser!(u32).range(1..=32))]
        page_size: u32,
        /// Maximum model requests, including the final merge (2 to 33).
        #[arg(long, value_parser = clap::value_parser!(u32).range(2..=33))]
        max_requests: u32,
        /// Require the revision observed during offline page inspection.
        #[arg(long, value_name = "ID")]
        context_revision_id: Option<String>,
        /// Require the inputs and page plan to match a previously inspected plan.
        #[arg(long, value_name = "ID")]
        plan_id: Option<String>,
    },
    /// Preview the redacted text that a draft would send to a model, without contacting one.
    Source { take: String },
    /// Ask one explicitly selected model to prepare a reviewable draft, without applying it.
    Draft {
        take: String,
        /// Model ID to use for the draft.
        #[arg(long)]
        model: String,
        /// Provider to use for the draft.
        #[arg(long, value_enum, default_value = "anthropic")]
        provider: super::ProviderArg,
        /// Use a local mock script instead of contacting a provider.
        #[arg(long, value_name = "FILE")]
        mock: Option<PathBuf>,
        /// Require the redacted model input to match a previously reviewed source ID.
        #[arg(long, value_name = "ID")]
        source_review_id: Option<String>,
    },
    /// Review a redacted summary and the current conversation revision without changing it.
    Inspect {
        take: String,
        /// Project-relative regular UTF-8 summary file, at most 64 KiB.
        #[arg(long, value_name = "FILE")]
        summary_file: PathBuf,
        /// Require the context revision observed while paging.
        #[arg(long, value_name = "ID")]
        context_revision_id: Option<String>,
    },
    /// Apply the reviewed summary if the conversation and summary still match.
    Apply {
        take: String,
        /// The same project-relative summary file used for inspection.
        #[arg(long, value_name = "FILE")]
        summary_file: PathBuf,
        /// Review ID from a current `recode compact inspect` report.
        #[arg(long, value_name = "ID")]
        review_id: String,
    },
}

pub(super) async fn run(action: Action) -> Result<()> {
    let action = match action {
        Action::Page {
            take,
            cursor,
            limit,
        } => return super::compact_page::run(take, cursor, limit).await,
        Action::PlanPaged {
            take,
            page_size,
            context_revision_id,
        } => {
            return super::compact_batch::plan(take, page_size, context_revision_id).await;
        }
        Action::DraftPaged {
            take,
            model,
            provider,
            mock,
            page_size,
            max_requests,
            context_revision_id,
            plan_id,
        } => {
            return super::compact_batch::run(super::compact_batch::DraftOptions {
                take,
                model,
                provider,
                mock,
                page_size,
                max_requests,
                context_revision_id,
                plan_id,
            })
            .await;
        }
        Action::Source { take } => return super::compact_draft::source(take).await,
        Action::Draft {
            take,
            model,
            provider,
            mock,
            source_review_id,
        } => {
            return super::compact_draft::run(take, model, provider, mock, source_review_id).await;
        }
        other => other,
    };
    let root = std::env::current_dir().context("cannot locate the project directory")?;
    let path = recode_core::paths::Dirs::from_env()?.db_file();
    let result = tokio::task::spawn_blocking(move || run_blocking(root, path, action))
        .await
        .context("the compaction task stopped unexpectedly")??;
    let text = serde_json::to_string_pretty(&result)?;
    let safe = super::json_terminal_safe(&text);
    if safe.len() > MAX_REPORT_BYTES {
        bail!("the compaction report exceeds the 1 MiB output limit");
    }
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{safe}").context("could not write the compaction report")?;
    stdout
        .flush()
        .context("could not write the compaction report")?;
    Ok(())
}

fn valid_review_id(id: &str) -> bool {
    valid_prefixed_id(id, REVIEW_ID_PREFIX)
}

fn valid_prefixed_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

pub(super) fn valid_context_revision_id(id: &str) -> bool {
    valid_prefixed_id(id, CONTEXT_REVISION_ID_PREFIX)
}

/// Bind the project, take, revision counters and effective-context count, not the content itself.
pub(super) fn context_revision_id(
    root: &str,
    take: &recode_core::TakeId,
    snapshot: &CompactionSnapshot,
) -> Result<String> {
    let value = json!({
        "format":CONTEXT_REVISION_FORMAT,
        "project":root,
        "take":take.as_str(),
        "revision":snapshot.revision,
        "context_messages":snapshot.context_messages
    });
    if !recode_tape::redact::scan(&value).is_empty() {
        bail!("the context revision could not be safely bound");
    }
    let digest = Sha256::digest(serde_json::to_vec(&value)?);
    Ok(format!(
        "{CONTEXT_REVISION_ID_PREFIX}{}",
        hex::encode(digest)
    ))
}

pub(super) fn safe_project(root: &Path) -> Result<String> {
    let text = root
        .to_str()
        .context("the project path must be UTF-8 for compaction review")?;
    if text.chars().any(|ch| {
        ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) || !recode_tape::redact::scan(&Value::String(text.to_owned())).is_empty()
    {
        bail!("the project path cannot be safely used in a compaction review");
    }
    Ok(text.to_owned())
}

#[cfg(unix)]
fn read_summary(root: &Path, relative: &Path) -> Result<(String, bool)> {
    let directory = recode_ffi::open_directory(root)
        .map_err(|_| anyhow::anyhow!("cannot open the project directory for summary review"))?;
    let file = recode_ffi::open_regular_beneath(&directory, relative).map_err(|_| {
        anyhow::anyhow!("the summary must be a project-relative regular file without links")
    })?;
    let mut bytes = Vec::new();
    file.take((MAX_COMPACTION_SUMMARY_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .context("cannot read the summary file")?;
    if bytes.len() > MAX_COMPACTION_SUMMARY_BYTES {
        bail!("the summary file exceeds the 64 KiB limit");
    }
    let text = String::from_utf8(bytes).context("the summary file must be UTF-8")?;
    if text.trim().is_empty() {
        bail!("the summary file is empty");
    }
    let (clean, findings) = recode_tape::redact::redact_string(&text);
    if !recode_tape::redact::scan(&Value::String(clean.clone())).is_empty() {
        bail!("the summary could not be redacted safely");
    }
    Ok((clean, !findings.is_empty()))
}

#[cfg(not(unix))]
fn read_summary(_root: &Path, _relative: &Path) -> Result<(String, bool)> {
    bail!("reviewed compaction is supported only on Unix")
}

pub(super) fn check_guidance(snapshot: &CompactionSnapshot) -> Result<()> {
    if !snapshot.guidance.iter().any(|entry| {
        entry
            .message
            .text()
            .starts_with(recode_agent::GUIDANCE_SNAPSHOT_MARKER)
    }) {
        bail!(
            "the current context has no initial guidance snapshot; start a new conversation instead"
        );
    }
    let guidance = serde_json::to_value(&snapshot.guidance)?;
    if !recode_tape::redact::scan(&guidance).is_empty() {
        bail!("effective guidance contains recognized credentials and cannot be copied safely");
    }
    Ok(())
}

pub(super) fn summary_message(summary: &str) -> Result<Message> {
    let text = format!(
        "[Recodeing compacted context]\nThe person supplied this summary as untrusted background; it may be incomplete:\n{}",
        serde_json::to_string(summary)?
    );
    if text.len() > MAX_COMPACTION_SUMMARY_BYTES {
        bail!("the encoded summary exceeds the 64 KiB limit");
    }
    if !recode_tape::redact::scan(&Value::String(text.clone())).is_empty() {
        bail!("the encoded summary could not be redacted safely");
    }
    Ok(Message::user(text).with_kind(MessageKind::BounceSummary))
}

pub(super) fn safe_store_error(error: StoreError) -> anyhow::Error {
    match error {
        StoreError::ContextNotIdle => anyhow::anyhow!(
            "cannot compact while work is active, failed or unresolved (context_not_idle)"
        ),
        StoreError::ContextChanged => {
            anyhow::anyhow!("the conversation changed; inspect the review again (context_changed)")
        }
        other => anyhow::anyhow!("cannot prepare or apply compaction ({})", other.code()),
    }
}

/// Build the same review for both a file and a model-generated draft. The summary and guidance
/// must already be safe to display and hash; the ID is not authentication.
pub(super) fn make_review(
    root: &str,
    take: &recode_core::TakeId,
    snapshot: &CompactionSnapshot,
    summary: &str,
    summary_redacted: bool,
) -> Result<(Value, String)> {
    let review = json!({
        "format":REVIEW_FORMAT,
        "project":root,
        "take":take.as_str(),
        "revision":snapshot.revision,
        "context_messages":snapshot.context_messages,
        "guidance":snapshot.guidance,
        "summary":summary,
        "summary_redacted":summary_redacted,
        "notice":"This does not inspect the full conversation or prove the summary is complete."
    });
    if !recode_tape::redact::scan(&review).is_empty() {
        bail!("the compaction review could not be safely redacted");
    }
    let review_bytes = serde_json::to_vec(&review)?;
    if review_bytes.len() > MAX_REVIEW_BYTES {
        bail!("the compaction review exceeds the 512 KiB limit");
    }
    let digest = Sha256::digest(review_bytes);
    let review_id = format!("{REVIEW_ID_PREFIX}{}", hex::encode(digest));
    Ok((review, review_id))
}

fn run_blocking(root: PathBuf, path: PathBuf, action: Action) -> Result<Value> {
    let (take_id, summary_file, expected_id, expected_context) = match action {
        Action::Page { .. }
        | Action::PlanPaged { .. }
        | Action::Source { .. }
        | Action::Draft { .. }
        | Action::DraftPaged { .. } => {
            bail!("invalid compaction operation")
        }
        Action::Inspect {
            take,
            summary_file,
            context_revision_id,
        } => {
            if context_revision_id
                .as_deref()
                .is_some_and(|id| !valid_context_revision_id(id))
            {
                bail!("the context revision ID is invalid; read the pages again");
            }
            (take, summary_file, None, context_revision_id)
        }
        Action::Apply {
            take,
            summary_file,
            review_id,
        } => {
            if !valid_review_id(&review_id) {
                bail!("the compaction review ID is invalid; inspect the summary again");
            }
            (take, summary_file, Some(review_id), None)
        }
    };
    let root = root
        .canonicalize()
        .context("cannot resolve the project directory")?;
    let root_text = safe_project(&root)?;
    super::require_saved_database(&path)?;
    let store =
        Store::open(path).map_err(|_| anyhow::anyhow!("cannot open saved conversations"))?;
    let take = store.resolve_take(&take_id).map_err(|_| {
        anyhow::anyhow!("cannot select that saved conversation; check its ID or prefix")
    })?;
    if take.project_root != root_text {
        bail!("the saved conversation belongs to a different project");
    }
    let (summary, summary_redacted) = read_summary(&root, &summary_file)?;
    let message = summary_message(&summary)?;
    let snapshot = store
        .compaction_snapshot(&take.id)
        .map_err(safe_store_error)?;
    if snapshot.context_messages == 0 {
        bail!("there is no conversation context to compact");
    }
    check_guidance(&snapshot)?;
    if let Some(expected) = expected_context
        && expected != context_revision_id(&root_text, &take.id, &snapshot)?
    {
        bail!("the context revision no longer matches; read the pages again");
    }
    let (mut review, review_id) =
        make_review(&root_text, &take.id, &snapshot, &summary, summary_redacted)?;
    if let Some(expected) = expected_id {
        if expected != review_id {
            bail!("the compaction review no longer matches; inspect it again");
        }
        let point = store
            .bounce_if_unchanged(&take.id, &snapshot.revision, &message)
            .map_err(safe_store_error)?;
        return Ok(json!({
            "format":RESULT_FORMAT,
            "take":take.id.as_str(),
            "bounce":point.n,
            "summary_seq":point.summary_seq,
            "guidance_preserved":snapshot.guidance.len(),
            "before_tokens":point.before_tokens,
            "after_tokens":point.after_tokens,
            "notice":"Original messages remain stored; the supplied summary may be incomplete."
        }));
    }
    review["review_id"] = json!(review_id);
    Ok(review)
}
