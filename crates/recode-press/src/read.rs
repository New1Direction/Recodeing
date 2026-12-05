//! Reading: lists, details, text by line, files by path, and restoring an earlier version.

use crate::edit::text_of;
use crate::publish::{self, Kind};
use crate::{Press, PressError, PressingId, Published, blobs, now_ms};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::path::PathBuf;

/// The most pressings one list returns.
pub const MAX_LIST: usize = 200;
/// The most text one read returns.
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// One pressing, as lists show it.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub id: PressingId,
    pub title: String,
    pub icon: String,
    pub kind: Kind,
    pub version: u32,
    pub updated_at_ms: i64,
    pub delete_requested_by: Option<String>,
}

/// One file of a version.
#[derive(Clone, Debug, Serialize)]
pub struct FileInfo {
    pub path: String,
    pub size: u64,
    pub media_type: String,
}

/// One version.
#[derive(Clone, Debug, Serialize)]
pub struct VersionInfo {
    pub number: u32,
    pub label: String,
    pub author: String,
    pub created_at_ms: i64,
    pub files: Vec<FileInfo>,
}

/// A pressing and its versions, newest first.
#[derive(Clone, Debug, Serialize)]
pub struct Detail {
    pub summary: Summary,
    pub versions: Vec<VersionInfo>,
}

/// Which pressings to list. `query` keeps those whose title holds every word, in any case;
/// `deleted` lists the deleted ones instead of the others.
#[derive(Clone, Debug)]
pub struct ListFilter {
    pub query: Option<String>,
    pub kind: Option<Kind>,
    pub deleted: bool,
    pub limit: usize,
}

impl Default for ListFilter {
    fn default() -> Self {
        ListFilter {
            query: None,
            kind: None,
            deleted: false,
            limit: 50,
        }
    }
}

/// Some lines of a text file.
#[derive(Clone, Debug, Serialize)]
pub struct TextPart {
    pub version: u32,
    pub path: String,
    pub total_lines: usize,
    pub text: String,
    pub next_offset: Option<usize>,
}

/// Where a stored file's bytes are.
#[derive(Clone, Debug)]
pub struct FileRef {
    pub blob: PathBuf,
    pub media_type: String,
    pub size: u64,
}

const SUMMARY_COLUMNS: &str =
    "id, title, icon, kind, live_version, updated_at_ms, delete_requested_by";

fn summary_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Summary)> {
    let id: String = r.get(0)?;
    let kind: String = r.get(3)?;
    Ok((
        kind,
        Summary {
            id: PressingId::parse(&id).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
            })?,
            title: r.get(1)?,
            icon: r.get(2)?,
            kind: Kind::Page,
            version: r.get(4)?,
            updated_at_ms: r.get(5)?,
            delete_requested_by: r.get(6)?,
        },
    ))
}

fn with_kind((kind, summary): (String, Summary)) -> Result<Summary, PressError> {
    Ok(Summary {
        kind: Kind::parse(&kind)?,
        ..summary
    })
}

