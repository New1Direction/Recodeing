//! Takes: one row per conversation, with its tags and running totals.
//!
//! # Limits
//!
//! - Paths are stored as the text given. Nothing is made canonical or checked against the disk.
//! - A take's gain, model, directories, kind and parent are fixed when it is created.
//! - Totals cover the take's own requests, not those of its overdubs.
//! - A take cannot be deleted.

use crate::error::{StoreError, corrupt, shown};
use crate::reel::{index_put, index_remove};
use crate::store::{Result, Store};
use recode_core::names::TAKE_PREFIX;
use recode_core::{Gain, MessageId, ModelRef, TakeId, Usage};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

/// The most tags one take can carry.
pub const MAX_TAGS: usize = 20;
/// The longest a tag can be, in characters.
pub const MAX_TAG_CHARS: usize = 64;

text_enum! {
    /// How a take came to be.
    TakeKind {
        /// Started by a person. The only kind without a parent.
        Main => "main",
        /// Alt take: branched from a message of its parent, with the history up to there copied.
        Alt => "alt",
        /// Splice: a fresh take that begins with a summary of its parent.
        Splice => "splice",
        /// Overdub: a helper the parent started to do one job. Hidden from the plain reel.
        Overdub => "overdub",
        /// Crosstalk: a full take that the parent take started.
        Crosstalk => "crosstalk",
    }
}

text_enum! {
    /// Who can see a take.
    Share {
        /// Only the person who made it.
        Private => "private",
        /// Everyone on the same Control Room.
        Studio => "studio",
        /// Anyone with the link.
        Link => "link",
    }
}

text_enum! {
    /// What a take is doing right now.
    TakeState {
        /// Nothing is running and nothing is waiting.
        Idle => "idle",
        /// A turn is in progress.
        Running => "running",
        /// The agent stopped to ask the person something.
        Waiting => "waiting",
        /// The last turn failed, or the process running it died.
        Error => "error",
    }
}

/// Why a take is hidden from the reel for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "until", rename_all = "snake_case")]
pub enum Hold {
    /// Until this time, in milliseconds since the Unix epoch.
    Time {
        /// When the hold ends.
        ms: u64,
    },
    /// Until the take next needs the person: its state changes to idle, waiting or error.
    Activity,
}

/// Where a take came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentLink {
    /// The parent take.
    pub take: TakeId,
    /// The parent's message this take branched from, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<MessageId>,
}

/// What a take has used so far.
///
/// Unknown is kept apart from zero throughout. A token count is `None` until some request
/// reports it. A cost is only a total when every request had a known cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Totals {
    /// Token counts summed over every request that reported them.
    #[serde(default)]
    pub usage: Usage,
    /// The sum of every cost that was known, in micro-dollars. `None` when no request has
    /// reported a cost at all. On its own this is a lower bound; see [`Totals::cost_micro_usd`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_cost_micro_usd: Option<u64>,
    /// How many requests have a cost nobody knows: the model had no price, the request failed
    /// after it may have been billed, or the process died before the reply arrived.
    #[serde(default)]
    pub unpriced_calls: u64,
}

impl Totals {
    /// The take's cost in micro-dollars, or `None` if it is not known. It is not known when no
    /// request has reported a cost, and when any request's cost is unknown.
    pub fn cost_micro_usd(&self) -> Option<u64> {
        if self.unpriced_calls > 0 {
            None
        } else {
            self.known_cost_micro_usd
        }
    }
}

/// One take, as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Take {
    /// The take's id.
    pub id: TakeId,
    /// The title, or `None` until the take is given one.
    pub title: Option<String>,
    /// The working directory, as an absolute path.
    pub cwd: String,
    /// The project root, as an absolute path.
    pub project_root: String,
    /// How much model the take gets. Fixed when the take is created.
    pub gain: Gain,
    /// The model the take runs on.
    pub model: ModelRef,
    /// How the take came to be.
    pub kind: TakeKind,
    /// `None` exactly when `kind` is [`TakeKind::Main`].
    pub parent: Option<ParentLink>,
    /// Sorted.
    pub tags: Vec<String>,
    /// Pinned takes come first in the reel.
    pub pinned: bool,
    /// Shelved takes are left out of the reel unless asked for.
    pub shelved: bool,
    /// As stored. A timed hold stays here after it runs out; ask [`Take::is_held`].
    pub hold: Option<Hold>,
    /// Who can see the take.
    pub share: Share,
    /// What the take is doing right now.
    pub state: TakeState,
    /// When it was created, in milliseconds since the Unix epoch.
    pub created_ms: u64,
    /// When the conversation last moved: a message, a run starting or ending, a state change.
    /// Pinning, shelving, tagging and renaming do not count.
    pub updated_ms: u64,
    /// How many messages are stored.
    pub message_count: u64,
    /// What the take has used so far.
    pub totals: Totals,
}

