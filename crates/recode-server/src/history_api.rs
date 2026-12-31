//! `GET /api/takes`: the past chats that History lists. Without a question it is the newest ones of the
//! open folder. `q` looks for what was said in them, and `everywhere=true` takes all folders.
//!
//! Words are looked for in the saved chats themselves, so every chat can be found. A pattern goes
//! through the memory files, where long outputs are cut.

#[cfg(test)]
mod tests;

use crate::memory_api::{MemoryUnwritten, resolve_mem_dir, write_to_memory};
use crate::project_fs::project_matches_canonical;
use crate::session::chats;
use crate::store_api::{TakeSummary, take_to_summary};
use crate::{Shared, api_authenticated, json_response, status_response};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use recode_store::{MAX_QUERY_TERMS, ReelQuery, Store, StoreError, Take, Term};
use recode_tape::memory::{MemoryPattern, PatternError, memory_file};
use recode_tape::redact::{redact_strict, redact_string};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const MOST_LISTED: usize = 50;
/// A pattern reads one chat after the other, the newest first, and leaves out what is older than these.
const MOST_READ: usize = 500;
/// How much of a text is looked at for a list, which shows far less of it.
const START_BYTES: usize = 4 * 1024;

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Asked {
    #[serde(default)]
    q: String,
    #[serde(default)]
    everywhere: bool,
}

/// A chat, and the place in it where something was found.
struct Found {
    take: Take,
    excerpt: Option<String>,
}

enum NotSearched {
    /// What stands between the slashes is not a pattern.
    Pattern(String),
    Saved(StoreError),
    Memory(String),
}

impl From<StoreError> for NotSearched {
    fn from(error: StoreError) -> Self {
        Self::Saved(error)
    }
}

impl From<PatternError> for NotSearched {
    fn from(error: PatternError) -> Self {
        match error {
            PatternError::Invalid(why) => Self::Pattern(why),
            PatternError::Failed(_) | PatternError::Unread { .. } => {
                Self::Memory(error.to_string())
            }
        }
    }
}

impl From<MemoryUnwritten> for NotSearched {
    fn from(error: MemoryUnwritten) -> Self {
        Self::Memory(error.to_string())
    }
}

pub(crate) async fn list_takes(
    State(state): State<Arc<Shared>>,
    Query(asked): Query<Asked>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let saved = state.config.db_path.clone().filter(|path| path.exists());
    let Some(db_path) = saved else {
        return json_response(&state, StatusCode::OK, json!({ "takes": [] }));
    };
    let project = state.current_project();
    let memory = resolve_mem_dir(&state);
    let listed = tokio::task::spawn_blocking(move || -> Result<Vec<TakeSummary>, NotSearched> {
        let store = Store::open(&db_path)?;
        let open = std::fs::canonicalize(&project).unwrap_or(project);
        let folder = (!asked.everywhere).then_some(open.as_path());
        let found = find(&store, memory.as_deref(), folder, asked.q.trim())?;
        let mut paths = HashMap::new();
        let mut summary = |Found { take, excerpt }: Found| {
            let is_here =
                project_matches_canonical(&take.project_root, &take.cwd, &open, &mut paths);
            let mut summary = take_to_summary(&store, &take);
            summary.excerpt = excerpt;
            summary.folder = (!is_here).then(|| take.project_root.clone());
            summary
        };
        Ok(found.into_iter().map(&mut summary).collect())
    })
    .await;

    let unread = |why: &str| {
        let message = format!("Your saved chats could not be read: {why}");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "store_unavailable", "message": message }),
        )
    };
    let (code, body) = match listed {
        Ok(Ok(mut takes)) => {
            let mut open = chats::saved_ones(&state).await;
            for take in &mut takes {
                take.open = open.remove(&take.id);
            }
            (StatusCode::OK, json!({ "takes": takes }))
        }
        Ok(Err(NotSearched::Pattern(why))) => (
            StatusCode::BAD_REQUEST,
            json!({ "error": "bad_pattern", "message": format!("This is not a pattern: {why}") }),
        ),
        Ok(Err(NotSearched::Memory(why))) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "memory_unavailable", "message": format!("The chats could not be searched: {why}") }),
        ),
        Ok(Err(NotSearched::Saved(why))) => unread(&why.to_string()),
        Err(why) => unread(&why.to_string()),
    };
    json_response(&state, code, body)
}