impl Press {
    /// Pressings, newest update first.
    pub fn list(&self, filter: &ListFilter) -> Result<Vec<Summary>, PressError> {
        let words: Vec<String> = filter
            .query
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM pressings
             WHERE (deleted_at_ms IS NOT NULL) = ?1 AND (?2 IS NULL OR kind = ?2)
             ORDER BY updated_at_ms DESC, id"
        ))?;
        let kind = filter.kind.map(Kind::as_str);
        let rows = stmt.query_map((filter.deleted, kind), summary_row)?;
        let mut found = Vec::new();
        for row in rows {
            let summary = with_kind(row?)?;
            let title = summary.title.to_lowercase();
            if words.iter().all(|word| title.contains(word.as_str())) {
                found.push(summary);
                if found.len() == filter.limit.clamp(1, MAX_LIST) {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// How many pressings are not deleted, of `kind` or of every kind.
    pub fn count(&self, kind: Option<Kind>) -> Result<usize, PressError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM pressings WHERE deleted_at_ms IS NULL AND (?1 IS NULL OR kind = ?1)",
            [kind.map(Kind::as_str)],
            |r| r.get(0),
        )?)
    }

    /// One pressing that is not deleted, with every version.
    pub fn get(&self, id: &PressingId) -> Result<Detail, PressError> {
        let conn = self.conn();
        let summary = alive(&conn, id)?;
        let mut stmt = conn.prepare(
            "SELECT number, label, author, created_at_ms FROM versions
             WHERE pressing_id = ?1 ORDER BY number DESC",
        )?;
        let rows = stmt.query_map([id.as_str()], |r| {
            Ok(VersionInfo {
                number: r.get(0)?,
                label: r.get(1)?,
                author: r.get(2)?,
                created_at_ms: r.get(3)?,
                files: Vec::new(),
            })
        })?;
        let mut versions = Vec::new();
        for row in rows {
            let version = row?;
            let files = publish::version_files(&conn, id, version.number)?
                .into_iter()
                .map(|(path, f)| FileInfo {
                    path,
                    size: f.size,
                    media_type: f.media_type,
                })
                .collect();
            versions.push(VersionInfo { files, ..version });
        }
        Ok(Detail { summary, versions })
    }

    /// Lines `offset..offset + limit` (counting from 1) of a text file, at most 256 KiB, cut at
    /// a line boundary. `version` defaults to the live one.
    pub fn read_text(
        &self,
        id: &PressingId,
        version: Option<u32>,
        path: &str,
        offset: usize,
        limit: usize,
    ) -> Result<TextPart, PressError> {
        if offset == 0 {
            return Err(PressError::Invalid("offset counts lines from 1".into()));
        }
        let version = match version {
            Some(v) => v,
            None => alive(&self.conn(), id)?.version,
        };
        let file = self.open_file(id, version, path)?;
        let bytes = std::fs::read(&file.blob)?;
        let text = text_of(path, &bytes)?;
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let (taken, next) = take_lines(&lines, offset, limit.max(1));
        Ok(TextPart {
            version,
            path: path.to_owned(),
            total_lines: lines.len(),
            text: taken,
            next_offset: next,
        })
    }

    /// Where one file of a version is. `NotFound` when the pressing is deleted.
    pub fn open_file(
        &self,
        id: &PressingId,
        version: u32,
        path: &str,
    ) -> Result<FileRef, PressError> {
        let conn = self.conn();
        alive(&conn, id)?;
        let stored = publish::version_files(&conn, id, version)?
            .remove(path)
            .ok_or(PressError::NotFound)?;
        Ok(FileRef {
            blob: blobs::path(self.dir(), &stored.sha256),
            media_type: stored.media_type,
            size: stored.size,
        })
    }

    /// A new version whose files are exactly those of `version`.
    pub fn restore(
        &self,
        id: &PressingId,
        version: u32,
        author: &str,
    ) -> Result<Published, PressError> {
        publish::check_text("author", author, 1, publish::MAX_LABEL_CHARS)?;
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let live = publish::live_version(&tx, id)?;
        if version == 0 || version > live {
            return Err(PressError::NotFound);
        }
        let set = publish::version_files(&tx, id, version)?;
        let next = live + 1;
        let now = now_ms();
        let label = format!("restored from v{version}");
        publish::insert_version(&tx, id, next, &label, author, &set, now)?;
        let title = publish::set_live(&tx, id, next, now)?;
        tx.commit()?;
        Ok(Published {
            id: id.clone(),
            version: next,
            title,
            files: set.len(),
        })
    }
}

/// The summary of a pressing that is not deleted.
fn alive(conn: &Connection, id: &PressingId) -> Result<Summary, PressError> {
    let row = conn
        .query_row(
            &format!(
                "SELECT {SUMMARY_COLUMNS} FROM pressings WHERE id = ?1 AND deleted_at_ms IS NULL"
            ),
            [id.as_str()],
            summary_row,
        )
        .optional()?
        .ok_or(PressError::NotFound)?;
    with_kind(row)
}

/// The text of `limit` lines from line `offset`, at most `MAX_READ_BYTES`, and the line to read
/// next if any remain. One line longer than the cap is cut at a character boundary, and the
/// next read starts at the line after it.
fn take_lines(lines: &[&str], offset: usize, limit: usize) -> (String, Option<usize>) {
    let mut text = String::new();
    let mut line = offset;
    while line <= lines.len() && line < offset + limit {
        let next = lines[line - 1];
        if text.len() + next.len() > MAX_READ_BYTES {
            if text.is_empty() {
                let mut cut = MAX_READ_BYTES;
                while !next.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.push_str(&next[..cut]);
                line += 1;
            }
            break;
        }
        text.push_str(next);
        line += 1;
    }
    let more = line <= lines.len();
    (text, more.then_some(line))
}
