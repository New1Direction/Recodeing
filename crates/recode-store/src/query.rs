//! The reel query language.
//!
//! A query is words, quoted phrases and `name:value` filters separated by spaces. Parsing is pure:
//! it never touches the database, so a front end can check a query as the person types.
//!
//! | Written | Meaning |
//! | --- | --- |
//! | `retry` | A take whose title or indexed message text contains the word |
//! | `retr*` | The same, for any word starting with `retr` |
//! | `"exact phrase"` | Those words, next to each other, in that order |
//! | `tag:bug` (or `label:bug`) | Carries the tag. Repeat to require several |
//! | `repo:recodeing` | Project root ends with that path (whole components) |
//! | `dir:/abs/path` | Working directory is that directory or inside it |
//! | `dir:src/app` | Working directory ends with that path (whole components) |
//! | `gain:hot` | Gain. Repeat to accept several |
//! | `state:running` | `idle`, `running`, `waiting` or `error`. Repeat to accept several |
//! | `kind:alt` | `main`, `alt`, `splice`, `overdub`, `crosstalk`, or `any` |
//! | `id:01jab` | Take id starts with this (with or without `tk_`) |
//! | `parent:01jab` | Parent take id starts with this |
//! | `pinned:yes` | `yes` or `no` |
//! | `shelved:yes` (or `archived:`) | `yes` only shelved, `no` hide them (the default), `any` both |
//! | `held:yes` (or `snoozed:`) | `yes` only held, `no` hide them (the default), `any` both |
//! | `after:2026-11-01` | Created at or after that time |
//! | `before:7d` | Created before that time |
//!
//! Several words must all appear somewhere in the take; they need not share a message. A value
//! with spaces is quoted after the colon: `dir:"/Users/ada/my project"`.
//!
//! # Limits
//!
//! - No `OR`, no negation, no grouping.
//! - At most [`MAX_QUERY_TERMS`] words, phrases and list filters in one query.
//! - Any word of ASCII letters followed by a colon is read as a filter, so `http://x` and
//!   `std::fmt` must be quoted to be searched as text. This is on purpose: a mistyped filter is
//!   reported instead of quietly becoming a text search that finds nothing.
//! - `after:` and `before:` compare the take's creation time. Dates without a zone use the offset
//!   in [`QueryClock`]; this crate does not read the system time zone.
//! - Words are matched as whole tokens (or prefixes with `*`), ignoring case and accents. There is
//!   no stemming, and no substring search inside a word.

use crate::takes::{TakeKind, TakeState, normalize_tag};
use crate::time::parse_when;
use recode_core::{Coded, Gain};

/// What "now" and "local time" mean while a query is parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryClock {
    /// The current time, in milliseconds since the Unix epoch. Used by `7d`, `today` and the like.
    pub now_ms: u64,
    /// The person's zone, in seconds east of UTC. Used by dates written without a zone.
    pub utc_offset_seconds: i32,
}

impl QueryClock {
    /// A clock in UTC.
    pub fn utc(now_ms: u64) -> Self {
        Self {
            now_ms,
            utc_offset_seconds: 0,
        }
    }
}

/// One piece of text to look for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Term {
    /// A single word. With `prefix`, any word that starts with it.
    Word {
        /// The word as typed, without the trailing `*`.
        text: String,
        /// Match any word that starts with `text`.
        prefix: bool,
    },
    /// Words next to each other, in order.
    Phrase(String),
}

impl Term {
    /// The term as an FTS5 query string. The text is always quoted, so nothing a person types can
    /// be read as FTS5 syntax.
    pub(crate) fn fts(&self) -> String {
        let (text, prefix) = match self {
            Term::Word { text, prefix } => (text.as_str(), *prefix),
            Term::Phrase(text) => (text.as_str(), false),
        };
        let mut out = String::with_capacity(text.len() + 4);
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\"\""),
                // SQLite reads the query as a C string, so a NUL would end it in the middle of
                // the quotes and the search would fail as a syntax error. The tokenizer treats
                // NUL as a word break like any other punctuation; a space says the same thing.
                '\0' => out.push(' '),
                c => out.push(c),
            }
        }
        out.push('"');
        if prefix {
            out.push('*');
        }
        out
    }
}