impl Take {
    /// Whether the take is on hold at `now_ms`.
    pub fn is_held(&self, now_ms: u64) -> bool {
        match self.hold {
            Some(Hold::Activity) => true,
            Some(Hold::Time { ms }) => ms > now_ms,
            None => false,
        }
    }
}

/// What is needed to create a take.
#[derive(Clone, Debug, PartialEq)]
pub struct NewTake {
    /// `None` makes a fresh id.
    pub id: Option<TakeId>,
    /// A title, if one is known already. Trimmed; an empty one counts as none.
    pub title: Option<String>,
    /// The working directory, as an absolute path.
    pub cwd: String,
    /// The project root, as an absolute path.
    pub project_root: String,
    /// How much model the take gets.
    pub gain: Gain,
    /// The model the take runs on.
    pub model: ModelRef,
    /// How the take comes to be. Anything but `Main` needs a `parent`.
    pub kind: TakeKind,
    /// Where it comes from. Must be `None` for a main take.
    pub parent: Option<ParentLink>,
    /// Tags to start with. Normalized when the take is created.
    pub tags: Vec<String>,
    /// Who can see the take.
    pub share: Share,
}

impl NewTake {
    /// A take started by a person: no parent, no title yet, private.
    pub fn new(
        cwd: impl Into<String>,
        project_root: impl Into<String>,
        gain: Gain,
        model: ModelRef,
    ) -> Self {
        Self {
            id: None,
            title: None,
            cwd: cwd.into(),
            project_root: project_root.into(),
            gain,
            model,
            kind: TakeKind::Main,
            parent: None,
            tags: Vec::new(),
            share: Share::Private,
        }
    }

    /// Make this a child of `parent`: a splice, an overdub or a crosstalk take. For an alt take
    /// use [`Store::alt_take`], which also copies the history.
    pub fn child_of(mut self, kind: TakeKind, parent: TakeId, message: Option<MessageId>) -> Self {
        self.kind = kind;
        self.parent = Some(ParentLink {
            take: parent,
            message,
        });
        self
    }

    /// Use this id instead of a fresh one.
    pub fn with_id(mut self, id: TakeId) -> Self {
        self.id = Some(id);
        self
    }

    /// Give the take a title from the start.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Give the take these tags from the start.
    pub fn with_tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.tags = tags.into_iter().map(Into::into).collect();
        self
    }
}

/// Bring a tag to its stored form: trimmed and lowercase.
///
/// A tag is 1 to [`MAX_TAG_CHARS`] characters with no white space, control characters, colons,
/// commas or double quotes, so it can always be written as `tag:<name>` in a reel query.
pub fn normalize_tag(raw: &str) -> Result<String> {
    let tag = raw.trim().to_lowercase();
    let reason = if tag.is_empty() {
        Some("it is empty")
    } else if tag.chars().count() > MAX_TAG_CHARS {
        Some("it is longer than 64 characters")
    } else if tag
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, ':' | ',' | '"'))
    {
        Some("tags cannot contain spaces, colons, commas or quotes")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(StoreError::BadTag {
            tag: raw.to_string(),
            reason: reason.to_string(),
        }),
        None => Ok(tag),
    }
}

/// Normalize, sort and de-duplicate a list of tags, and check there are not too many.
pub(crate) fn normalize_tags<S: AsRef<str>>(tags: &[S]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(tags.len());
    for tag in tags {
        out.push(normalize_tag(tag.as_ref())?);
    }
    out.sort();
    out.dedup();
    if out.len() > MAX_TAGS {
        return Err(StoreError::TooManyTags { limit: MAX_TAGS });
    }
    Ok(out)
}

/// A title as stored: trimmed, and `None` when nothing is left.
pub(crate) fn clean_title(title: Option<&str>) -> Option<String> {
    title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
}

// -------------------------------------------------------------------------------------------
// Rows
// -------------------------------------------------------------------------------------------

/// The columns of a take, in the order [`read_take_row`] expects. `t` is the `takes` table.
pub(crate) const TAKE_COLUMNS: &str = "t.id, t.title, t.cwd, t.project_root, t.gain, t.model, \
     t.kind, t.parent_id, t.parent_message_id, t.pinned, t.shelved, t.hold_kind, \
     t.hold_until_ms, t.share, t.state, t.created_ms, t.updated_ms, t.message_count, \
     t.input_tokens, t.output_tokens, t.cache_read_tokens, t.cache_write_tokens, \
     t.reasoning_tokens, t.known_cost_micro_usd, t.unpriced_calls, \
     (SELECT group_concat(g.tag, char(31) ORDER BY g.tag) FROM take_tags g \
       WHERE g.take_id = t.id)";

/// How many columns [`TAKE_COLUMNS`] selects. Extra columns of a query start at this index.
pub(crate) const TAKE_COLUMN_COUNT: usize = 26;

