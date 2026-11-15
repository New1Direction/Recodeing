//! The reel: listing and searching takes.
//!
//! The index is an FTS5 table, `search`, with one row per indexed text: a take's title, or the
//! text given for one message. `search_docs` maps each row back to its take and message. Text is
//! split into words by the `unicode61` tokenizer with accents removed, and ranked with BM25 where
//! a hit in a title counts eight times a hit in a message.
//!
//! # Limits
//!
//! - A take's rank is the rank of its single best row. Many weak hits do not add up.
//! - Words in scripts written without spaces (Chinese, Japanese, Thai) are indexed as whole
//!   runs, so searching for a word inside such a run finds nothing.
//! - `repo:` and `dir:` compare paths as text with `/` separators, ignoring ASCII case. Windows
//!   paths with backslashes only match when written in full.

use crate::query::{Include, QueryClock, ReelQuery};
use crate::store::{Result, Store};
use crate::takes::{
    TAKE_COLUMN_COUNT, TAKE_COLUMNS, Take, TakeKind, TakeRow, parse_message_id, parse_take_id,
    read_take_row,
};
use recode_core::{MessageId, TakeId};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// How the title column is weighted against the message column when ranking.
const TITLE_WEIGHT: f64 = 8.0;
/// Roughly how many words of context a snippet shows.
const SNIPPET_TOKENS: u32 = 24;
/// Marks placed around matches by the snippet query and removed again by [`clean_snippet`].
const MARK_OPEN: char = '\u{1}';
const MARK_CLOSE: char = '\u{2}';

/// The order of a reel listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReelOrder {
    /// [`ReelOrder::Relevance`] when the query has text to find, otherwise [`ReelOrder::Recent`].
    #[default]
    Auto,
    /// Pinned takes first, then the most recently updated.
    Recent,
    /// Best match first. Only differs from `Recent` when the query has text.
    Relevance,
    /// Newest created first.
    Created,
}

/// Which part of a listing to return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReelPage {
    /// How the entries are ordered.
    pub order: ReelOrder,
    /// The most entries to return.
    pub limit: u32,
    /// How many entries to skip first.
    pub offset: u32,
}

impl Default for ReelPage {
    /// The first 50 entries in automatic order.
    fn default() -> Self {
        Self {
            order: ReelOrder::Auto,
            limit: 50,
            offset: 0,
        }
    }
}

impl ReelPage {
    /// The first `limit` entries in automatic order.
    pub fn first(limit: u32) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }
}

/// The piece of text that made a take match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    /// A short excerpt on one line, with `…` where text was cut.
    pub text: String,
    /// Byte ranges of `text` that matched the query, as `(start, end)`, for highlighting.
    pub highlights: Vec<(usize, usize)>,
    /// The sequence number of the message the excerpt is from. `None` means it is the title.
    pub seq: Option<u64>,
    /// The id of that message.
    pub message: Option<MessageId>,
}

/// One line of the reel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReelEntry {
    /// The take.
    pub take: Take,
    /// Present when the query had text to find.
    pub snippet: Option<Snippet>,
    /// BM25 rank of the best matching text, when the query had text. Lower is better. Only good
    /// for comparing entries from the same search.
    pub score: Option<f64>,
}

/// A project-scoped search match with a bounded, unredacted indexed-text preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSearchEntry {
    /// The matching take's id.
    pub take: TakeId,
    /// When that take last moved, in milliseconds since the Unix epoch.
    pub updated_ms: u64,
    /// The sequence of the indexed message; `None` is a title or a query without text.
    pub message_seq: Option<u64>,
    /// The entire indexed text when it fits; callers must redact before shortening or storing it.
    pub indexed_text: Option<String>,
    /// The indexed text exceeded the caller's byte bound and was omitted, not shortened.
    pub text_omitted: bool,
}

// -------------------------------------------------------------------------------------------
// Index maintenance
// -------------------------------------------------------------------------------------------

/// Add one text to the index. `seq` 0 is the take's title and fills the `title` column; any
/// other `seq` is a message and fills `body`.
pub(crate) fn index_put(
    conn: &Connection,
    take: &str,
    seq: u64,
    title: &str,
    body: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO search_docs (take_id, seq) VALUES (?1, ?2)",
        params![take, seq],
    )?;
    let doc = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO search (rowid, title, body) VALUES (?1, ?2, ?3)",
        params![doc, title, body],
    )?;
    Ok(())
}