/// How a yes-or-no property filters the reel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Include {
    /// Leave out takes that have the property. The default for shelved and held.
    #[default]
    No,
    /// Only takes that have the property.
    Only,
    /// Both.
    Any,
}

/// A parsed reel query. Every field is public, so a query can also be built in code.
/// [`ReelQuery::default`] is the plain reel: every take that is not shelved, not held and not an
/// overdub.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReelQuery {
    /// Text to find. Every term must appear somewhere in the take.
    pub terms: Vec<Term>,
    /// Tags the take must carry, all of them.
    pub tags: Vec<String>,
    /// Project root suffixes; any may match.
    pub repos: Vec<String>,
    /// Working directories; any may match.
    pub dirs: Vec<String>,
    /// Gains; any may match.
    pub gains: Vec<Gain>,
    /// States; any may match.
    pub states: Vec<TakeState>,
    /// Kinds; any may match. Empty means "everything except overdubs", unless `any_kind`,
    /// `parents` or `ids` is set.
    pub kinds: Vec<TakeKind>,
    /// `kind:any`: do not filter by kind at all.
    pub any_kind: bool,
    /// Take id prefixes, including `tk_`; any may match.
    pub ids: Vec<String>,
    /// Parent take id prefixes, including `tk_`; any may match.
    pub parents: Vec<String>,
    /// `Some(true)` only pinned takes, `Some(false)` only unpinned ones, `None` both.
    pub pinned: Option<bool>,
    /// Whether shelved takes are shown. They are hidden by default.
    pub shelved: Include,
    /// Whether takes on hold are shown. They are hidden by default.
    pub held: Include,
    /// Created at or after this time.
    pub after_ms: Option<u64>,
    /// Created before this time.
    pub before_ms: Option<u64>,
}

/// Why a reel query did not parse.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    /// A `"` was opened and the query ended before it was closed.
    #[error("a quote was opened and never closed")]
    UnterminatedQuote,
    /// A `name:` that is not one of the filters. Quote the text to search for it instead.
    #[error(
        "`{name}:` is not a filter. Filters are: {known}. To search for the text, put it in quotes",
        known = FILTER_NAMES
    )]
    UnknownFilter {
        /// The name as typed, in lowercase.
        name: String,
    },
    /// A filter with nothing after the colon.
    #[error("`{filter}:` needs a value")]
    EmptyValue {
        /// The filter's name.
        filter: String,
    },
    /// A value the filter does not accept.
    #[error("`{filter}:{value}` is not valid; expected {expected}")]
    BadValue {
        /// The filter's name.
        filter: String,
        /// The value as typed.
        value: String,
        /// What the filter accepts, in words.
        expected: String,
    },
    /// An `after:` or `before:` value that is not a time.
    #[error(
        "`{filter}:{value}` is not a time; use a date like 2026-11-10, a time like 2026-11-10T14:30, or 36h, 7d, 2w, today, yesterday"
    )]
    BadDate {
        /// `after` or `before`.
        filter: String,
        /// The value as typed.
        value: String,
    },
    /// A filter that takes one value was given more than once.
    #[error("`{filter}:` was given twice")]
    DuplicateFilter {
        /// The filter's name.
        filter: String,
    },
    /// A word or phrase with no letters or digits in it, so nothing to look up.
    #[error("`{text}` has no letters or digits to search for")]
    EmptyTerm {
        /// The term as typed.
        text: String,
    },
    /// More words and list filters than one query may hold.
    #[error(
        "the query has more than {limit} words and filters; put words that belong together in quotes, or leave some out"
    )]
    TooManyTerms {
        /// The most a query may hold: [`MAX_QUERY_TERMS`].
        limit: usize,
    },
}