/// A take exactly as the database holds it, before its text columns are checked.
pub(crate) struct TakeRow {
    id: String,
    title: Option<String>,
    cwd: String,
    project_root: String,
    gain: String,
    model: String,
    kind: String,
    parent_id: Option<String>,
    parent_message_id: Option<String>,
    pinned: bool,
    shelved: bool,
    hold_kind: Option<String>,
    hold_until_ms: Option<u64>,
    share: String,
    state: String,
    created_ms: u64,
    updated_ms: u64,
    message_count: u64,
    usage: Usage,
    known_cost_micro_usd: Option<u64>,
    unpriced_calls: u64,
    tags: Option<String>,
}

pub(crate) fn read_take_row(row: &Row<'_>) -> rusqlite::Result<TakeRow> {
    Ok(TakeRow {
        id: row.get(0)?,
        title: row.get(1)?,
        cwd: row.get(2)?,
        project_root: row.get(3)?,
        gain: row.get(4)?,
        model: row.get(5)?,
        kind: row.get(6)?,
        parent_id: row.get(7)?,
        parent_message_id: row.get(8)?,
        pinned: row.get(9)?,
        shelved: row.get(10)?,
        hold_kind: row.get(11)?,
        hold_until_ms: row.get(12)?,
        share: row.get(13)?,
        state: row.get(14)?,
        created_ms: row.get(15)?,
        updated_ms: row.get(16)?,
        message_count: row.get(17)?,
        usage: Usage {
            input: row.get(18)?,
            output: row.get(19)?,
            cache_read: row.get(20)?,
            cache_write: row.get(21)?,
            reasoning: row.get(22)?,
            // Not stored: the cost already holds what searches cost.
            web_searches: None,
        },
        known_cost_micro_usd: row.get(23)?,
        unpriced_calls: row.get(24)?,
        tags: row.get(25)?,
    })
}

pub(crate) fn parse_take_id(text: &str) -> Result<TakeId> {
    TakeId::parse(text).map_err(|_| corrupt("take id", text))
}

pub(crate) fn parse_message_id(text: &str) -> Result<MessageId> {
    MessageId::parse(text).map_err(|_| corrupt("message id", text))
}

/// Whether a take id is written the one way this store reads ids back: the prefix, then 26
/// lowercase base32 characters, and nothing else.
///
/// Ids made by `recode-core` always are. An id deserialized from a file or a socket may be any
/// text at all, because serde does not check its form. Such an id must never reach a row: every
/// later read of the row would fail, it would name a directory outside `takes/`, and a lookup by
/// the id as parsed would miss it.
pub(crate) fn is_take_id(id: &TakeId) -> bool {
    TakeId::parse(id.as_str()).is_ok_and(|parsed| parsed == *id)
}

/// Whether a message id is written the one way this store reads ids back. See [`is_take_id`].
pub(crate) fn is_message_id(id: &MessageId) -> bool {
    MessageId::parse(id.as_str()).is_ok_and(|parsed| parsed == *id)
}

/// Whether a model reference is stored as text that reads back as the same reference.
///
/// The fields of a [`ModelRef`] are public and `ModelRef::new` checks nothing, so one can hold
/// an empty connection, an empty model, or a connection with a slash in it. Written out, the
/// first two do not parse at all and the third parses as a different model.
pub(crate) fn is_model_ref(model: &ModelRef) -> bool {
    ModelRef::parse(&model.to_string()).is_ok_and(|parsed| parsed == *model)
}

/// Refuse a take whose model could not be read back. A take row that does not read makes every
/// listing that includes it fail, and takes cannot be deleted.
pub(crate) fn check_model(model: &ModelRef) -> Result<()> {
    if is_model_ref(model) {
        Ok(())
    } else {
        Err(StoreError::BadTake(format!(
            "the model `{}` is not written `connection/model`",
            shown(&model.to_string())
        )))
    }
}

/// Check a take's own id and the ids of the parent it names.
pub(crate) fn check_ids(id: &TakeId, parent: Option<&ParentLink>) -> Result<()> {
    if !is_take_id(id) {
        return Err(StoreError::BadTake(format!(
            "`{}` is not a take id",
            shown(id.as_str())
        )));
    }
    let Some(parent) = parent else {
        return Ok(());
    };
    if !is_take_id(&parent.take) {
        return Err(StoreError::BadTake(format!(
            "the parent `{}` is not a take id",
            shown(parent.take.as_str())
        )));
    }
    match &parent.message {
        Some(message) if !is_message_id(message) => Err(StoreError::BadTake(format!(
            "the parent message `{}` is not a message id",
            shown(message.as_str())
        ))),
        _ => Ok(()),
    }
}

