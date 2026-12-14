//! Publishing: a first publish makes version 1; a republish names the version it replaces.

use crate::files::{self, INDEX, MAX_FILES, MAX_PUBLISH_BYTES};
use crate::{Press, PressError, PressingId, blobs, now_ms};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

const MAX_TITLE_CHARS: usize = 120;
pub(crate) const MAX_LABEL_CHARS: usize = 120;
const MAX_ICON_CHARS: usize = 32;

/// What kind of thing a pressing is. Slice 1 has plain pages only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Page,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Page => "page",
        }
    }

    pub fn parse(text: &str) -> Result<Kind, PressError> {
        match text {
            "page" => Ok(Kind::Page),
            other => Err(PressError::Invalid(format!(
                "kind {other:?} is not available yet; use \"page\""
            ))),
        }
    }
}

/// One file to put in a version.
#[derive(Clone, Debug)]
pub struct NewFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// A publish. Without `id` it creates a pressing; with `id` it needs `base_version`.
#[derive(Clone, Debug)]
pub struct PublishRequest {
    pub id: Option<PressingId>,
    pub base_version: Option<u32>,
    pub title: Option<String>,
    pub icon: Option<String>,
    pub kind: Kind,
    pub label: String,
    pub author: String,
    pub files: Vec<NewFile>,
    pub remove: Vec<String>,
}

/// What a publish made.
#[derive(Clone, Debug, Serialize)]
pub struct Published {
    pub id: PressingId,
    pub version: u32,
    pub title: String,
    pub files: usize,
}

/// A stored file of a version.
#[derive(Clone, Debug)]
pub(crate) struct StoredFile {
    pub(crate) sha256: String,
    pub(crate) size: u64,
    pub(crate) media_type: String,
}

pub(crate) type FileSet = BTreeMap<String, StoredFile>;

impl Press {
    /// Publish a new pressing, or a new version of one. Checks every rule before writing.
    pub fn publish(&self, req: PublishRequest) -> Result<Published, PressError> {
        check_request(&req)?;
        let stored = store_files(self, &req.files)?;
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let published = match &req.id {
            None => create(&tx, &req, stored)?,
            Some(id) => republish(&tx, id, &req, stored)?,
        };
        tx.commit()?;
        Ok(published)
    }
}

fn check_request(req: &PublishRequest) -> Result<(), PressError> {
    check_text("author", &req.author, 1, MAX_LABEL_CHARS)?;
    check_text("label", &req.label, 0, MAX_LABEL_CHARS)?;
    if let Some(title) = &req.title {
        check_text("title", title, 1, MAX_TITLE_CHARS)?;
    } else if req.id.is_none() {
        return Err(PressError::Invalid("a new pressing needs a title".into()));
    }
    if let Some(icon) = &req.icon {
        check_text("icon", icon, 0, MAX_ICON_CHARS)?;
        if icon.contains(char::is_whitespace) {
            return Err(PressError::Invalid("icon must be one word".into()));
        }
    }
    for path in &req.remove {
        files::validate_path(path)?;
    }
    check_files(&req.files, req.id.is_none())
}

pub(crate) fn check_text(
    field: &str,
    text: &str,
    min: usize,
    max: usize,
) -> Result<(), PressError> {
    let chars = text.trim().chars().count();
    if chars < min || chars > max || text.contains(['\n', '\r', '\0']) {
        return Err(PressError::Invalid(format!(
            "{field} must be {min} to {max} characters on one line"
        )));
    }
    Ok(())
}

fn check_files(new: &[NewFile], first: bool) -> Result<(), PressError> {
    if new.len() > MAX_FILES {
        return Err(PressError::TooLarge(format!(
            "{} files; the limit is {MAX_FILES} per publish",
            new.len()
        )));
    }
    let mut seen = HashSet::new();
    let mut total = 0_usize;
    for file in new {
        files::validate_path(&file.path)?;
        if !seen.insert(file.path.as_str()) {
            return Err(PressError::Invalid(format!("{} appears twice", file.path)));
        }
        let limit = files::size_limit(&file.path);
        if file.bytes.len() > limit {
            return Err(PressError::TooLarge(format!(
                "{} is {} bytes; the limit is {limit}",
                file.path,
                file.bytes.len()
            )));
        }
        if file.path == INDEX && !files::reads_as_html(&file.bytes) {
            return Err(PressError::NotHtml);
        }
        total += file.bytes.len();
    }
    if total > MAX_PUBLISH_BYTES {
        return Err(PressError::TooLarge(format!(
            "{total} bytes in one publish; the limit is {MAX_PUBLISH_BYTES}"
        )));
    }
    if first && !seen.contains(INDEX) {
        return Err(missing_index());
    }
    Ok(())
}

fn missing_index() -> PressError {
    PressError::Invalid("index.html is missing at the top of the files".into())
}

fn store_files(press: &Press, new: &[NewFile]) -> Result<FileSet, PressError> {
    new.iter()
        .map(|file| {
            let sha256 = blobs::put(press.dir(), &file.bytes)?;
            let stored = StoredFile {
                sha256,
                size: file.bytes.len() as u64,
                media_type: files::media_type(&file.path).to_owned(),
            };
            Ok((file.path.clone(), stored))
        })
        .collect()
}