impl Coded for QueryError {
    fn code(&self) -> &'static str {
        match self {
            QueryError::UnterminatedQuote => "query_unterminated_quote",
            QueryError::UnknownFilter { .. } => "query_unknown_filter",
            QueryError::EmptyValue { .. } => "query_empty_value",
            QueryError::BadValue { .. } => "query_bad_value",
            QueryError::BadDate { .. } => "query_bad_date",
            QueryError::DuplicateFilter { .. } => "query_duplicate_filter",
            QueryError::EmptyTerm { .. } => "query_empty_term",
            QueryError::TooManyTerms { .. } => "query_too_many_terms",
        }
    }
}

/// The most words, phrases and list filters (`tag:`, `repo:`, `dir:`, `id:`, `parent:`) one
/// query may hold, counted together. A quoted phrase counts once however long it is.
///
/// Each of them becomes a condition in one SQL statement, and SQLite refuses a statement whose
/// conditions nest more than 1000 deep. The limit keeps a pasted page of text a query error
/// instead of a database error, and it is far beyond what a search for takes needs.
pub const MAX_QUERY_TERMS: usize = 64;

const FILTER_NAMES: &str =
    "tag, repo, dir, gain, state, kind, id, parent, pinned, shelved, held, after, before";

/// One lexical piece of a query.
#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Phrase(String),
    Filter { name: String, value: String },
}

/// Split a query into tokens.
fn lex(text: &str) -> Result<Vec<Token>, QueryError> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;

    // Read a quoted string starting just after the opening quote. Returns the text and the index
    // just after the closing quote.
    let quoted = |from: usize| -> Result<(String, usize), QueryError> {
        match chars[from..].iter().position(|c| *c == '"') {
            Some(len) => Ok((chars[from..from + len].iter().collect(), from + len + 1)),
            None => Err(QueryError::UnterminatedQuote),
        }
    };

    while at < chars.len() {
        if chars[at].is_whitespace() {
            at += 1;
            continue;
        }
        if chars[at] == '"' {
            let (phrase, next) = quoted(at + 1)?;
            tokens.push(Token::Phrase(phrase));
            at = next;
            continue;
        }

        // A filter starts with ASCII letters or underscores, then a colon.
        let name_len = chars[at..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic() || **c == '_')
            .count();
        if name_len > 0 && chars.get(at + name_len) == Some(&':') {
            let name: String = chars[at..at + name_len]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            let value_at = at + name_len + 1;
            let (value, next) = if chars.get(value_at) == Some(&'"') {
                quoted(value_at + 1)?
            } else {
                let len = chars[value_at..]
                    .iter()
                    .take_while(|c| !c.is_whitespace())
                    .count();
                (
                    chars[value_at..value_at + len].iter().collect(),
                    value_at + len,
                )
            };
            tokens.push(Token::Filter { name, value });
            at = next;
            continue;
        }

        let len = chars[at..]
            .iter()
            .take_while(|c| !c.is_whitespace())
            .count();
        tokens.push(Token::Word(chars[at..at + len].iter().collect()));
        at += len;
    }
    Ok(tokens)
}

fn bad_value(filter: &str, value: &str, expected: &str) -> QueryError {
    QueryError::BadValue {
        filter: filter.to_string(),
        value: value.to_string(),
        expected: expected.to_string(),
    }
}

fn parse_yes_no(filter: &str, value: &str) -> Result<bool, QueryError> {
    match value.to_ascii_lowercase().as_str() {
        "yes" | "true" | "y" | "1" => Ok(true),
        "no" | "false" | "n" | "0" => Ok(false),
        _ => Err(bad_value(filter, value, "yes or no")),
    }
}

fn parse_include(filter: &str, value: &str) -> Result<Include, QueryError> {
    match value.to_ascii_lowercase().as_str() {
        "yes" | "true" | "y" | "1" | "only" => Ok(Include::Only),
        "no" | "false" | "n" | "0" => Ok(Include::No),
        "any" | "all" | "both" => Ok(Include::Any),
        _ => Err(bad_value(filter, value, "yes, no or any")),
    }
}