impl TakeRow {
    pub(crate) fn into_take(self) -> Result<Take> {
        let parent = match self.parent_id {
            Some(parent) => Some(ParentLink {
                take: parse_take_id(&parent)?,
                message: self
                    .parent_message_id
                    .as_deref()
                    .map(parse_message_id)
                    .transpose()?,
            }),
            None => None,
        };
        let hold = match (self.hold_kind.as_deref(), self.hold_until_ms) {
            (None, _) => None,
            (Some("activity"), _) => Some(Hold::Activity),
            (Some("time"), Some(ms)) => Some(Hold::Time { ms }),
            (Some(other), _) => return Err(corrupt("hold", other)),
        };
        Ok(Take {
            id: parse_take_id(&self.id)?,
            title: self.title,
            cwd: self.cwd,
            project_root: self.project_root,
            // Exact names only: `Gain::parse` also accepts aliases a person might type.
            gain: Gain::ALL
                .into_iter()
                .find(|gain| gain.as_str() == self.gain)
                .ok_or_else(|| corrupt("gain", &self.gain))?,
            model: ModelRef::parse(&self.model).map_err(|_| corrupt("model", &self.model))?,
            kind: TakeKind::parse(&self.kind).ok_or_else(|| corrupt("take kind", &self.kind))?,
            parent,
            tags: self
                .tags
                .map(|joined| joined.split('\u{1f}').map(str::to_string).collect())
                .unwrap_or_default(),
            pinned: self.pinned,
            shelved: self.shelved,
            hold,
            share: Share::parse(&self.share).ok_or_else(|| corrupt("share level", &self.share))?,
            state: TakeState::parse(&self.state)
                .ok_or_else(|| corrupt("take state", &self.state))?,
            created_ms: self.created_ms,
            updated_ms: self.updated_ms,
            message_count: self.message_count,
            totals: Totals {
                usage: self.usage,
                known_cost_micro_usd: self.known_cost_micro_usd,
                unpriced_calls: self.unpriced_calls,
            },
        })
    }
}

pub(crate) fn load_take(conn: &Connection, id: &str) -> Result<Option<Take>> {
    let sql = format!("SELECT {TAKE_COLUMNS} FROM takes t WHERE t.id = ?1");
    conn.query_row(&sql, [id], read_take_row)
        .optional()?
        .map(TakeRow::into_take)
        .transpose()
}

pub(crate) fn require_take(conn: &Connection, id: &TakeId) -> Result<Take> {
    load_take(conn, id.as_str())?.ok_or_else(|| StoreError::NoSuchTake(id.to_string()))
}

pub(crate) fn take_exists(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM takes WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .is_some())
}

pub(crate) fn require_take_exists(conn: &Connection, id: &TakeId) -> Result<()> {
    if take_exists(conn, id.as_str())? {
        Ok(())
    } else {
        Err(StoreError::NoSuchTake(id.to_string()))
    }
}

fn hold_columns(hold: Option<Hold>) -> (Option<&'static str>, Option<u64>) {
    match hold {
        None => (None, None),
        Some(Hold::Activity) => (Some("activity"), None),
        Some(Hold::Time { ms }) => (Some("time"), Some(ms)),
    }
}

/// Write a whole take row, its tags and its title's index entry. The take's tags must already
/// be normalized. Every way of making a take ends here, so this is where a malformed id is
/// stopped for good.
pub(crate) fn insert_take(tx: &Transaction<'_>, take: &Take) -> Result<()> {
    check_ids(&take.id, take.parent.as_ref())?;
    check_model(&take.model)?;
    if take_exists(tx, take.id.as_str())? {
        return Err(StoreError::TakeExists(take.id.to_string()));
    }
    let (hold_kind, hold_until_ms) = hold_columns(take.hold);
    tx.execute(
        "INSERT INTO takes (id, title, cwd, project_root, gain, model, kind, parent_id, \
           parent_message_id, pinned, shelved, hold_kind, hold_until_ms, share, state, \
           created_ms, updated_ms, message_count, input_tokens, output_tokens, \
           cache_read_tokens, cache_write_tokens, reasoning_tokens, known_cost_micro_usd, \
           unpriced_calls) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
           ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            take.id.as_str(),
            take.title,
            take.cwd,
            take.project_root,
            take.gain.as_str(),
            take.model.to_string(),
            take.kind.as_str(),
            take.parent.as_ref().map(|parent| parent.take.as_str()),
            take.parent
                .as_ref()
                .and_then(|parent| parent.message.as_ref())
                .map(MessageId::as_str),
            take.pinned,
            take.shelved,
            hold_kind,
            hold_until_ms,
            take.share.as_str(),
            take.state.as_str(),
            take.created_ms,
            take.updated_ms,
            take.message_count,
            take.totals.usage.input,
            take.totals.usage.output,
            take.totals.usage.cache_read,
            take.totals.usage.cache_write,
            take.totals.usage.reasoning,
            take.totals.known_cost_micro_usd,
            take.totals.unpriced_calls,
        ],
    )?;
    for tag in &take.tags {
        tx.execute(
            "INSERT INTO take_tags (take_id, tag) VALUES (?1, ?2)",
            params![take.id.as_str(), tag],
        )?;
    }
    if let Some(title) = &take.title {
        index_put(tx, take.id.as_str(), 0, title, "")?;
    }
    Ok(())
}

