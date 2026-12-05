//! Edits: text replacements in one file of a pressing, applied exactly or not at all.

use crate::files::{self, INDEX, MAX_FILE_BYTES, MAX_PAGE_BYTES};
use crate::publish::{self, StoredFile};
use crate::{Press, PressError, PressingId, Published, blobs, now_ms};
use rusqlite::TransactionBehavior;

/// The most bytes of `old_text` one edit call may carry, all edits together.
pub const MAX_OLD_TEXT_BYTES: usize = 64 * 1024;

/// One replacement: `old_text` must occur exactly once in the text as it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub old_text: String,
    pub new_text: String,
}

/// Why a list of edits could not be applied. `index` counts from 0, in the order given.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    #[error("edits[{index}]: old_text is empty; copy the text to replace from the file")]
    Empty { index: usize },
    #[error(
        "edits[{index}]: old_text was not found; read the file again and copy the text exactly, \
         as it stands after the edits before it"
    )]
    NotFound { index: usize },
    #[error(
        "edits[{index}]: old_text occurs {count} times; include more of the text around it so \
         it occurs once"
    )]
    Ambiguous { index: usize, count: usize },
    #[error("the old_text of all edits together is over 64 KiB; publish the file whole instead")]
    TooLarge,
}

impl recode_core::Coded for EditError {
    fn code(&self) -> &'static str {
        match self {
            Self::Empty { .. } => "pressings_edit_empty",
            Self::NotFound { .. } => "pressings_edit_not_found",
            Self::Ambiguous { .. } => "pressings_edit_ambiguous",
            Self::TooLarge => "pressings_edit_too_large",
        }
    }
}

/// An edit of one file, made against the live version.
#[derive(Clone, Debug)]
pub struct EditRequest {
    pub id: PressingId,
    pub base_version: u32,
    pub path: String,
    pub edits: Vec<Edit>,
    pub label: String,
    pub author: String,
}

/// Apply `edits` in order, each to the text as the ones before it left it.
pub fn apply_edits(text: &str, edits: &[Edit]) -> Result<String, EditError> {
    let old_bytes: usize = edits.iter().map(|e| e.old_text.len()).sum();
    if old_bytes > MAX_OLD_TEXT_BYTES {
        return Err(EditError::TooLarge);
    }
    let mut current = text.to_owned();
    for (index, edit) in edits.iter().enumerate() {
        if edit.old_text.is_empty() {
            return Err(EditError::Empty { index });
        }
        let starts = occurrences(&current, &edit.old_text);
        match starts.as_slice() {
            [] => return Err(EditError::NotFound { index }),
            [at] => current.replace_range(*at..*at + edit.old_text.len(), &edit.new_text),
            more => {
                return Err(EditError::Ambiguous {
                    index,
                    count: more.len(),
                });
            }
        }
    }
    Ok(current)
}

/// Every byte offset where `needle` starts in `hay`, overlapping ones included.
fn occurrences(hay: &str, needle: &str) -> Vec<usize> {
    // A match starts on a character boundary, and the next one can start no sooner than the
    // character after it.
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        found.push(from + pos);
        from += pos + step;
    }
    found
}

impl Press {
    /// Edit one text file and publish the result as a new version.
    pub fn edit(&self, req: EditRequest) -> Result<Published, PressError> {
        publish::check_text("author", &req.author, 1, publish::MAX_LABEL_CHARS)?;
        publish::check_text("label", &req.label, 0, publish::MAX_LABEL_CHARS)?;
        files::validate_path(&req.path)?;
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let live = publish::live_version(&tx, &req.id)?;
        let next = publish::check_base(live, Some(req.base_version))?;
        let mut set = publish::version_files(&tx, &req.id, live)?;
        let stored = set.get(&req.path).ok_or(PressError::NotFound)?;
        let bytes = std::fs::read(blobs::path(self.dir(), &stored.sha256))?;
        let text = text_of(&req.path, &bytes)?;
        let edited = apply_edits(text, &req.edits)?;
        check_edited(&req.path, &edited)?;
        let sha256 = blobs::put(self.dir(), edited.as_bytes())?;
        let media_type = stored.media_type.clone();
        set.insert(
            req.path.clone(),
            StoredFile {
                sha256,
                size: edited.len() as u64,
                media_type,
            },
        );
        let now = now_ms();
        publish::insert_version(&tx, &req.id, next, &req.label, &req.author, &set, now)?;
        let title = publish::set_live(&tx, &req.id, next, now)?;
        tx.commit()?;
        Ok(Published {
            id: req.id,
            version: next,
            title,
            files: set.len(),
        })
    }
}

/// The text of a stored file, or `NotText` when it is not UTF-8 or holds a NUL.
pub(crate) fn text_of<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str, PressError> {
    if !files::is_text(bytes) {
        return Err(PressError::NotText {
            path: path.to_owned(),
        });
    }
    std::str::from_utf8(bytes).map_err(|_| PressError::NotText {
        path: path.to_owned(),
    })
}

fn check_edited(path: &str, edited: &str) -> Result<(), PressError> {
    let limit = if path == INDEX {
        MAX_PAGE_BYTES
    } else {
        MAX_FILE_BYTES
    };
    if edited.len() > limit {
        return Err(PressError::TooLarge(format!(
            "after the edits {path} is {} bytes; the limit is {limit}",
            edited.len()
        )));
    }
    if path == INDEX && !files::reads_as_html(edited.as_bytes()) {
        return Err(PressError::NotHtml);
    }
    Ok(())
}