/// `tk_` plus the lowercase base32 characters given. Accepts the value with or without `tk_`.
fn parse_id_prefix(filter: &str, value: &str) -> Result<String, QueryError> {
    const CROCKFORD: &str = "0123456789abcdefghjkmnpqrstvwxyz";
    let prefix = recode_core::names::TAKE_PREFIX;
    let lower = value.to_ascii_lowercase();
    let body = lower.strip_prefix(prefix).unwrap_or(&lower);
    if body.is_empty() || body.len() > 26 || !body.chars().all(|c| CROCKFORD.contains(c)) {
        return Err(bad_value(
            filter,
            value,
            "the start of a take id, such as tk_01jab or 01jab",
        ));
    }
    Ok(format!("{prefix}{body}"))
}

/// Drop trailing slashes, but keep a lone `/`.
fn trim_path(value: &str) -> String {
    let trimmed = value.trim_end_matches('/');
    if trimmed.is_empty() && value.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

impl ReelQuery {
    /// Parse a query. An empty string is the plain reel.
    pub fn parse(text: &str, clock: QueryClock) -> Result<ReelQuery, QueryError> {
        let mut query = ReelQuery::default();
        let mut seen: Vec<&'static str> = Vec::new();
        let mut once = |name: &'static str| -> Result<(), QueryError> {
            if seen.contains(&name) {
                return Err(QueryError::DuplicateFilter {
                    filter: name.to_string(),
                });
            }
            seen.push(name);
            Ok(())
        };

        for token in lex(text)? {
            match token {
                Token::Word(word) => {
                    let (stem, prefix) = match word.strip_suffix('*') {
                        Some(stem) => (stem, true),
                        None => (word.as_str(), false),
                    };
                    if !stem.chars().any(char::is_alphanumeric) {
                        return Err(QueryError::EmptyTerm { text: word });
                    }
                    query.terms.push(Term::Word {
                        text: stem.to_string(),
                        prefix,
                    });
                }
                Token::Phrase(phrase) => {
                    if !phrase.chars().any(char::is_alphanumeric) {
                        return Err(QueryError::EmptyTerm {
                            text: format!("\"{phrase}\""),
                        });
                    }
                    query.terms.push(Term::Phrase(phrase));
                }
                Token::Filter { name, value } => {
                    // Aliases, for people who know the words other tools use.
                    let name: &'static str = match name.as_str() {
                        "tag" | "label" => "tag",
                        "repo" => "repo",
                        "dir" => "dir",
                        "gain" => "gain",
                        "state" => "state",
                        "kind" => "kind",
                        "id" => "id",
                        "parent" => "parent",
                        "pinned" => "pinned",
                        "shelved" | "archived" => "shelved",
                        "held" | "snoozed" => "held",
                        "after" => "after",
                        "before" => "before",
                        _ => return Err(QueryError::UnknownFilter { name }),
                    };
                    let value = value.trim();
                    if value.is_empty() {
                        return Err(QueryError::EmptyValue {
                            filter: name.to_string(),
                        });
                    }
                    match name {
                        "tag" => {
                            let tag = normalize_tag(value).map_err(|_| {
                                bad_value(
                                    name,
                                    value,
                                    "a tag: no spaces, colons, commas or quotes, at most 64 characters",
                                )
                            })?;
                            push_unique(&mut query.tags, tag);
                        }
                        "repo" => {
                            let repo = value.trim_end_matches('/');
                            if repo.is_empty() {
                                return Err(bad_value(name, value, "a path or the end of one"));
                            }
                            push_unique(&mut query.repos, repo.to_string());
                        }
                        "dir" => {
                            let dir = trim_path(value);
                            if dir.is_empty() {
                                return Err(bad_value(name, value, "a path or the end of one"));
                            }
                            push_unique(&mut query.dirs, dir);
                        }
                        "gain" => {
                            let gain = Gain::parse(value).ok_or_else(|| {
                                bad_value(name, value, "clean, warm, hot or overdrive")
                            })?;
                            push_unique(&mut query.gains, gain);
                        }
                        "state" => {
                            let state = TakeState::parse(value).ok_or_else(|| {
                                bad_value(name, value, "idle, running, waiting or error")
                            })?;
                            push_unique(&mut query.states, state);
                        }
                        "kind" => {
                            if value.eq_ignore_ascii_case("any") {
                                query.any_kind = true;
                            } else {
                                let kind = TakeKind::parse(value).ok_or_else(|| {
                                    bad_value(
                                        name,
                                        value,
                                        "main, alt, splice, overdub, crosstalk or any",
                                    )
                                })?;
                                push_unique(&mut query.kinds, kind);
                            }
                        }
                        "id" => push_unique(&mut query.ids, parse_id_prefix(name, value)?),
                        "parent" => {
                            push_unique(&mut query.parents, parse_id_prefix(name, value)?);
                        }
                        "pinned" => {
                            once(name)?;
                            query.pinned = Some(parse_yes_no(name, value)?);
                        }
                        "shelved" => {
                            once(name)?;
                            query.shelved = parse_include(name, value)?;
                        }
                        "held" => {
                            once(name)?;
                            query.held = parse_include(name, value)?;
                        }
                        "after" | "before" => {
                            once(name)?;
                            let when = parse_when(value, clock.now_ms, clock.utc_offset_seconds)
                                .ok_or_else(|| QueryError::BadDate {
                                    filter: name.to_string(),
                                    value: value.to_string(),
                                })?;
                            if name == "after" {
                                query.after_ms = Some(when);
                            } else {
                                query.before_ms = Some(when);
                            }
                        }
                        // Every canonical name above has an arm; this cannot be reached.
                        _ => return Err(QueryError::UnknownFilter { name: name.into() }),
                    }
                }
            }
        }
        query.check_size()?;
        Ok(query)
    }

    /// Fail with [`QueryError::TooManyTerms`] if the query holds more than [`MAX_QUERY_TERMS`]
    /// words, phrases and list filters. [`ReelQuery::parse`] has already checked; the store
    /// checks again, because a query can also be built in code.
    pub fn check_size(&self) -> Result<(), QueryError> {
        let parts = self.terms.len()
            + self.tags.len()
            + self.repos.len()
            + self.dirs.len()
            + self.ids.len()
            + self.parents.len();
        if parts > MAX_QUERY_TERMS {
            return Err(QueryError::TooManyTerms {
                limit: MAX_QUERY_TERMS,
            });
        }
        Ok(())
    }

    /// Whether the query looks for text, and so can be ranked and can carry snippets.
    pub fn has_text(&self) -> bool {
        !self.terms.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-11-10T12:00:00Z
    const NOON: u64 = 1_794_312_000_000;

    fn parse(text: &str) -> Result<ReelQuery, QueryError> {
        ReelQuery::parse(text, QueryClock::utc(NOON))
    }

    fn word(text: &str) -> Term {
        Term::Word {
            text: text.into(),
            prefix: false,
        }
    }

    #[test]
    fn empty_query_is_the_plain_reel() {
        let query = parse("   ").unwrap();
        assert_eq!(query, ReelQuery::default());
        assert!(!query.has_text());
        assert_eq!(query.shelved, Include::No);
        assert_eq!(query.held, Include::No);
    }

    #[test]
    fn words_phrases_and_prefixes() {
        let query = parse(r#"retry "back off"  logi* "#).unwrap();
        assert_eq!(
            query.terms,
            vec![
                word("retry"),
                Term::Phrase("back off".into()),
                Term::Word {
                    text: "logi".into(),
                    prefix: true
                },
            ]
        );
        assert!(query.has_text());
    }

    #[test]
    fn terms_are_quoted_for_fts() {
        assert_eq!(word("retry").fts(), "\"retry\"");
        assert_eq!(word("a\"b").fts(), "\"a\"\"b\"");
        assert_eq!(word("NOT").fts(), "\"NOT\"");
        assert_eq!(word("a\0b").fts(), "\"a b\"");
        assert_eq!(Term::Phrase("\0x\"\0".into()).fts(), "\" x\"\" \"");
        assert_eq!(
            Term::Word {
                text: "logi".into(),
                prefix: true
            }
            .fts(),
            "\"logi\"*"
        );
        assert_eq!(Term::Phrase("back off".into()).fts(), "\"back off\"");
    }

    #[test]
    fn every_filter_parses() {
        let query = parse(
            "tag:Bug label:ui repo:recodeing/ dir:/w/app/ gain:hot state:running kind:alt \
             id:TK_01JAB parent:01jz pinned:yes shelved:any held:yes after:2026-11-01 before:7d",
        )
        .unwrap();
        assert_eq!(query.tags, vec!["bug", "ui"]);
        assert_eq!(query.repos, vec!["recodeing"]);
        assert_eq!(query.dirs, vec!["/w/app"]);
        assert_eq!(query.gains, vec![Gain::Hot]);
        assert_eq!(query.states, vec![TakeState::Running]);
        assert_eq!(query.kinds, vec![TakeKind::Alt]);
        assert!(!query.any_kind);
        assert_eq!(query.ids, vec!["tk_01jab"]);
        assert_eq!(query.parents, vec!["tk_01jz"]);
        assert_eq!(query.pinned, Some(true));
        assert_eq!(query.shelved, Include::Any);
        assert_eq!(query.held, Include::Only);
        assert_eq!(
            query.after_ms.map(crate::time::rfc3339_utc).unwrap(),
            "2026-11-01T00:00:00Z"
        );
        assert_eq!(query.before_ms, Some(NOON - 7 * 86_400_000));
        assert!(query.terms.is_empty());
    }

    #[test]
    fn aliases_and_case() {
        let query = parse("ARCHIVED:yes Snoozed:no Label:x GAIN:ultra").unwrap();
        assert_eq!(query.shelved, Include::Only);
        assert_eq!(query.held, Include::No);
        assert_eq!(query.tags, vec!["x"]);
        assert_eq!(query.gains, vec![Gain::Overdrive]);
    }

    #[test]
    fn repeated_list_filters_collect_and_dedupe() {
        let query = parse("state:idle state:error state:idle gain:1 gain:warm kind:any").unwrap();
        assert_eq!(query.states, vec![TakeState::Idle, TakeState::Error]);
        assert_eq!(query.gains, vec![Gain::Clean, Gain::Warm]);
        assert!(query.any_kind);
        assert!(query.kinds.is_empty());
    }

    #[test]
    fn quoted_values_may_hold_spaces() {
        let query = parse(r#"dir:"/Users/ada/my project/" fix"#).unwrap();
        assert_eq!(query.dirs, vec!["/Users/ada/my project"]);
        assert_eq!(query.terms, vec![word("fix")]);
        assert_eq!(parse("dir:/").unwrap().dirs, vec!["/"]);
    }

    #[test]
    fn dates_use_the_callers_zone() {
        let clock = QueryClock {
            now_ms: NOON,
            utc_offset_seconds: -5 * 3600,
        };
        let query = ReelQuery::parse("after:2026-11-10", clock).unwrap();
        assert_eq!(
            query.after_ms.map(crate::time::rfc3339_utc).unwrap(),
            "2026-11-10T05:00:00Z"
        );
    }

    #[test]
    fn unterminated_quotes() {
        assert_eq!(parse(r#"fix "oops"#), Err(QueryError::UnterminatedQuote));
        assert_eq!(parse(r#"dir:"/a b"#), Err(QueryError::UnterminatedQuote));
        assert_eq!(
            QueryError::UnterminatedQuote.code(),
            "query_unterminated_quote"
        );
    }

    #[test]
    fn unknown_filters_are_reported_not_searched() {
        let error = parse("tga:bug").unwrap_err();
        assert_eq!(error, QueryError::UnknownFilter { name: "tga".into() });
        assert_eq!(error.code(), "query_unknown_filter");
        assert!(error.to_string().contains("put it in quotes"), "{error}");
        // A URL looks like a filter; quoting it searches for it.
        assert!(matches!(
            parse("http://example.com"),
            Err(QueryError::UnknownFilter { .. })
        ));
        assert_eq!(
            parse(r#""http://example.com""#).unwrap().terms,
            vec![Term::Phrase("http://example.com".into())]
        );
    }

    #[test]
    fn empty_values() {
        for text in ["tag:", "repo: x", r#"dir:"""#, "after:", "pinned:"] {
            let error = parse(text).unwrap_err();
            assert!(
                matches!(error, QueryError::EmptyValue { .. }),
                "{text}: {error}"
            );
            assert_eq!(error.code(), "query_empty_value");
        }
    }

    #[test]
    fn bad_values_say_what_was_expected() {
        let cases = [
            ("tag:a,b", "tag"),
            ("gain:loud", "gain"),
            ("state:busy", "state"),
            ("kind:fork", "kind"),
            ("id:tk_!!", "id"),
            ("id:01jabu", "id"),
            ("parent:nope!", "parent"),
            ("pinned:maybe", "pinned"),
            ("pinned:any", "pinned"),
            ("shelved:sometimes", "shelved"),
            ("held:2", "held"),
            ("repo:///", "repo"),
        ];
        for (text, filter) in cases {
            match parse(text) {
                Err(QueryError::BadValue {
                    filter: found,
                    expected,
                    ..
                }) => {
                    assert_eq!(found, filter, "{text}");
                    assert!(!expected.is_empty());
                }
                other => panic!("{text}: expected a bad value, got {other:?}"),
            }
        }
        assert_eq!(parse("gain:loud").unwrap_err().code(), "query_bad_value");
    }

    #[test]
    fn bad_dates() {
        for text in [
            "after:soon",
            "before:2026-13-40",
            "after:7m",
            "before:11/10/2026",
        ] {
            let error = parse(text).unwrap_err();
            assert!(
                matches!(error, QueryError::BadDate { .. }),
                "{text}: {error}"
            );
            assert_eq!(error.code(), "query_bad_date");
        }
    }

    #[test]
    fn single_valued_filters_may_appear_once() {
        for text in [
            "pinned:yes pinned:no",
            "shelved:yes archived:no",
            "held:any snoozed:any",
            "after:1d after:2d",
            "before:1d before:2d",
        ] {
            let error = parse(text).unwrap_err();
            assert!(
                matches!(error, QueryError::DuplicateFilter { .. }),
                "{text}: {error}"
            );
            assert_eq!(error.code(), "query_duplicate_filter");
        }
        // after and before together are fine.
        assert!(parse("after:2d before:1d").is_ok());
    }

    #[test]
    fn terms_need_something_to_search_for() {
        for text in ["&&", "*", r#""""#, r#""--""#, "fix -"] {
            let error = parse(text).unwrap_err();
            assert!(
                matches!(error, QueryError::EmptyTerm { .. }),
                "{text}: {error}"
            );
            assert_eq!(error.code(), "query_empty_term");
        }
    }

    #[test]
    fn a_query_holds_a_limited_number_of_words_and_filters() {
        let words = |count: usize| vec!["w"; count].join(" ");
        assert_eq!(parse(&words(MAX_QUERY_TERMS)).unwrap().terms.len(), 64);
        let error = parse(&words(MAX_QUERY_TERMS + 1)).unwrap_err();
        assert_eq!(error, QueryError::TooManyTerms { limit: 64 });
        assert_eq!(error.code(), "query_too_many_terms");
        // Words and list filters are counted together; repeats of one filter value count once.
        let mixed = format!("{} tag:a dir:/x", words(MAX_QUERY_TERMS - 2));
        assert!(parse(&mixed).is_ok());
        assert!(parse(&format!("{mixed} id:01")).is_err());
        assert!(parse(&format!("{mixed} tag:a tag:A dir:/x/")).is_ok());
        // A phrase is one term however many words it holds; yes-or-no filters are not counted.
        let phrase = format!("\"{}\" pinned:yes gain:hot state:idle", words(500));
        assert!(parse(&phrase).is_ok());
    }

    #[test]
    fn colons_inside_words_only_matter_after_letters() {
        // Digits before the colon: not a filter.
        assert_eq!(parse("12:30").unwrap().terms, vec![word("12:30")]);
        // A leading colon: not a filter.
        assert_eq!(parse(":wq").unwrap().terms, vec![word(":wq")]);
    }
}