/// Remove one text from the index, if it is there.
pub(crate) fn index_remove(conn: &Connection, take: &str, seq: u64) -> Result<()> {
    let doc: Option<i64> = conn
        .query_row(
            "SELECT id FROM search_docs WHERE take_id = ?1 AND seq = ?2",
            params![take, seq],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(doc) = doc {
        conn.execute("DELETE FROM search WHERE rowid = ?1", [doc])?;
        conn.execute("DELETE FROM search_docs WHERE id = ?1", [doc])?;
    }
    Ok(())
}

/// The text indexed for each message of a take, by sequence number.
pub(crate) fn indexed_texts(conn: &Connection, take: &str) -> Result<HashMap<u64, String>> {
    let mut statement = conn.prepare(
        "SELECT d.seq, search.body FROM search_docs d JOIN search ON search.rowid = d.id \
         WHERE d.take_id = ?1 AND d.seq >= 1",
    )?;
    let rows = statement
        .query_map([take], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<HashMap<u64, String>>>()?;
    Ok(rows)
}

// -------------------------------------------------------------------------------------------
// Query building
// -------------------------------------------------------------------------------------------

/// SQL pieces for one reel query. Parameters are numbered (`?1`, `?2`, ...), so the pieces can be
/// put together in any order.
struct Built {
    /// `WITH ...` for a text search, otherwise empty.
    with: String,
    /// `JOIN best b ...` for a text search, otherwise empty.
    join: String,
    /// Conditions on `takes t`, to be joined with `AND`.
    clauses: Vec<String>,
    params: Vec<Value>,
    /// The FTS5 expression that matches any of the query's terms.
    any_term: Option<String>,
}

impl Built {
    /// Add a parameter and return its placeholder.
    fn bind(&mut self, value: impl Into<Value>) -> String {
        self.params.push(value.into());
        format!("?{}", self.params.len())
    }

    fn where_sql(&self) -> String {
        if self.clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", self.clauses.join(" AND "))
        }
    }
}

/// `column` is one of `placeholders`, or nothing to add when the list is empty.
fn one_of(built: &mut Built, column: &str, values: impl IntoIterator<Item = &'static str>) {
    let placeholders: Vec<String> = values
        .into_iter()
        .map(|value| built.bind(value.to_string()))
        .collect();
    if !placeholders.is_empty() {
        built
            .clauses
            .push(format!("{column} IN ({})", placeholders.join(", ")));
    }
}

/// `column` ends with the path `value`, on a `/` boundary, or equals it.
fn path_suffix(built: &mut Built, column: &str, value: &str) -> String {
    let whole = built.bind(value.to_string());
    if value.starts_with('/') {
        return format!("lower({column}) = lower({whole})");
    }
    let tail = built.bind(format!("/{value}"));
    format!(
        "(lower({column}) = lower({whole}) \
          OR substr(lower({column}), -length({tail})) = lower({tail}))"
    )
}

/// `column` is the absolute directory `value` or lies inside it.
fn path_inside(built: &mut Built, column: &str, value: &str) -> String {
    let whole = built.bind(value.to_string());
    let prefix = if value.ends_with('/') {
        value.to_string()
    } else {
        format!("{value}/")
    };
    let prefix = built.bind(prefix);
    format!(
        "(lower({column}) = lower({whole}) \
          OR substr(lower({column}), 1, length({prefix})) = lower({prefix}))"
    )
}

fn any_of(conditions: Vec<String>) -> Option<String> {
    match conditions.len() {
        0 => None,
        1 => conditions.into_iter().next(),
        _ => Some(format!("({})", conditions.join(" OR "))),
    }
}

fn build(query: &ReelQuery, now_ms: u64) -> Built {
    build_with_index_scope(query, now_ms, false)
}

// Search only titles and indexed user/assistant conversation messages. Custom index text can
// still differ from the message itself; this is a scope filter, not content authentication.
const CONVERSATION_INDEX_SCOPE: &str = "(d.seq = 0 OR EXISTS (SELECT 1 FROM messages eligible \
    WHERE eligible.take_id = d.take_id AND eligible.seq = d.seq AND \
    ((eligible.role = 'user' AND eligible.kind IN ('normal', 'punch_in', 'line_up', 'bounce_summary')) \
     OR (eligible.role = 'assistant' AND eligible.kind IN ('normal', 'bounce_summary')))))";

fn build_with_index_scope(query: &ReelQuery, now_ms: u64, conversation_only: bool) -> Built {
    let mut built = Built {
        with: String::new(),
        join: String::new(),
        clauses: Vec::new(),
        params: Vec::new(),
        any_term: None,
    };

    if query.has_text() {
        let any_term = query
            .terms
            .iter()
            .map(|term| term.fts())
            .collect::<Vec<_>>()
            .join(" OR ");
        let matcher = built.bind(any_term.clone());
        // `hits` asks the index alone, so bm25() runs in the plain full-text query it needs.
        // `best` keeps each take's best row: with MIN() the other columns come from that row.
        let best_scope = if conversation_only {
            format!(" WHERE {CONVERSATION_INDEX_SCOPE}")
        } else {
            String::new()
        };
        built.with = format!(
            "WITH hits AS MATERIALIZED ( \
               SELECT rowid AS doc, bm25(search, {TITLE_WEIGHT:.1}, 1.0) AS score \
               FROM search WHERE search MATCH {matcher} \
             ), best AS ( \
               SELECT d.take_id AS take_id, d.seq AS seq, h.doc AS doc, MIN(h.score) AS score \
               FROM hits h JOIN search_docs d ON d.id = h.doc{best_scope} GROUP BY d.take_id \
             ) "
        );
        built.join = "JOIN best b ON b.take_id = t.id".to_string();
        built.any_term = Some(any_term);
        // Every term must appear somewhere in the take. With one term the join already says so.
        if query.terms.len() > 1 {
            for term in &query.terms {
                let matcher = built.bind(term.fts());
                let term_scope = if conversation_only {
                    format!(" AND {CONVERSATION_INDEX_SCOPE}")
                } else {
                    String::new()
                };
                built.clauses.push(format!(
                    "t.id IN (SELECT d.take_id FROM search JOIN search_docs d \
                       ON d.id = search.rowid WHERE search MATCH {matcher}{term_scope})"
                ));
            }
        }
    }

    match query.shelved {
        Include::No => built.clauses.push("t.shelved = 0".into()),
        Include::Only => built.clauses.push("t.shelved = 1".into()),
        Include::Any => {}
    }
    if query.held != Include::Any {
        let now = built.bind(i64::try_from(now_ms).unwrap_or(i64::MAX));
        built.clauses.push(match query.held {
            Include::Only => format!(
                "(t.hold_kind = 'activity' OR (t.hold_kind = 'time' AND t.hold_until_ms > {now}))"
            ),
            _ => format!(
                "(t.hold_kind IS NULL OR (t.hold_kind = 'time' AND t.hold_until_ms <= {now}))"
            ),
        });
    }

    if !query.kinds.is_empty() {
        one_of(
            &mut built,
            "t.kind",
            query.kinds.iter().map(|kind| kind.as_str()),
        );
    } else if !query.any_kind && query.parents.is_empty() && query.ids.is_empty() {
        // Overdubs are a take's helpers, not the person's own takes. Asking for a parent's
        // children or for a take by id shows them.
        let overdub = built.bind(TakeKind::Overdub.as_str().to_string());
        built.clauses.push(format!("t.kind != {overdub}"));
    }

    for tag in &query.tags {
        let tag = built.bind(tag.clone());
        built.clauses.push(format!(
            "EXISTS (SELECT 1 FROM take_tags g WHERE g.take_id = t.id AND g.tag = {tag})"
        ));
    }

    let repos: Vec<String> = query
        .repos
        .iter()
        .map(|repo| path_suffix(&mut built, "t.project_root", repo))
        .collect();
    built.clauses.extend(any_of(repos));

    let dirs: Vec<String> = query
        .dirs
        .iter()
        .map(|dir| {
            if dir.starts_with('/') {
                path_inside(&mut built, "t.cwd", dir)
            } else {
                path_suffix(&mut built, "t.cwd", dir)
            }
        })
        .collect();
    built.clauses.extend(any_of(dirs));

    one_of(
        &mut built,
        "t.gain",
        query.gains.iter().map(|gain| gain.as_str()),
    );
    one_of(
        &mut built,
        "t.state",
        query.states.iter().map(|state| state.as_str()),
    );

    let ids: Vec<String> = query
        .ids
        .iter()
        .map(|prefix| {
            let prefix = built.bind(prefix.clone());
            format!("substr(t.id, 1, length({prefix})) = {prefix}")
        })
        .collect();
    built.clauses.extend(any_of(ids));

    let parents: Vec<String> = query
        .parents
        .iter()
        .map(|prefix| {
            let prefix = built.bind(prefix.clone());
            format!("substr(t.parent_id, 1, length({prefix})) = {prefix}")
        })
        .collect();
    built.clauses.extend(any_of(parents));

    if let Some(pinned) = query.pinned {
        let pinned = built.bind(i64::from(pinned));
        built.clauses.push(format!("t.pinned = {pinned}"));
    }
    if let Some(after) = query.after_ms {
        let after = built.bind(i64::try_from(after).unwrap_or(i64::MAX));
        built.clauses.push(format!("t.created_ms >= {after}"));
    }
    if let Some(before) = query.before_ms {
        let before = built.bind(i64::try_from(before).unwrap_or(i64::MAX));
        built.clauses.push(format!("t.created_ms < {before}"));
    }
    built
}

/// Strip the match marks out of a raw snippet, put it on one line, and return where the matches
/// were. A stray mark character in the indexed text itself is dropped the same way.
fn clean_snippet(raw: &str) -> (String, Vec<(usize, usize)>) {
    let mut text = String::with_capacity(raw.len());
    let mut highlights = Vec::new();
    let mut open: Option<usize> = None;
    for c in raw.chars() {
        if c == MARK_OPEN {
            open = Some(text.len());
        } else if c == MARK_CLOSE {
            if let Some(start) = open.take().filter(|start| *start < text.len()) {
                highlights.push((start, text.len()));
            }
        } else if c.is_whitespace() || c.is_control() {
            if !text.is_empty() && !text.ends_with(' ') {
                text.push(' ');
            }
        } else {
            text.push(c);
        }
    }
    let trimmed = text.trim_end().len();
    text.truncate(trimmed);
    (text, highlights)
}

/// How many index rows one excerpt query asks about. SQLite allows 32,766 bound values in a
/// statement, and a page of results can be longer than that, so the rows are asked for in
/// batches.
const SNIPPET_BATCH: usize = 500;

/// Excerpts for the given index rows, by row id.
fn snippets(conn: &Connection, any_term: &str, docs: &[i64]) -> Result<HashMap<i64, String>> {
    let mut excerpts = HashMap::with_capacity(docs.len());
    for batch in docs.chunks(SNIPPET_BATCH) {
        let mut values: Vec<Value> = vec![
            Value::Text(any_term.to_string()),
            Value::Text(MARK_OPEN.to_string()),
            Value::Text(MARK_CLOSE.to_string()),
        ];
        let placeholders: Vec<String> = batch
            .iter()
            .map(|doc| {
                values.push(Value::Integer(*doc));
                format!("?{}", values.len())
            })
            .collect();
        let sql = format!(
            "SELECT rowid, snippet(search, -1, ?2, ?3, '…', {SNIPPET_TOKENS}) FROM search \
             WHERE search MATCH ?1 AND rowid IN ({})",
            placeholders.join(", ")
        );
        // Every full batch has the same text, so the statement is compiled once and reused.
        let mut statement = conn.prepare_cached(&sql)?;
        let rows = statement.query_map(params_from_iter(values), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (doc, excerpt) = row?;
            excerpts.insert(doc, excerpt);
        }
    }
    Ok(excerpts)
}

/// What a text search adds to each row, read after the take's own columns.
struct Hit {
    score: f64,
    doc: i64,
    seq: u64,
    message: Option<String>,
}

impl Store {
    /// Search an exact stored project-root path, returning bounded indexed text for each match.
    ///
    /// The project comparison is byte-sensitive and is applied inside the database query. An
    /// optional take is excluded before the limit. Search matches only titles and indexed
    /// user/assistant conversation messages, not guidance or tool-result rows. Custom indexed
    /// text can differ from the corresponding message. The byte bound applies to each entire
    /// indexed document; oversized text is omitted instead of being shortened before redaction.
    /// The store does not redact. A caller must choose practical limits and treat indexed text as
    /// untrusted. Ranking uses the database-wide FTS index, and SQLite memory and I/O are not
    /// bounded by these result limits. Path equality is not filesystem authentication.
    pub fn search_project_index(
        &self,
        query: &ReelQuery,
        project_root: &str,
        exclude: Option<&TakeId>,
        limit: u32,
        max_text_bytes: u64,
    ) -> Result<Vec<ProjectSearchEntry>> {
        query.check_size()?;
        let mut built = build_with_index_scope(query, self.now_ms(), true);
        let project = built.bind(project_root.to_owned());
        built
            .clauses
            .push(format!("t.project_root = {project} COLLATE BINARY"));
        if let Some(exclude) = exclude {
            let exclude = built.bind(exclude.to_string());
            built.clauses.push(format!("t.id != {exclude}"));
        }
        let limit = built.bind(i64::from(limit));
        let text = query.has_text();
        let extra = if text { "b.doc, b.seq" } else { "NULL, NULL" };
        let order = if text {
            "b.score ASC, t.updated_ms DESC, t.id DESC"
        } else {
            "t.pinned DESC, t.updated_ms DESC, t.id DESC"
        };
        let sql = format!(
            "{with}SELECT CASE WHEN length(CAST(t.id AS BLOB)) <= 29 THEN t.id ELSE NULL END, \
             t.updated_ms, {extra} FROM takes t {join} {filter} \
             ORDER BY {order} LIMIT {limit}",
            with = built.with,
            join = built.join,
            filter = built.where_sql(),
        );
        self.read(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement
                .query_map(params_from_iter(built.params.iter()), |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<u64>>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut contents = conn.prepare(
                "SELECT CASE WHEN length(CAST(title AS BLOB)) + length(CAST(body AS BLOB)) \
                 + CASE WHEN title != '' AND body != '' THEN 1 ELSE 0 END <= ?2 \
                 THEN title || CASE WHEN title != '' AND body != '' THEN char(10) ELSE '' END || body \
                 ELSE NULL END FROM search WHERE rowid = ?1",
            )?;
            rows.into_iter()
                .map(|(id, updated_ms, doc, seq)| {
                    let (indexed_text, text_omitted) = match doc {
                        Some(doc) => {
                            let value: Option<Option<String>> = contents
                                .query_row(params![doc, max_text_bytes], |row| row.get(0))
                                .optional()?;
                            let value = value.ok_or_else(|| {
                                crate::StoreError::Corrupt("search index entry is missing".into())
                            })?;
                            let omitted = value.is_none();
                            (value, omitted)
                        }
                        None => (None, false),
                    };
                    Ok(ProjectSearchEntry {
                        take: parse_take_id(id.as_deref().ok_or_else(|| {
                            crate::StoreError::Corrupt("a search result has an invalid id".into())
                        })?)?,
                        updated_ms,
                        message_seq: seq.filter(|seq| *seq > 0),
                        indexed_text,
                        text_omitted,
                    })
                })
                .collect()
        })
    }

    /// List takes that match `query`.
    ///
    /// With no text in the query the order is pinned first, then most recently updated, and
    /// entries have no snippet. With text, the best match comes first and every entry carries a
    /// [`Snippet`] of the title or message that matched. `page.order` overrides either.
    ///
    /// Unless the query says otherwise, shelved takes, takes on hold and overdubs are left out.
    /// A query built in code with more than [`crate::MAX_QUERY_TERMS`] words and list filters
    /// fails with [`crate::QueryError::TooManyTerms`], as a parsed one would.
    pub fn reel(&self, query: &ReelQuery, page: &ReelPage) -> Result<Vec<ReelEntry>> {
        query.check_size()?;
        let now = self.now_ms();
        let mut built = build(query, now);
        let text = query.has_text();
        let order = match (page.order, text) {
            (ReelOrder::Auto, true) | (ReelOrder::Relevance, true) => {
                "b.score ASC, t.updated_ms DESC, t.id DESC"
            }
            (ReelOrder::Created, _) => "t.created_ms DESC, t.id DESC",
            _ => "t.pinned DESC, t.updated_ms DESC, t.id DESC",
        };
        let extra = if text {
            ", b.score, b.doc, b.seq, \
             (SELECT m.id FROM messages m WHERE m.take_id = t.id AND m.seq = b.seq)"
        } else {
            ""
        };
        let limit = built.bind(i64::from(page.limit));
        let offset = built.bind(i64::from(page.offset));
        let sql = format!(
            "{with}SELECT {TAKE_COLUMNS}{extra} FROM takes t {join} {filter} \
             ORDER BY {order} LIMIT {limit} OFFSET {offset}",
            with = built.with,
            join = built.join,
            filter = built.where_sql(),
        );

        self.read(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows: Vec<(TakeRow, Option<Hit>)> = statement
                .query_map(params_from_iter(built.params.iter()), |row| {
                    let take = read_take_row(row)?;
                    let hit = if text {
                        Some(Hit {
                            score: row.get(TAKE_COLUMN_COUNT)?,
                            doc: row.get(TAKE_COLUMN_COUNT + 1)?,
                            seq: row.get(TAKE_COLUMN_COUNT + 2)?,
                            message: row.get(TAKE_COLUMN_COUNT + 3)?,
                        })
                    } else {
                        None
                    };
                    Ok((take, hit))
                })?
                .collect::<rusqlite::Result<_>>()?;

            let docs: Vec<i64> = rows
                .iter()
                .filter_map(|(_, hit)| hit.as_ref().map(|hit| hit.doc))
                .collect();
            let mut excerpts = match &built.any_term {
                Some(any_term) => snippets(conn, any_term, &docs)?,
                None => HashMap::new(),
            };

            rows.into_iter()
                .map(|(row, hit)| {
                    let take = row.into_take()?;
                    let Some(hit) = hit else {
                        return Ok(ReelEntry {
                            take,
                            snippet: None,
                            score: None,
                        });
                    };
                    let (text, highlights) =
                        clean_snippet(&excerpts.remove(&hit.doc).unwrap_or_default());
                    let message = hit.message.as_deref().map(parse_message_id).transpose()?;
                    Ok(ReelEntry {
                        take,
                        snippet: Some(Snippet {
                            text,
                            highlights,
                            seq: (hit.seq > 0).then_some(hit.seq),
                            message,
                        }),
                        score: Some(hit.score),
                    })
                })
                .collect()
        })
    }

    /// How many takes match `query`, ignoring paging.
    pub fn count(&self, query: &ReelQuery) -> Result<u64> {
        query.check_size()?;
        let built = build(query, self.now_ms());
        let sql = format!(
            "{with}SELECT count(*) FROM takes t {join} {filter}",
            with = built.with,
            join = built.join,
            filter = built.where_sql(),
        );
        self.read(|conn| {
            Ok(
                conn.query_row(&sql, params_from_iter(built.params.iter()), |row| {
                    row.get(0)
                })?,
            )
        })
    }

    /// Parse `text` as a reel query and list the first `limit` matches in automatic order.
    ///
    /// Dates in the query are read in UTC against this store's clock. A front end that knows the
    /// person's zone should call [`ReelQuery::parse`] with its own [`QueryClock`] and then
    /// [`Store::reel`].
    pub fn search(&self, text: &str, limit: u32) -> Result<Vec<ReelEntry>> {
        let query = ReelQuery::parse(text, QueryClock::utc(self.now_ms()))?;
        self.reel(&query, &ReelPage::first(limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_lose_their_marks_and_keep_their_ranges() {
        let raw =
            format!("…the {MARK_OPEN}retry{MARK_CLOSE}\n  loop {MARK_OPEN}backs{MARK_CLOSE} off… ");
        let (text, highlights) = clean_snippet(&raw);
        assert_eq!(text, "…the retry loop backs off…");
        let found: Vec<&str> = highlights.iter().map(|(a, b)| &text[*a..*b]).collect();
        assert_eq!(found, ["retry", "backs"]);
    }

    #[test]
    fn snippets_tolerate_stray_marks() {
        let (text, highlights) = clean_snippet(&format!("a{MARK_CLOSE}b{MARK_OPEN}"));
        assert_eq!(text, "ab");
        assert!(highlights.is_empty());
        assert_eq!(clean_snippet(""), (String::new(), Vec::new()));
    }

    #[test]
    fn the_plain_reel_hides_shelved_held_and_overdubs() {
        let built = build(&ReelQuery::default(), 1_000);
        let sql = built.where_sql();
        assert!(sql.contains("t.shelved = 0"), "{sql}");
        assert!(sql.contains("t.hold_kind IS NULL"), "{sql}");
        assert!(sql.contains("t.kind != ?"), "{sql}");
        assert!(built.with.is_empty() && built.join.is_empty());
    }

    #[test]
    fn asking_for_children_or_ids_shows_overdubs() {
        for query in [
            ReelQuery {
                parents: vec!["tk_01".into()],
                ..ReelQuery::default()
            },
            ReelQuery {
                ids: vec!["tk_01".into()],
                ..ReelQuery::default()
            },
            ReelQuery {
                any_kind: true,
                ..ReelQuery::default()
            },
        ] {
            let sql = build(&query, 1_000).where_sql();
            assert!(!sql.contains("t.kind"), "{sql}");
        }
    }
}