/// The chats of `folder`, or of all, in which `asked` was said, the newest first.
fn find(
    store: &Store,
    memory: Option<&Path>,
    folder: Option<&Path>,
    asked: &str,
) -> Result<Vec<Found>, NotSearched> {
    let mut paths = HashMap::new();
    let is_wanted = |take: &Take| {
        folder.is_none_or(|folder| {
            project_matches_canonical(&take.project_root, &take.cwd, folder, &mut paths)
        })
    };
    let excerpt = None;
    if asked.is_empty() {
        let takes = store.saved_conversations(MOST_LISTED, is_wanted)?;
        return Ok(takes
            .into_iter()
            .map(|take| Found {
                take,
                excerpt: excerpt.clone(),
            })
            .collect());
    }
    if let Some(pattern) = pattern_in(asked) {
        let pattern = MemoryPattern::new(pattern)?;
        let takes = store.saved_conversations(MOST_READ, is_wanted)?;
        return with_pattern(store, memory, takes, &pattern);
    }
    let terms = terms_in(asked);
    // Without a word every chat would match.
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let query = ReelQuery {
        terms,
        ..ReelQuery::default()
    };
    // The best matches, and then the newest of them first, like the list without a question.
    let mut found = store.reel_where(&query, MOST_LISTED, is_wanted)?;
    found.sort_by_key(|entry| std::cmp::Reverse(entry.take.updated_ms));
    let with_excerpt = found.into_iter().map(|entry| Found {
        excerpt: entry.snippet.map(|snippet| redact_strict(&snippet.text)),
        take: entry.take,
    });
    Ok(with_excerpt.collect())
}

/// The start of `text` for a list that stands open on a screen, without anything that has the shape of a secret.
pub(crate) fn start_for_a_list(text: &str) -> String {
    let clean = redact_string(text.trim_start()).0;
    redact_strict(&clean[..clean.floor_char_boundary(START_BYTES)])
}

fn pattern_in(asked: &str) -> Option<&str> {
    let pattern = asked.strip_prefix('/')?.strip_suffix('/')?;
    (!pattern.is_empty()).then_some(pattern)
}

/// The words of `asked`, and what stands in quotes as it is. A word may go on: `limit` finds `limiter`.
fn terms_in(asked: &str) -> Vec<Term> {
    let says_something = |text: &&str| text.chars().any(char::is_alphanumeric);
    let mut terms = Vec::new();
    for (at, part) in asked.split('"').enumerate() {
        if at % 2 == 1 {
            terms.extend(
                Some(part)
                    .filter(says_something)
                    .map(|text| Term::Phrase(text.into())),
            );
            continue;
        }
        let words = part.split_whitespace().filter(says_something);
        terms.extend(words.map(|word| Term::Word {
            text: word.into(),
            prefix: true,
        }));
    }
    terms.truncate(MAX_QUERY_TERMS);
    terms
}

/// A chat is written to memory when an answer ends. One that has no file yet gets it now.
fn with_pattern(
    store: &Store,
    memory: Option<&Path>,
    takes: Vec<Take>,
    pattern: &MemoryPattern,
) -> Result<Vec<Found>, NotSearched> {
    let no_folder = || NotSearched::Memory("there is no folder for them".into());
    let memory = memory.ok_or_else(no_folder)?;
    let mut found = Vec::new();
    for take in takes {
        let began = if take.created_ms > 0 {
            take.created_ms
        } else {
            take.updated_ms
        };
        let file = memory_file(memory, &take.project_root, take.id.as_str(), began);
        if !file.exists() && !write_to_memory(store, memory, &take)? {
            continue;
        }
        if let Some(excerpt) = pattern.first_in(&file)? {
            found.push(Found {
                take,
                excerpt: Some(excerpt),
            });
            if found.len() == MOST_LISTED {
                break;
            }
        }
    }
    Ok(found)
}