/// Check the parts of a take that the schema cannot say in a helpful way.
pub(crate) fn check_shape(
    cwd: &str,
    project_root: &str,
    kind: TakeKind,
    has_parent: bool,
) -> Result<()> {
    if cwd.trim().is_empty() {
        return Err(StoreError::BadTake("the working directory is empty".into()));
    }
    if project_root.trim().is_empty() {
        return Err(StoreError::BadTake("the project root is empty".into()));
    }
    match (kind, has_parent) {
        (TakeKind::Main, true) => Err(StoreError::BadTake(
            "a main take cannot have a parent; choose the kind of child it is".into(),
        )),
        (TakeKind::Main, false) => Ok(()),
        (_, true) => Ok(()),
        (kind, false) => Err(StoreError::BadTake(format!(
            "a take of kind `{kind}` needs a parent"
        ))),
    }
}

/// Set a take's state and note the activity. An until-activity hold ends when the state changes
/// to anything but running: that is the moment the take needs the person again.
pub(crate) fn touch_state(
    tx: &Transaction<'_>,
    take: &str,
    state: TakeState,
    now_ms: u64,
) -> Result<()> {
    let mut change = tx.prepare_cached(
        "UPDATE takes SET \
           hold_kind = CASE WHEN hold_kind = 'activity' AND state != ?2 AND ?2 != 'running' \
                            THEN NULL ELSE hold_kind END, \
           state = ?2, \
           updated_ms = MAX(updated_ms, ?3) \
         WHERE id = ?1",
    )?;
    change.execute(params![take, state.as_str(), now_ms])?;
    Ok(())
}

/// Add one request's usage and cost to a take's running totals. A figure that was not reported
/// leaves its column alone, so a column is NULL until something real is added to it.
pub(crate) fn add_to_totals(
    tx: &Transaction<'_>,
    take: &str,
    usage: &Usage,
    cost_micro_usd: Option<u64>,
    unpriced: bool,
) -> Result<()> {
    let mut change = tx.prepare_cached(
        "UPDATE takes SET \
           input_tokens = CASE WHEN ?2 IS NULL THEN input_tokens \
                               ELSE COALESCE(input_tokens, 0) + ?2 END, \
           output_tokens = CASE WHEN ?3 IS NULL THEN output_tokens \
                                ELSE COALESCE(output_tokens, 0) + ?3 END, \
           cache_read_tokens = CASE WHEN ?4 IS NULL THEN cache_read_tokens \
                                    ELSE COALESCE(cache_read_tokens, 0) + ?4 END, \
           cache_write_tokens = CASE WHEN ?5 IS NULL THEN cache_write_tokens \
                                     ELSE COALESCE(cache_write_tokens, 0) + ?5 END, \
           reasoning_tokens = CASE WHEN ?6 IS NULL THEN reasoning_tokens \
                                   ELSE COALESCE(reasoning_tokens, 0) + ?6 END, \
           known_cost_micro_usd = CASE WHEN ?7 IS NULL THEN known_cost_micro_usd \
                                       ELSE COALESCE(known_cost_micro_usd, 0) + ?7 END, \
           unpriced_calls = unpriced_calls + ?8 \
         WHERE id = ?1",
    )?;
    change.execute(params![
        take,
        usage.input,
        usage.output,
        usage.cache_read,
        usage.cache_write,
        usage.reasoning,
        cost_micro_usd,
        u64::from(unpriced),
    ])?;
    Ok(())
}