fn create(
    tx: &Transaction<'_>,
    req: &PublishRequest,
    stored: FileSet,
) -> Result<Published, PressError> {
    let id = PressingId::new()?;
    let title = req.title.clone().unwrap_or_default().trim().to_owned();
    let now = now_ms();
    tx.execute(
        "INSERT INTO pressings (id, title, icon, kind, live_version, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
        (
            id.as_str(),
            &title,
            req.icon.as_deref().unwrap_or(""),
            req.kind.as_str(),
            now,
        ),
    )?;
    insert_version(tx, &id, 1, &req.label, &req.author, &stored, now)?;
    Ok(Published {
        id,
        version: 1,
        title,
        files: stored.len(),
    })
}

fn republish(
    tx: &Transaction<'_>,
    id: &PressingId,
    req: &PublishRequest,
    stored: FileSet,
) -> Result<Published, PressError> {
    let live = live_version(tx, id)?;
    let next = check_base(live, req.base_version)?;
    let mut set = version_files(tx, id, live)?;
    for path in &req.remove {
        set.remove(path);
    }
    set.extend(stored);
    if !set.contains_key(INDEX) {
        return Err(missing_index());
    }
    let now = now_ms();
    insert_version(tx, id, next, &req.label, &req.author, &set, now)?;
    tx.execute(
        "UPDATE pressings SET title = COALESCE(?2, title), icon = COALESCE(?3, icon) WHERE id = ?1",
        (
            id.as_str(),
            req.title.as_deref().map(str::trim),
            req.icon.as_deref(),
        ),
    )?;
    let title = set_live(tx, id, next, now)?;
    Ok(Published {
        id: id.clone(),
        version: next,
        title,
        files: set.len(),
    })
}

/// The version after `live`, if `base` names it.
pub(crate) fn check_base(live: u32, base: Option<u32>) -> Result<u32, PressError> {
    match base {
        None => Err(PressError::MissingBase { live }),
        Some(base) if base != live => Err(PressError::Conflict { live }),
        Some(_) => Ok(live + 1),
    }
}

/// The live version of a pressing that is not deleted.
pub(crate) fn live_version(
    conn: &rusqlite::Connection,
    id: &PressingId,
) -> Result<u32, PressError> {
    conn.query_row(
        "SELECT live_version FROM pressings WHERE id = ?1 AND deleted_at_ms IS NULL",
        [id.as_str()],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(PressError::NotFound)
}

/// Single-row primary-key lookup of one file in a version (avoids loading all files of a version).
pub(crate) fn version_file(
    conn: &rusqlite::Connection,
    id: &PressingId,
    version: u32,
    path: &str,
) -> Result<Option<StoredFile>, PressError> {
    conn.query_row(
        "SELECT sha256, size, media_type FROM version_files
         WHERE pressing_id = ?1 AND number = ?2 AND path = ?3",
        (id.as_str(), version, path),
        |r| {
            Ok(StoredFile {
                sha256: r.get(0)?,
                size: r.get(1)?,
                media_type: r.get(2)?,
            })
        },
    )
    .optional()
    .map_err(PressError::from)
}

pub(crate) fn version_files(
    conn: &rusqlite::Connection,
    id: &PressingId,
    version: u32,
) -> Result<FileSet, PressError> {
    let mut stmt = conn.prepare(
        "SELECT path, sha256, size, media_type FROM version_files
         WHERE pressing_id = ?1 AND number = ?2",
    )?;
    let rows = stmt.query_map((id.as_str(), version), |r| {
        Ok((
            r.get(0)?,
            StoredFile {
                sha256: r.get(1)?,
                size: r.get(2)?,
                media_type: r.get(3)?,
            },
        ))
    })?;
    Ok(rows.collect::<Result<FileSet, _>>()?)
}

pub(crate) fn insert_version(
    tx: &Transaction<'_>,
    id: &PressingId,
    number: u32,
    label: &str,
    author: &str,
    set: &FileSet,
    now: i64,
) -> Result<(), PressError> {
    tx.execute(
        "INSERT INTO versions (pressing_id, number, label, author, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        (id.as_str(), number, label.trim(), author.trim(), now),
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO version_files (pressing_id, number, path, sha256, size, media_type)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (path, file) in set {
        insert.execute((
            id.as_str(),
            number,
            path,
            &file.sha256,
            file.size,
            &file.media_type,
        ))?;
    }
    Ok(())
}

/// Make `version` the live one and return the pressing's title.
pub(crate) fn set_live(
    tx: &Transaction<'_>,
    id: &PressingId,
    version: u32,
    now: i64,
) -> Result<String, PressError> {
    tx.execute(
        "UPDATE pressings SET live_version = ?2, updated_at_ms = ?3 WHERE id = ?1",
        (id.as_str(), version, now),
    )?;
    Ok(tx.query_row(
        "SELECT title FROM pressings WHERE id = ?1",
        [id.as_str()],
        |r| r.get(0),
    )?)
}