fn set_title_in(tx: &Transaction<'_>, take: &str, title: Option<&str>) -> Result<()> {
    tx.execute(
        "UPDATE takes SET title = ?2 WHERE id = ?1",
        params![take, title],
    )?;
    index_remove(tx, take, 0)?;
    if let Some(title) = title {
        index_put(tx, take, 0, title, "")?;
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------
// Store methods
// -------------------------------------------------------------------------------------------

impl Store {
    /// Create a take. It starts idle, unpinned, with no messages and unknown totals.
    ///
    /// A child take's parent must exist, and so must the parent message when one is named.
    ///
    /// An id that is not in the form `recode-core` writes (possible only for one that was
    /// deserialized from outside), or a model that is not `connection/model` with both parts
    /// present, fails with [`StoreError::BadTake`] and nothing is stored.
    pub fn create_take(&self, new: &NewTake) -> Result<Take> {
        check_shape(&new.cwd, &new.project_root, new.kind, new.parent.is_some())?;
        let tags = normalize_tags(&new.tags)?;
        let now = self.now_ms();
        let take = Take {
            id: new.id.clone().unwrap_or_default(),
            title: clean_title(new.title.as_deref()),
            cwd: new.cwd.clone(),
            project_root: new.project_root.clone(),
            gain: new.gain,
            model: new.model.clone(),
            kind: new.kind,
            parent: new.parent.clone(),
            tags,
            pinned: false,
            shelved: false,
            hold: None,
            share: new.share,
            state: TakeState::Idle,
            created_ms: now,
            updated_ms: now,
            message_count: 0,
            totals: Totals::default(),
        };
        check_ids(&take.id, take.parent.as_ref())?;
        check_model(&take.model)?;
        self.write(|tx| {
            if let Some(parent) = &take.parent {
                require_take_exists(tx, &parent.take)?;
                if let Some(message) = &parent.message {
                    crate::messages::require_seq(tx, &parent.take, message)?;
                }
            }
            insert_take(tx, &take)
        })?;
        Ok(take)
    }

    /// Read one take. Fails with [`StoreError::NoSuchTake`] if there is none.
    pub fn take(&self, id: &TakeId) -> Result<Take> {
        self.read(|conn| require_take(conn, id))
    }

    /// Read one take, or `None` if there is none.
    pub fn find_take(&self, id: &TakeId) -> Result<Option<Take>> {
        self.read(|conn| load_take(conn, id.as_str()))
    }

    /// Find the one take whose id starts with `text`, which may be a whole id or its first few
    /// characters, with or without `tk_`. Fails with [`StoreError::NoSuchTake`] when nothing
    /// matches and [`StoreError::AmbiguousTake`] when more than one take does.
    pub fn resolve_take(&self, text: &str) -> Result<Take> {
        let lower = text.trim().to_ascii_lowercase();
        let body = lower.strip_prefix(TAKE_PREFIX).unwrap_or(&lower);
        if body.is_empty() || !body.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(StoreError::NoSuchTake(text.to_string()));
        }
        let prefix = format!("{TAKE_PREFIX}{body}");
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT id FROM takes WHERE substr(id, 1, length(?1)) = ?1 ORDER BY id LIMIT 2",
            )?;
            let ids = statement
                .query_map([&prefix], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            match ids.as_slice() {
                [] => Err(StoreError::NoSuchTake(text.to_string())),
                [only] => {
                    load_take(conn, only)?.ok_or_else(|| StoreError::NoSuchTake(text.to_string()))
                }
                _ => {
                    let count: u64 = conn.query_row(
                        "SELECT count(*) FROM takes WHERE substr(id, 1, length(?1)) = ?1",
                        [&prefix],
                        |row| row.get(0),
                    )?;
                    Err(StoreError::AmbiguousTake {
                        prefix: text.to_string(),
                        count,
                    })
                }
            }
        })
    }

    /// The takes whose parent is `id`, of every kind, oldest first.
    pub fn children(&self, id: &TakeId) -> Result<Vec<Take>> {
        self.read(|conn| {
            let sql = format!(
                "SELECT {TAKE_COLUMNS} FROM takes t WHERE t.parent_id = ?1 \
                 ORDER BY t.created_ms, t.id"
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement
                .query_map([id.as_str()], read_take_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().map(TakeRow::into_take).collect()
        })
    }

    /// The totals of `id`'s direct overdubs added together: the requests made for this take in
    /// takes of their own, such as the dashboard's Oracle and Librarian. A take's own totals
    /// leave these out. A figure no overdub reported stays unknown, and every request of unknown
    /// cost is counted in `unpriced_calls`.
    pub fn overdub_totals(&self, id: &TakeId) -> Result<Totals> {
        self.read(|conn| {
            conn.query_row(
                "SELECT SUM(input_tokens), SUM(output_tokens), SUM(cache_read_tokens), \
                   SUM(cache_write_tokens), SUM(reasoning_tokens), SUM(known_cost_micro_usd), \
                   COALESCE(SUM(unpriced_calls), 0) \
                 FROM takes WHERE parent_id = ?1 AND kind = 'overdub'",
                [id.as_str()],
                |row| {
                    Ok(Totals {
                        usage: Usage {
                            input: row.get(0)?,
                            output: row.get(1)?,
                            cache_read: row.get(2)?,
                            cache_write: row.get(3)?,
                            reasoning: row.get(4)?,
                            web_searches: None,
                        },
                        known_cost_micro_usd: row.get(5)?,
                        unpriced_calls: row.get(6)?,
                    })
                },
            )
            .map_err(Into::into)
        })
    }

    /// Set the title. The text is trimmed; an empty title removes it. The title is searchable
    /// from the reel as soon as this returns.
    pub fn set_title(&self, id: &TakeId, title: &str) -> Result<()> {
        let title = clean_title(Some(title));
        self.write(|tx| {
            require_take_exists(tx, id)?;
            set_title_in(tx, id.as_str(), title.as_deref())
        })
    }

    /// Add a tag. Adding one the take already has is fine. See [`normalize_tag`] for what a tag
    /// may contain; a take holds at most [`MAX_TAGS`].
    pub fn add_tag(&self, id: &TakeId, tag: &str) -> Result<()> {
        let tag = normalize_tag(tag)?;
        self.write(|tx| {
            require_take_exists(tx, id)?;
            let existing: Vec<String> = {
                let mut statement = tx.prepare("SELECT tag FROM take_tags WHERE take_id = ?1")?;
                statement
                    .query_map([id.as_str()], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            if existing.contains(&tag) {
                return Ok(());
            }
            if existing.len() >= MAX_TAGS {
                return Err(StoreError::TooManyTags { limit: MAX_TAGS });
            }
            tx.execute(
                "INSERT INTO take_tags (take_id, tag) VALUES (?1, ?2)",
                params![id.as_str(), tag],
            )?;
            Ok(())
        })
    }

    /// Remove a tag. Removing one the take does not have is fine.
    pub fn remove_tag(&self, id: &TakeId, tag: &str) -> Result<()> {
        let tag = normalize_tag(tag)?;
        self.write(|tx| {
            require_take_exists(tx, id)?;
            tx.execute(
                "DELETE FROM take_tags WHERE take_id = ?1 AND tag = ?2",
                params![id.as_str(), tag],
            )?;
            Ok(())
        })
    }

    /// Replace all of a take's tags.
    pub fn set_tags<S: AsRef<str>>(&self, id: &TakeId, tags: &[S]) -> Result<()> {
        let tags = normalize_tags(tags)?;
        self.write(|tx| {
            require_take_exists(tx, id)?;
            tx.execute("DELETE FROM take_tags WHERE take_id = ?1", [id.as_str()])?;
            for tag in &tags {
                tx.execute(
                    "INSERT INTO take_tags (take_id, tag) VALUES (?1, ?2)",
                    params![id.as_str(), tag],
                )?;
            }
            Ok(())
        })
    }

    /// Every tag in use with the number of takes carrying it, most used first.
    pub fn tags_in_use(&self) -> Result<Vec<(String, u64)>> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT tag, count(*) FROM take_tags GROUP BY tag ORDER BY count(*) DESC, tag",
            )?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Pin or unpin. Pinned takes come first in the reel.
    pub fn set_pinned(&self, id: &TakeId, pinned: bool) -> Result<()> {
        self.update_take(id, "pinned = ?2", pinned)
    }

    /// Shelve or unshelve. A shelved take stays readable and is left out of the reel unless a
    /// query asks for it.
    pub fn set_shelved(&self, id: &TakeId, shelved: bool) -> Result<()> {
        self.update_take(id, "shelved = ?2", shelved)
    }

    /// Change who can see the take.
    pub fn set_share(&self, id: &TakeId, share: Share) -> Result<()> {
        self.update_take(id, "share = ?2", share.as_str())
    }

    /// Put the take on hold, or with `None` take it off hold.
    pub fn set_hold(&self, id: &TakeId, hold: Option<Hold>) -> Result<()> {
        let (kind, until) = hold_columns(hold);
        self.write(|tx| {
            require_take_exists(tx, id)?;
            tx.execute(
                "UPDATE takes SET hold_kind = ?2, hold_until_ms = ?3 WHERE id = ?1",
                params![id.as_str(), kind, until],
            )?;
            Ok(())
        })
    }

    /// Record what the take is doing. Starting and ending a run already set `running`, `idle` and
    /// `error`; call this for `waiting`, or to clear an error.
    ///
    /// A change to any state but `running` ends an until-activity hold.
    pub fn set_state(&self, id: &TakeId, state: TakeState) -> Result<()> {
        let now = self.now_ms();
        self.write(|tx| {
            require_take_exists(tx, id)?;
            touch_state(tx, id.as_str(), state, now)
        })
    }

    fn update_take(
        &self,
        id: &TakeId,
        assignment: &str,
        value: impl rusqlite::ToSql,
    ) -> Result<()> {
        self.write(|tx| {
            require_take_exists(tx, id)?;
            tx.execute(
                &format!("UPDATE takes SET {assignment} WHERE id = ?1"),
                params![id.as_str(), value],
            )?;
            Ok(())
        })
    }

    /// Alt take: a new take holding a copy of `source`'s history up to and including the message
    /// `upto`, linked to `source` as its parent.
    ///
    /// The copy keeps each message's id, sequence number and stored bytes, so anything a provider
    /// signed stays valid. Bounce points and index entries that fall inside the copied range come
    /// along. The new take inherits the directory, gain, model and tags; it starts idle,
    /// unpinned, private, with unknown totals (the parent paid for the shared history). With
    /// `title` `None` it keeps the parent's title.
    pub fn alt_take(&self, source: &TakeId, upto: &MessageId, title: Option<&str>) -> Result<Take> {
        let now = self.now_ms();
        self.write(|tx| {
            let parent = require_take(tx, source)?;
            let upto_seq = crate::messages::require_seq(tx, source, upto)?;
            let take = Take {
                id: TakeId::new(),
                title: match title {
                    Some(title) => clean_title(Some(title)),
                    None => parent.title.clone(),
                },
                cwd: parent.cwd.clone(),
                project_root: parent.project_root.clone(),
                gain: parent.gain,
                model: parent.model.clone(),
                kind: TakeKind::Alt,
                parent: Some(ParentLink {
                    take: source.clone(),
                    message: Some(upto.clone()),
                }),
                tags: parent.tags.clone(),
                pinned: false,
                shelved: false,
                hold: None,
                share: Share::Private,
                state: TakeState::Idle,
                created_ms: now,
                updated_ms: now,
                message_count: upto_seq,
                totals: Totals::default(),
            };
            insert_take(tx, &take)?;
            tx.execute(
                "INSERT INTO messages (take_id, seq, id, role, kind, created_ms, body) \
                 SELECT ?1, seq, id, role, kind, created_ms, body FROM messages \
                 WHERE take_id = ?2 AND seq <= ?3 ORDER BY seq",
                params![take.id.as_str(), source.as_str(), upto_seq],
            )?;
            tx.execute(
                "INSERT INTO bounces (take_id, n, from_seq, summary_seq, created_ms, \
                   before_tokens, after_tokens) \
                 SELECT ?1, n, from_seq, summary_seq, created_ms, before_tokens, after_tokens \
                 FROM bounces WHERE take_id = ?2 AND summary_seq <= ?3 ORDER BY n",
                params![take.id.as_str(), source.as_str(), upto_seq],
            )?;
            // The index entries are copied as they are: the same text the caller gave for the
            // original message, never text derived again from the stored body.
            let indexed: Vec<(u64, String)> = {
                let mut statement = tx.prepare(
                    "SELECT d.seq, search.body FROM search_docs d \
                     JOIN search ON search.rowid = d.id \
                     WHERE d.take_id = ?1 AND d.seq BETWEEN 1 AND ?2 ORDER BY d.seq",
                )?;
                statement
                    .query_map(params![source.as_str(), upto_seq], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?
            };
            for (seq, text) in indexed {
                index_put(tx, take.id.as_str(), seq, "", &text)?;
            }
            Ok(take)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_normalized() {
        assert_eq!(normalize_tag("  Bug ").unwrap(), "bug");
        assert_eq!(normalize_tag("area/UI-2").unwrap(), "area/ui-2");
        assert_eq!(normalize_tag("ÉTÉ").unwrap(), "été");
        for bad in [
            "",
            "  ",
            "two words",
            "a:b",
            "a,b",
            "say\"cheese",
            "tab\there",
        ] {
            let error = normalize_tag(bad).unwrap_err();
            assert!(matches!(error, StoreError::BadTag { .. }), "{bad:?}");
        }
        assert!(normalize_tag(&"x".repeat(MAX_TAG_CHARS)).is_ok());
        assert!(normalize_tag(&"x".repeat(MAX_TAG_CHARS + 1)).is_err());
    }

    #[test]
    fn tag_lists_are_sorted_deduped_and_capped() {
        assert_eq!(
            normalize_tags(&["b", "A", "a", "B "]).unwrap(),
            vec!["a", "b"]
        );
        let many: Vec<String> = (0..=MAX_TAGS).map(|n| format!("t{n}")).collect();
        assert!(matches!(
            normalize_tags(&many),
            Err(StoreError::TooManyTags { limit: MAX_TAGS })
        ));
    }

    #[test]
    fn cost_is_unknown_when_any_call_is_unpriced() {
        let mut totals = Totals::default();
        assert_eq!(totals.cost_micro_usd(), None);
        totals.known_cost_micro_usd = Some(0);
        assert_eq!(totals.cost_micro_usd(), Some(0));
        totals.known_cost_micro_usd = Some(1_500);
        assert_eq!(totals.cost_micro_usd(), Some(1_500));
        totals.unpriced_calls = 1;
        assert_eq!(totals.cost_micro_usd(), None);
        assert_eq!(totals.known_cost_micro_usd, Some(1_500));
    }

    #[test]
    fn holds_serialize_with_an_until_tag() {
        assert_eq!(
            serde_json::to_string(&Hold::Time { ms: 5 }).unwrap(),
            r#"{"until":"time","ms":5}"#
        );
        assert_eq!(
            serde_json::to_string(&Hold::Activity).unwrap(),
            r#"{"until":"activity"}"#
        );
    }

    #[test]
    fn text_enums_round_trip_through_text_and_json() {
        for kind in TakeKind::ALL {
            assert_eq!(TakeKind::parse(kind.as_str()), Some(*kind));
            let json = serde_json::to_string(kind).unwrap();
            assert_eq!(json, format!("\"{kind}\""));
            assert_eq!(serde_json::from_str::<TakeKind>(&json).unwrap(), *kind);
        }
        assert_eq!(TakeState::parse(" Waiting "), Some(TakeState::Waiting));
        assert_eq!(Share::parse("public"), None);
    }
}
