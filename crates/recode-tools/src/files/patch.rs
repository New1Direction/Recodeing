//! Bounded exact replacements across existing files.
//!
//! All edits are prepared before the first write, but this is not a filesystem transaction.
//! Concurrent writers can race the checks; an interrupted or failed replacement can leave a
//! partial result. Do not automatically repeat an uncertain attempt.

use super::{
    check_path, count_diff_changes, normalized_file_path, open_read_file, read_open_content,
};
use crate::command::ExecutionOptions;
use recode_core::{Display, ToolOutput};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum number of distinct files in one patch.
// Gate approvals list at most eight write paths, so every requested path remains visible.
pub const PATCH_MAX_EDITS: usize = 8;
/// Maximum number of replacements across all files in one patch.
pub const PATCH_MAX_REPLACEMENTS: usize = 32;
/// Maximum bytes in any input file or replacement result (8 MiB).
pub const PATCH_MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum combined bytes of paths and replacement text in a call (1 MiB).
pub const PATCH_MAX_INPUT_BYTES: usize = 1024 * 1024;
/// Maximum bytes of the redacted diff body, excluding the truncation notice.
pub const PATCH_MAX_DIFF_BYTES: usize = 24 * 1024;
/// Default bytes returned from one page of a dry-run preview.
pub const PATCH_PREVIEW_DEFAULT_BYTES: usize = 8 * 1024;
/// Smallest page size: enough to include any single UTF-8 character.
pub const PATCH_PREVIEW_MIN_BYTES: usize = 4;
/// Format of the cryptographically bound, single-use preview review identity.
pub const PATCH_REVIEW_FORMAT: &str = "recode-patch-review@v4";
const PATCH_REVIEW_CACHE_MAX_ENTRIES: usize = 64;
const PATCH_REVIEW_TTL_SECS: u64 = 300;
const UNIFIED_DIFF_CONTEXT_LINES: u32 = 1;

static NEXT_REVIEW_NONCE: AtomicU64 = AtomicU64::new(1);

type PreImageHashes = BTreeMap<String, Option<[u8; 32]>>;

struct ReviewEntry {
    review_id: String,
    root: PathBuf,
    nonce: u64,
    created_at: Instant,
    consumed: bool,
    pre_image_hashes: PreImageHashes,
    patches_sha256: [u8; 32],
    edits_json: Value,
}

#[derive(Default)]
struct ReviewCache {
    entries: Vec<ReviewEntry>,
}

fn review_cache() -> &'static Mutex<ReviewCache> {
    static CACHE: OnceLock<Mutex<ReviewCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ReviewCache::default()))
}

fn next_review_nonce() -> u64 {
    let seq = NEXT_REVIEW_NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ nanos
}

impl ReviewCache {
    fn prune_expired(&mut self, now: Instant, ttl: Duration) {
        self.entries
            .retain(|entry| now.saturating_duration_since(entry.created_at) <= ttl);
    }

    fn store(&mut self, entry: ReviewEntry, now: Instant, ttl: Duration) {
        self.prune_expired(now, ttl);
        self.entries.retain(|e| e.review_id != entry.review_id);
        while self.entries.len() >= PATCH_REVIEW_CACHE_MAX_ENTRIES {
            if let Some(idx) = self.entries.iter().position(|e| e.consumed) {
                self.entries.remove(idx);
            } else {
                self.entries.remove(0);
            }
        }
        self.entries.push(entry);
    }

    fn lookup_edits(
        &mut self,
        id: &str,
        root: &Path,
        now: Instant,
        ttl: Duration,
    ) -> Result<Value, &'static str> {
        self.prune_expired(now, ttl);
        let Some(entry) = self.entries.iter().find(|e| e.review_id == id) else {
            return Err(
                "the review_id is unknown or expired; run patch(dry_run=true) for a fresh preview",
            );
        };
        if entry.root != root {
            return Err(
                "the review_id belongs to a different project directory; run patch(dry_run=true)",
            );
        }
        if entry.consumed {
            return Err(
                "this review_id was already used; run patch(dry_run=true) for a fresh preview",
            );
        }
        Ok(entry.edits_json.clone())
    }

    fn precheck(
        &mut self,
        id: &str,
        root: &Path,
        patches_sha256: [u8; 32],
        now: Instant,
        ttl: Duration,
    ) -> Result<(u64, PreImageHashes), &'static str> {
        self.prune_expired(now, ttl);
        let Some(entry) = self.entries.iter().find(|e| e.review_id == id) else {
            return Err(
                "the review_id is unknown or expired; run patch(dry_run=true) for a fresh preview",
            );
        };
        if entry.root != root {
            return Err(
                "the review_id belongs to a different project directory; run patch(dry_run=true)",
            );
        }
        if entry.consumed {
            return Err(
                "this review_id was already used; run patch(dry_run=true) for a fresh preview",
            );
        }
        if entry.patches_sha256 != patches_sha256 {
            return Err(
                "the patch edits do not match this review_id; run patch(dry_run=true) for a fresh preview",
            );
        }
        Ok((entry.nonce, entry.pre_image_hashes.clone()))
    }

    fn invalidate(&mut self, id: &str) {
        self.entries.retain(|e| e.review_id != id);
    }

    fn consume(
        &mut self,
        id: &str,
        root: &Path,
        patches_sha256: [u8; 32],
        now: Instant,
        ttl: Duration,
    ) -> Result<(), &'static str> {
        self.prune_expired(now, ttl);
        let Some(entry) = self.entries.iter_mut().find(|e| e.review_id == id) else {
            return Err(
                "the review_id is unknown or expired; run patch(dry_run=true) for a fresh preview",
            );
        };
        if entry.root != root || entry.patches_sha256 != patches_sha256 {
            return Err(
                "the review_id does not match the project or patch inputs; run patch(dry_run=true)",
            );
        }
        if entry.consumed {
            return Err(
                "this review_id was already used; run patch(dry_run=true) for a fresh preview",
            );
        }
        entry.consumed = true;
        Ok(())
    }
}

#[derive(Clone)]
struct Replacement {
    old: String,
    new: String,
    replace_all: bool,
}

enum EditKind {
    Update(Vec<Replacement>),
    Create(String),
    Delete,
}

struct Edit {
    relative: PathBuf,
    path: PathBuf,
    kind: EditKind,
}

pub(super) struct PreparedPatch {
    dry_run: bool,
    edits: Vec<Edit>,
    edits_json: Option<Value>,
    patches_sha256: [u8; 32],
    review_id: Option<String>,
    direct_pre_hashes: Option<PreImageHashes>,
    diff_offset: usize,
    diff_limit: usize,
    cache_error: Option<&'static str>,
}

enum CandidateKind {
    Update {
        original: String,
        updated: String,
        metadata: fs::Metadata,
        region_hashes: Vec<String>,
        region_snippets: Vec<String>,
    },
    Create {
        content: String,
    },
    Delete {
        original: String,
        metadata: fs::Metadata,
    },
}

struct Candidate {
    relative: PathBuf,
    path: PathBuf,
    kind: CandidateKind,
    diff: String,
}

fn contains_credential(text: &str) -> bool {
    !recode_tape::redact::redact_string(text).1.is_empty()
}

/// Whether replacing `spans` of `original` (giving `updated`) leaves every piece of credential-like
/// text exactly as it was. Redacting each whole file must give the same result as redacting only
/// the untouched stretches between edits: then no credential lies in, crosses or borders an edited
/// range, and joining an edit to its neighbours made none. Replacement text is refused on its own
/// if it holds any.
fn credential_text_kept(original: &str, updated: &str, spans: &[(usize, usize, String)]) -> bool {
    if !contains_credential(original) {
        return !contains_credential(updated);
    }
    let redact = |text: &str| recode_tape::redact::redact_string(text).0;
    let mut original_parts = String::with_capacity(original.len());
    let mut updated_parts = String::with_capacity(updated.len());
    let mut cursor = 0;
    for (start, end, adjusted) in spans {
        let kept = redact(&original[cursor..*start]);
        original_parts.push_str(&kept);
        original_parts.push_str(&original[*start..*end]);
        updated_parts.push_str(&kept);
        updated_parts.push_str(adjusted);
        cursor = *end;
    }
    let tail = redact(&original[cursor..]);
    original_parts.push_str(&tail);
    updated_parts.push_str(&tail);
    redact(original) == original_parts && redact(updated) == updated_parts
}

fn unsafe_path_text(text: &str) -> bool {
    text.chars().any(|ch| {
        ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

/// Compute the bounded UTF-8 pre-image SHA-256 hash of an unlinked project file for single-phase patch verification.
pub fn hash_file_for_patch(root: &Path, path: &Path) -> Option<[u8; 32]> {
    let file = open_read_file(root, path).ok()?;
    let content = read_open_content(file, PATCH_MAX_FILE_BYTES).ok()?;
    Some(recode_ffi::sha256(content.as_bytes()))
}

#[cfg(test)]
pub(super) fn prepare(input: &Value, root: &Path) -> Result<PreparedPatch, String> {
    prepare_with_direct(input, root, None)
}

pub(super) fn prepare_with_direct(
    input: &Value,
    root: &Path,
    read_hashes: Option<&HashMap<PathBuf, [u8; 32]>>,
) -> Result<PreparedPatch, String> {
    const ALLOWED_TOP_LEVEL: &[&str] =
        &["dry_run", "edits", "review_id", "diff_offset", "diff_limit"];
    let object = input.as_object().ok_or("input must be an object")?;
    let unexpected_top: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !ALLOWED_TOP_LEVEL.contains(key))
        .collect();
    if !unexpected_top.is_empty() {
        let mut msg = format!(
            "unexpected patch input field(s): {} (allowed top-level fields: dry_run, edits, review_id, diff_offset, diff_limit)",
            unexpected_top.join(", ")
        );
        if unexpected_top
            .iter()
            .any(|k| matches!(*k, "path" | "old_text" | "new_text" | "content" | "op"))
        {
            msg.push_str("; put per-file fields inside `edits: [{path, old_text, new_text}]`");
        }
        return Err(msg);
    }
    let dry_run = match object.get("dry_run") {
        None => true,
        Some(value) => value.as_bool().ok_or("dry_run must be a boolean")?,
    };
    let review_id = match object.get("review_id") {
        None => None,
        Some(Value::String(id))
            if id.len() == 64
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) =>
        {
            Some(id.clone())
        }
        _ => return Err("review_id must be 64 lowercase hexadecimal characters".into()),
    };
    let allow_direct_candidate =
        !dry_run && review_id.is_none() && read_hashes.is_some() && object.contains_key("edits");
    if !dry_run && review_id.is_none() && !allow_direct_candidate {
        return Err(
            "applying a patch (dry_run=false) requires review_id from a prior patch(dry_run=true) preview"
                .into(),
        );
    }
    if dry_run && !object.contains_key("edits") {
        return Err("dry_run=true requires an edits array".into());
    }
    if !dry_run && (object.contains_key("diff_offset") || object.contains_key("diff_limit")) {
        return Err("apply (dry_run=false) does not accept preview page fields".into());
    }
    let diff_offset = match object.get("diff_offset") {
        None => 0,
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or("diff_offset must be a non-negative integer")?,
    };
    if diff_offset > 0 && review_id.is_none() {
        return Err("a nonzero diff_offset requires a review_id".into());
    }
    let diff_limit = match object.get("diff_limit") {
        None => PATCH_PREVIEW_DEFAULT_BYTES,
        Some(value) => value
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|limit| (PATCH_PREVIEW_MIN_BYTES..=PATCH_MAX_DIFF_BYTES).contains(limit))
            .ok_or("diff_limit is outside the supported page size")?,
    };

    let edits_val = match object.get("edits") {
        Some(val) => val.clone(),
        None => {
            let Some(id) = &review_id else {
                return Err("edits array is required".into());
            };
            let lookup = {
                let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.lookup_edits(
                    id,
                    root,
                    Instant::now(),
                    Duration::from_secs(PATCH_REVIEW_TTL_SECS),
                )
            };
            match lookup {
                Ok(cached) => cached,
                Err(msg) => {
                    return Ok(PreparedPatch {
                        dry_run,
                        edits: Vec::new(),
                        edits_json: None,
                        patches_sha256: [0; 32],
                        review_id,
                        direct_pre_hashes: None,
                        diff_offset,
                        diff_limit,
                        cache_error: Some(msg),
                    });
                }
            }
        }
    };
    let entries = edits_val.as_array().ok_or("edits must be an array")?;
    let edits = parse_edits(entries, root)?;
    let direct_pre_hashes = if !dry_run && review_id.is_none() {
        let hashes = read_hashes.ok_or_else(|| {
            "applying a patch (dry_run=false) requires review_id from a prior patch(dry_run=true) preview"
                .to_owned()
        })?;
        let mut expected = BTreeMap::new();
        let mut unread = Vec::new();
        for edit in &edits {
            let label = safe_label(&edit.relative)?;
            match &edit.kind {
                EditKind::Create(_) => {
                    expected.insert(label, None);
                }
                EditKind::Update(_) => {
                    let hash = hashes
                        .get(&edit.path)
                        .or_else(|| hashes.get(&edit.relative))
                        .or_else(|| hashes.get(&root.join(&edit.relative)))
                        .copied();
                    match hash {
                        Some(hash) => {
                            expected.insert(label, Some(hash));
                        }
                        None => unread.push(label),
                    }
                }
                EditKind::Delete => {
                    return Err(
                        "delete edits require a preview review_id from patch(dry_run=true)".into(),
                    );
                }
            }
        }
        // Every unread file at once, so one round of reads is enough. A preview is not offered:
        // the agent refuses one of an unread file too.
        if !unread.is_empty() {
            return Err(format!(
                "read {} with read_file before patching, then send the same patch again; nothing was written",
                unread.join(", ")
            ));
        }
        Some(expected)
    } else {
        None
    };
    let patches_sha256 = compute_patches_sha256(&edits)?;
    Ok(PreparedPatch {
        dry_run,
        edits,
        edits_json: Some(edits_val),
        patches_sha256,
        review_id,
        direct_pre_hashes,
        diff_offset,
        diff_limit,
        cache_error: None,
    })
}

fn parse_edits(entries: &[Value], root: &Path) -> Result<Vec<Edit>, String> {
    if entries.is_empty() || entries.len() > PATCH_MAX_REPLACEMENTS {
        return Err(format!(
            "provide between 1 and {PATCH_MAX_EDITS} file edits"
        ));
    }
    let mut edits: Vec<Edit> = Vec::with_capacity(entries.len().min(PATCH_MAX_EDITS));
    let mut total = 0usize;
    let mut replacement_count = 0usize;
    for entry in entries {
        let object = entry.as_object().ok_or("each edit must be an object")?;
        let path = object
            .get("path")
            .ok_or("each edit needs a path")?
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("path must be a non-empty string")?;
        total = total
            .checked_add(path.len())
            .ok_or("patch input size overflowed")?;
        if total > PATCH_MAX_INPUT_BYTES {
            return Err(format!("patch input exceeds {PATCH_MAX_INPUT_BYTES} bytes"));
        }
        if unsafe_path_text(path) || contains_credential(path) {
            return Err("patch contains unsafe or credential-like text".into());
        }
        // Every refusal of this edit names its file; the path was checked above, so it is safe to show.
        let kind = parse_edit_kind(object, &mut total, &mut replacement_count)
            .map_err(|error| format!("`{path}`, {error}"))?;
        // An absolute path, or one with `..` steps, that ends inside the project names the same
        // file, as in the other file tools; `check_path` still refuses links.
        let relative = normalized_file_path(&super::project_relative(root, Path::new(path))?)?;
        let path = root.join(&relative);
        check_path(root, &path).map_err(|_| "a patch path cannot be used safely")?;
        if let Some(existing) = edits.iter_mut().find(|edit| edit.relative == relative) {
            match (&mut existing.kind, kind) {
                (EditKind::Update(prev), EditKind::Update(more)) => {
                    prev.extend(more);
                }
                _ => {
                    return Err("patch has conflicting operations for the same path".into());
                }
            }
        } else {
            if edits.len() >= PATCH_MAX_EDITS {
                return Err(format!("provide between 1 and {PATCH_MAX_EDITS} edits"));
            }
            edits.push(Edit {
                relative,
                path,
                kind,
            });
        }
    }
    Ok(edits)
}

/// What one edit does, from its fields after `path`. Its errors leave out the path; the caller
/// names it.
fn parse_edit_kind(
    object: &serde_json::Map<String, Value>,
    total: &mut usize,
    replacement_count: &mut usize,
) -> Result<EditKind, String> {
    let op = match object.get("op") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or("op must be update, create, or delete")?,
        ),
    };
    let allowed_keys = match op {
        Some("create") => &["path", "op", "content"][..],
        Some("delete") => &["path", "op"][..],
        Some("update") => &[
            "path",
            "op",
            "old_text",
            "new_text",
            "replace_all",
            "replacements",
        ][..],
        None if object.contains_key("content")
            && !object.contains_key("old_text")
            && !object.contains_key("new_text")
            && !object.contains_key("replacements") =>
        {
            &["path", "content"][..]
        }
        None => &[
            "path",
            "old_text",
            "new_text",
            "replace_all",
            "replacements",
        ][..],
        Some(_) => return Err("op must be update, create, or delete".into()),
    };
    let unexpected_edit: Vec<&str> = object
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed_keys.contains(key))
        .collect();
    if !unexpected_edit.is_empty() {
        return Err(format!(
            "unexpected patch edit field(s): {} (allowed fields for {}: {})",
            unexpected_edit.join(", "),
            op.unwrap_or("edit"),
            allowed_keys.join(", ")
        ));
    }
    let kind = if op == Some("create") || (op.is_none() && object.contains_key("content")) {
        let content = object
            .get("content")
            .and_then(Value::as_str)
            .ok_or("create edit needs a string content field")?;
        if content.len() > PATCH_MAX_FILE_BYTES {
            return Err(format!("created file exceeds {PATCH_MAX_FILE_BYTES} bytes"));
        }
        *total = total
            .checked_add(content.len())
            .ok_or("patch input size overflowed")?;
        if *total > PATCH_MAX_INPUT_BYTES {
            return Err(format!("patch input exceeds {PATCH_MAX_INPUT_BYTES} bytes"));
        }
        if content.contains('\0') {
            return Err("binary edit text is not supported".into());
        }
        if contains_credential(content) {
            return Err("patch contains unsafe or credential-like text".into());
        }
        EditKind::Create(content.to_owned())
    } else if op == Some("delete") {
        EditKind::Delete
    } else {
        let replacements = if object.contains_key("old_text")
            && object.contains_key("new_text")
            && !object.contains_key("replacements")
        {
            let replace_all = match object.get("replace_all") {
                None => false,
                Some(v) => v.as_bool().ok_or("replace_all must be a boolean")?,
            };
            vec![parse_replacement(
                &object["old_text"],
                &object["new_text"],
                replace_all,
                total,
            )?]
        } else if object.contains_key("replacements")
            && !object.contains_key("old_text")
            && !object.contains_key("new_text")
            && !object.contains_key("replace_all")
        {
            let entries = object["replacements"]
                .as_array()
                .ok_or("replacements must be an array")?;
            if entries.is_empty() || entries.len() > PATCH_MAX_REPLACEMENTS {
                return Err(format!(
                    "provide between 1 and {PATCH_MAX_REPLACEMENTS} replacements per file"
                ));
            }
            let mut replacements = Vec::with_capacity(entries.len());
            for (index, entry) in entries.iter().enumerate() {
                let replacement = entry
                    .as_object()
                    .ok_or("each replacement must be an object")?;
                if replacement
                    .keys()
                    .any(|k| !matches!(k.as_str(), "old_text" | "new_text" | "replace_all"))
                    || !replacement.contains_key("old_text")
                    || !replacement.contains_key("new_text")
                {
                    return Err(
                        "each replacement needs old_text and new_text (and optional replace_all)"
                            .into(),
                    );
                }
                let replace_all = match replacement.get("replace_all") {
                    None => false,
                    Some(v) => v.as_bool().ok_or("replace_all must be a boolean")?,
                };
                replacements.push(
                    parse_replacement(
                        &replacement["old_text"],
                        &replacement["new_text"],
                        replace_all,
                        total,
                    )
                    .map_err(|error| {
                        format!("replacement {} of {}: {error}", index + 1, entries.len())
                    })?,
                );
            }
            replacements
        } else {
            return Err(
                "each edit needs path and either old_text and new_text or replacements".into(),
            );
        };
        *replacement_count += replacements.len();
        if *replacement_count > PATCH_MAX_REPLACEMENTS {
            return Err(format!(
                "provide at most {PATCH_MAX_REPLACEMENTS} replacements in total"
            ));
        }
        EditKind::Update(replacements)
    };
    Ok(kind)
}

fn compute_patches_sha256(edits: &[Edit]) -> Result<[u8; 32], String> {
    let mut rows = Vec::with_capacity(edits.len());
    for edit in edits {
        let path = safe_label(&edit.relative)?;
        let row = match &edit.kind {
            EditKind::Update(reps) => json!([
                "update",
                path,
                reps.iter()
                    .map(|r| json!([&r.old, &r.new, r.replace_all]))
                    .collect::<Vec<_>>()
            ]),
            EditKind::Create(content) => json!(["create", path, content]),
            EditKind::Delete => json!(["delete", path]),
        };
        rows.push(row);
    }
    let encoded = serde_json::to_vec(&rows).map_err(|_| "cannot hash patch edits")?;
    Ok(recode_ffi::sha256(&encoded))
}

fn count_edit_operations(edits: &[Edit]) -> usize {
    edits
        .iter()
        .map(|edit| match &edit.kind {
            EditKind::Update(reps) => reps.len(),
            EditKind::Create(_) | EditKind::Delete => 1,
        })
        .sum()
}

fn parse_replacement(
    old: &Value,
    new: &Value,
    replace_all: bool,
    total: &mut usize,
) -> Result<Replacement, String> {
    let old = old
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("old_text must be a non-empty string")?;
    let new = new.as_str().ok_or("new_text must be a string")?;
    if old == new {
        return Err("old_text and new_text must differ".into());
    }
    *total = total
        .checked_add(old.len())
        .and_then(|n| n.checked_add(new.len()))
        .ok_or("patch input size overflowed")?;
    if *total > PATCH_MAX_INPUT_BYTES {
        return Err(format!("patch input exceeds {PATCH_MAX_INPUT_BYTES} bytes"));
    }
    if old.contains('\0') || new.contains('\0') {
        return Err("binary edit text is not supported".into());
    }
    if contains_credential(old) || contains_credential(new) {
        return Err("patch contains unsafe or credential-like text".into());
    }
    Ok(Replacement {
        old: old.to_owned(),
        new: new.to_owned(),
        replace_all,
    })
}

fn cancelled(options: &ExecutionOptions) -> bool {
    options
        .cancel
        .as_ref()
        .is_some_and(|cancel| cancel.is_cancelled())
}

fn safe_label(path: &Path) -> Result<String, String> {
    let text = path.to_str().ok_or("patch path is not UTF-8")?;
    crate::encode_display_text(text)
}

struct PreparedApply {
    candidates: Vec<Candidate>,
    preview_text: String,
    truncated: bool,
    added: u32,
    removed: u32,
    edit_count: usize,
}

impl PreparedPatch {
    pub(super) fn is_dry_run(&self) -> bool {
        self.dry_run
    }

    pub(super) fn paths(&self) -> Vec<PathBuf> {
        self.edits.iter().map(|edit| edit.path.clone()).collect()
    }

    pub(super) fn write_paths(&self) -> Vec<PathBuf> {
        if self.dry_run {
            Vec::new()
        } else {
            self.paths()
        }
    }

    pub(super) fn update_or_delete_paths(&self) -> Vec<PathBuf> {
        self.edits
            .iter()
            .filter(|edit| matches!(edit.kind, EditKind::Update(_) | EditKind::Delete))
            .map(|edit| edit.path.clone())
            .collect()
    }

    fn candidates(
        &self,
        root: &Path,
        options: &ExecutionOptions,
    ) -> Result<Vec<Candidate>, String> {
        let mut candidates = Vec::with_capacity(self.edits.len());
        #[cfg(unix)]
        let mut identities = Vec::with_capacity(self.edits.len());
        for edit in &self.edits {
            if cancelled(options) {
                return Err("patch cancelled before writing".into());
            }
            let label = safe_label(&edit.relative)?;
            check_path(root, &edit.path).map_err(|_| format!("cannot safely inspect {label}"))?;
            match &edit.kind {
                EditKind::Create(content) => {
                    match fs::symlink_metadata(&edit.path) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Ok(_) => return Err(format!("{label} already exists")),
                        Err(_) => return Err(format!("cannot inspect {label}")),
                    }
                    let diff =
                        recode_ffi::diff_unified(b"", content.as_bytes(), "/dev/null", "after")
                            .map_err(|_| format!("cannot prepare a diff for {label}"))?;
                    let diff = crate::redact_complete_output(&diff.text)?;
                    candidates.push(Candidate {
                        relative: edit.relative.clone(),
                        path: edit.path.clone(),
                        kind: CandidateKind::Create {
                            content: content.clone(),
                        },
                        diff,
                    });
                }
                EditKind::Delete => {
                    let (original, metadata) = open_checked_snapshot(
                        root,
                        &edit.path,
                        &label,
                        #[cfg(unix)]
                        &mut identities,
                    )?;
                    if contains_credential(&original) {
                        return Err(format!(
                            "{label} contains recognized credential-like text, and Recodeing does not delete such files; ask the user to delete it"
                        ));
                    }
                    let diff =
                        recode_ffi::diff_unified(original.as_bytes(), b"", "before", "/dev/null")
                            .map_err(|_| format!("cannot prepare a diff for {label}"))?;
                    let diff = crate::redact_complete_output(&diff.text)?;
                    candidates.push(Candidate {
                        relative: edit.relative.clone(),
                        path: edit.path.clone(),
                        kind: CandidateKind::Delete { original, metadata },
                        diff,
                    });
                }
                EditKind::Update(replacements) => {
                    let (original, metadata) = open_checked_snapshot(
                        root,
                        &edit.path,
                        &label,
                        #[cfg(unix)]
                        &mut identities,
                    )?;
                    // Locate every replacement in the same original snapshot. This forbids dependent
                    // edits and ensures the result does not change with the order of disjoint requests.
                    let mut spans: Vec<(usize, usize, String)> =
                        Vec::with_capacity(replacements.len());
                    for (index, replacement) in replacements.iter().enumerate() {
                        if cancelled(options) {
                            return Err("patch cancelled before writing".into());
                        }
                        let found = locate_replacement(&original, replacement, &label).map_err(
                            |error| match replacements.len() {
                                1 => error,
                                total => format!("replacement {} of {total}: {error}", index + 1),
                            },
                        )?;
                        spans.extend(found);
                    }
                    spans.sort_by_key(|item| item.0);
                    if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                        return Err(format!("replacement ranges overlap in {label}"));
                    }
                    let mut size = original.len();
                    for (start, end, adjusted) in &spans {
                        size = size
                            .checked_sub(end - start)
                            .and_then(|n| n.checked_add(adjusted.len()))
                            .ok_or("patched file size overflowed")?;
                    }
                    if size > PATCH_MAX_FILE_BYTES {
                        return Err(format!(
                            "patched {label} exceeds {PATCH_MAX_FILE_BYTES} bytes"
                        ));
                    }
                    let mut region_hashes = Vec::with_capacity(spans.len());
                    let mut region_snippets = Vec::with_capacity(spans.len());
                    let single_edit_at_start = spans.len() == 1 && spans[0].0 == 0;
                    let single_edit_at_end = spans.len() == 1 && spans[0].1 == original.len();
                    let mut updated = String::with_capacity(size);
                    let mut cursor = 0;
                    let mut lines = LineCounter::new();
                    for (start, end, adjusted) in &spans {
                        let (start, end) = (*start, *end);
                        let (ctx_start, ctx_end) = region_bounds_3_lines(&original, start, end);
                        region_hashes.push(hex::encode(recode_ffi::sha256(
                            &original.as_bytes()[ctx_start..ctx_end],
                        )));
                        region_snippets.push(format_region_lines(
                            &original,
                            ctx_start,
                            ctx_end,
                            lines.line_at(&original, ctx_start),
                            &label,
                        )?);
                        updated.push_str(&original[cursor..start]);
                        updated.push_str(adjusted);
                        cursor = end;
                    }
                    updated.push_str(&original[cursor..]);
                    if single_edit_at_start
                        && original.starts_with('\u{feff}')
                        && !updated.starts_with('\u{feff}')
                    {
                        updated.insert(0, '\u{feff}');
                    }
                    if single_edit_at_end && original.ends_with('\n') && !updated.ends_with('\n') {
                        updated.push_str(if original.ends_with("\r\n") {
                            "\r\n"
                        } else {
                            "\n"
                        });
                    }
                    if updated.len() > PATCH_MAX_FILE_BYTES {
                        return Err(format!(
                            "patched {label} exceeds {PATCH_MAX_FILE_BYTES} bytes"
                        ));
                    }
                    if updated == original {
                        return Err(format!("replacements would not change {label}"));
                    }
                    if !credential_text_kept(&original, &updated, &spans) {
                        return Err(format!(
                            "this edit would change, remove or add credential-like text in {label}; Recodeing never writes such text. Edit only the text around it and keep it exactly as it is"
                        ));
                    }
                    let diff = recode_ffi::diff_unified_with_context(
                        original.as_bytes(),
                        updated.as_bytes(),
                        "before",
                        "after",
                        UNIFIED_DIFF_CONTEXT_LINES,
                    )
                    .map_err(|_| format!("cannot prepare a diff for {label}"))?;
                    let diff = crate::redact_complete_output(&diff.text)?;
                    candidates.push(Candidate {
                        relative: edit.relative.clone(),
                        path: edit.path.clone(),
                        kind: CandidateKind::Update {
                            original,
                            updated,
                            metadata,
                            region_hashes,
                            region_snippets,
                        },
                        diff,
                    });
                }
            }
        }
        Ok(candidates)
    }

    fn precheck_and_prepare_apply(
        &self,
        root: &Path,
        options: &ExecutionOptions,
        preview_verb: &str,
    ) -> Result<PreparedApply, Box<ToolOutput>> {
        if cancelled(options) {
            return Err(Box::new(known_error(
                "patch cancelled before writing",
                true,
            )));
        }
        if let Some(reason) = self.cache_error {
            return Err(Box::new(known_error_code(
                reason,
                "patch_review_changed",
                false,
            )));
        }
        let now = Instant::now();
        let ttl = Duration::from_secs(PATCH_REVIEW_TTL_SECS);
        if self.review_id.is_none()
            && let Some(expected_pre_hashes) = &self.direct_pre_hashes
        {
            if cancelled(options) {
                return Err(Box::new(known_error(
                    "patch cancelled before writing",
                    true,
                )));
            }
            let actual_pre_hashes = disk_pre_image_hashes(root, &self.edits)
                .map_err(|msg| Box::new(known_error(msg, false)))?;
            if &actual_pre_hashes != expected_pre_hashes {
                let msg = match self.candidates(root, options) {
                    Ok(cands) => stale_review_error_message(&cands),
                    Err(_) => {
                        "a patch target changed externally since read_file; re-read the file or run patch(dry_run=true) first"
                            .into()
                    }
                };
                return Err(Box::new(known_error_code(
                    msg,
                    "patch_review_changed",
                    false,
                )));
            }
            let candidates = self
                .candidates(root, options)
                .map_err(|message| Box::new(known_error(message, cancelled(options))))?;
            for candidate in &candidates {
                if cancelled(options) {
                    return Err(Box::new(known_error(
                        "patch cancelled before writing",
                        true,
                    )));
                }
                if !unchanged(root, candidate) {
                    return Err(Box::new(known_error(
                        "a patch target changed or became unavailable; no files were written",
                        false,
                    )));
                }
            }
            let full = full_preview(&candidates, preview_verb).map_err(|_| {
                Box::new(known_error(
                    "cannot safely prepare the patch preview; no files were written",
                    false,
                ))
            })?;
            let (preview_text, truncated) = bound_preview(&full);
            let (added, removed) = count_diff_changes(&full);
            let edit_count = count_edit_operations(&self.edits);
            return Ok(PreparedApply {
                candidates,
                preview_text,
                truncated,
                added,
                removed,
                edit_count,
            });
        }
        let expected_id = self.review_id.as_deref().ok_or_else(|| {
            Box::new(known_error_code(
                "applying a patch requires a review_id from patch(dry_run=true)",
                "patch_review_unverified",
                false,
            ))
        })?;
        let (nonce, expected_pre_hashes) = {
            let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
            guard.precheck(expected_id, root, self.patches_sha256, now, ttl)
        }
        .map_err(|reason| Box::new(known_error_code(reason, "patch_review_changed", false)))?;

        if cancelled(options) {
            return Err(Box::new(known_error(
                "patch cancelled before writing",
                true,
            )));
        }
        let actual_pre_hashes = disk_pre_image_hashes(root, &self.edits)
            .map_err(|msg| Box::new(known_error(msg, false)))?;
        if actual_pre_hashes != expected_pre_hashes {
            let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
            guard.invalidate(expected_id);
            let msg = match self.candidates(root, options) {
                Ok(cands) => stale_review_error_message(&cands),
                Err(_) => {
                    "a patch target changed externally; review_id invalidated — run patch(dry_run=true) again".into()
                }
            };
            return Err(Box::new(known_error_code(
                msg,
                "patch_review_changed",
                false,
            )));
        }

        let candidates = self
            .candidates(root, options)
            .map_err(|message| Box::new(known_error(message, cancelled(options))))?;
        for candidate in &candidates {
            if cancelled(options) {
                return Err(Box::new(known_error(
                    "patch cancelled before writing",
                    true,
                )));
            }
            if !unchanged(root, candidate) {
                return Err(Box::new(known_error(
                    "a patch target changed or became unavailable; no files were written",
                    false,
                )));
            }
        }

        let actual = full_preview(&candidates, "Previewed")
            .and_then(|diff| self.review_identity_with_nonce(root, &candidates, &diff, nonce));
        match actual {
            Ok(actual) if actual == expected_id => {}
            Ok(_) => {
                let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.invalidate(expected_id);
                return Err(Box::new(known_error_code(
                    stale_review_error_message(&candidates),
                    "patch_review_changed",
                    false,
                )));
            }
            Err(_) => {
                return Err(Box::new(known_error_code(
                    "cannot verify the reviewed patch; no files were written",
                    "patch_review_unverified",
                    false,
                )));
            }
        }

        let full = full_preview(&candidates, preview_verb).map_err(|_| {
            Box::new(known_error(
                "cannot safely prepare the patch preview; no files were written",
                false,
            ))
        })?;
        let (preview_text, truncated) = bound_preview(&full);
        let (added, removed) = count_diff_changes(&full);
        let edit_count = count_edit_operations(&self.edits);

        {
            let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
            guard
                .consume(expected_id, root, self.patches_sha256, Instant::now(), ttl)
                .map_err(|reason| {
                    Box::new(known_error_code(reason, "patch_review_changed", false))
                })?;
        }
        Ok(PreparedApply {
            candidates,
            preview_text,
            truncated,
            added,
            removed,
            edit_count,
        })
    }

    pub(super) fn run(&self, root: &Path, options: &ExecutionOptions) -> ToolOutput {
        let PreparedApply {
            candidates,
            preview_text,
            truncated,
            added,
            removed,
            edit_count,
        } = match self.precheck_and_prepare_apply(root, options, "Updated") {
            Ok(ready) => ready,
            Err(err_output) => return *err_output,
        };
        let display_path = if candidates.len() == 1 {
            candidates[0].relative.display().to_string()
        } else {
            format!("{} files", candidates.len())
        };

        let mut rollback: Vec<RollbackEntry> = Vec::with_capacity(candidates.len());
        let mut written = 0usize;
        for candidate in &candidates {
            if cancelled(options) || !unchanged(root, candidate) {
                return rollback_or_unknown(
                    rollback,
                    written,
                    "a patch target changed or was cancelled; changes rolled back",
                    cancelled(options),
                );
            }
            match apply_candidate(root, candidate) {
                Ok(entry) => {
                    rollback.push(entry);
                    written += 1;
                }
                Err(_) => {
                    return rollback_or_unknown(
                        rollback,
                        written,
                        "patch failed during apply; earlier changes were rolled back",
                        false,
                    );
                }
            }
        }
        let verify = run_auto_verify(root, &candidates, options);
        let mut output_text = format!(
            "Applied {edit_count} edit(s) across {written} file(s) (+{added}/-{removed} lines)."
        );
        if truncated {
            output_text.push_str(" [diff truncated]");
        }
        if let Some(summary) = &verify.text {
            output_text.push_str("\n\n");
            output_text.push_str(summary);
        }
        let mut data =
            json!({"files_updated":written, "diff_truncated":truncated, "outcome_unknown":false});
        if let (Some(map), Some(v)) = (data.as_object_mut(), verify.data) {
            map.insert("auto_verify".into(), v);
        }
        ToolOutput::ok(output_text)
            .with_display(Display::Diff {
                path: display_path,
                unified: preview_text,
                added,
                removed,
            })
            .with_data(data)
    }

    pub(super) fn preview(&self, root: &Path, options: &ExecutionOptions) -> ToolOutput {
        let candidates = match self.candidates(root, options) {
            Ok(candidates) => candidates,
            Err(message) => return known_error(message, cancelled(options)),
        };
        for candidate in &candidates {
            if cancelled(options) {
                return known_error("preview cancelled; no file contents were written", true);
            }
            if !unchanged(root, candidate) {
                return known_error("a preview target changed or became unavailable", false);
            }
        }
        let diff = match full_preview(&candidates, "Previewed") {
            Ok(preview) => preview,
            Err(_) => return known_error("cannot safely prepare the patch preview", false),
        };
        let pre_image_hashes = match pre_image_hashes_from_candidates(&candidates) {
            Ok(hashes) => hashes,
            Err(err) => return known_error(err, false),
        };
        let now = Instant::now();
        let ttl = Duration::from_secs(PATCH_REVIEW_TTL_SECS);
        let review_id = if let Some(expected) = &self.review_id {
            let check = {
                let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.precheck(expected, root, self.patches_sha256, now, ttl)
            };
            let Ok((nonce, cached_pre_hashes)) = check else {
                return known_error_code(
                    "the reviewed patch or target changed; review it again",
                    "patch_review_changed",
                    false,
                );
            };
            if cached_pre_hashes != pre_image_hashes {
                let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.invalidate(expected);
                return known_error_code(
                    "the reviewed patch or target changed; review it again",
                    "patch_review_changed",
                    false,
                );
            }
            let Ok(recomputed) = self.review_identity_with_nonce(root, &candidates, &diff, nonce)
            else {
                return known_error("cannot safely bind the preview to its inputs", false);
            };
            if &recomputed != expected {
                let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.invalidate(expected);
                return known_error_code(
                    "the reviewed patch or target changed; review it again",
                    "patch_review_changed",
                    false,
                );
            }
            expected.clone()
        } else {
            let nonce = next_review_nonce();
            let id = match self.review_identity_with_nonce(root, &candidates, &diff, nonce) {
                Ok(id) => id,
                Err(_) => {
                    return known_error("cannot safely bind the preview to its inputs", false);
                }
            };
            if let Some(edits_json) = &self.edits_json {
                let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
                guard.store(
                    ReviewEntry {
                        review_id: id.clone(),
                        root: root.to_path_buf(),
                        nonce,
                        created_at: now,
                        consumed: false,
                        pre_image_hashes,
                        patches_sha256: self.patches_sha256,
                        edits_json: edits_json.clone(),
                    },
                    now,
                    ttl,
                );
            }
            id
        };
        if self.diff_offset >= diff.len() || !diff.is_char_boundary(self.diff_offset) {
            return known_error_code(
                "diff_offset is outside the preview or not on a UTF-8 boundary",
                "patch_preview_offset",
                false,
            );
        }
        let mut end = self
            .diff_offset
            .saturating_add(self.diff_limit)
            .min(diff.len());
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        let page = &diff[self.diff_offset..end];
        let next = (end < diff.len()).then_some(end);
        let truncated = self.diff_offset > 0 || next.is_some();
        let continuation = match next {
            Some(next) => format!("Next diff offset: {next} (supply this review ID)."),
            None => "No later diff page.".to_owned(),
        };
        let coverage = if truncated {
            "This page omits other diff bytes."
        } else {
            "This page contains the full diff."
        };
        ToolOutput::ok(format!(
            "No file contents were written.\nReview ID: {review_id}\nDiff bytes {}..{end} of {}. {coverage} {continuation}\n{page}",
            self.diff_offset, diff.len()
        ))
        .with_data(json!({"format":PATCH_REVIEW_FORMAT, "review_id":review_id,
                "files_previewed":candidates.len(), "diff_truncated":truncated,
                "diff_offset":self.diff_offset, "diff_end":end, "diff_total_bytes":diff.len(),
                "next_diff_offset":next, "diff_page":page,
                "authenticated":false, "outcome_unknown":false}))
    }

    #[cfg(unix)]
    fn review_identity_with_nonce(
        &self,
        root: &Path,
        candidates: &[Candidate],
        diff: &str,
        nonce: u64,
    ) -> Result<String, String> {
        use std::os::unix::fs::MetadataExt;

        let root = root.to_str().ok_or("project path is not UTF-8")?;
        if unsafe_path_text(root)
            || contains_credential(root)
            || self.edits.len() != candidates.len()
        {
            return Err("project path or review scope cannot be safely bound".into());
        }
        let mut rows = Vec::with_capacity(candidates.len());
        for (edit, candidate) in self.edits.iter().zip(candidates) {
            let path = candidate
                .relative
                .to_str()
                .ok_or("patch path is not UTF-8")?;
            let row = match (&edit.kind, &candidate.kind) {
                (
                    EditKind::Update(replacements),
                    CandidateKind::Update {
                        original,
                        metadata,
                        region_hashes,
                        ..
                    },
                ) => json!([
                    "update",
                    path,
                    replacements
                        .iter()
                        .map(|r| json!([r.old, r.new, r.replace_all]))
                        .collect::<Vec<_>>(),
                    hex::encode(recode_ffi::sha256(original.as_bytes())),
                    region_hashes,
                    metadata.dev(),
                    metadata.mode(),
                    metadata.uid(),
                    metadata.gid()
                ]),
                (EditKind::Create(_), CandidateKind::Create { content }) => {
                    json!(["create", path, content])
                }
                (EditKind::Delete, CandidateKind::Delete { original, metadata }) => json!([
                    "delete",
                    path,
                    hex::encode(recode_ffi::sha256(original.as_bytes())),
                    metadata.dev(),
                    metadata.mode(),
                    metadata.uid(),
                    metadata.gid()
                ]),
                _ => return Err("patch review target mismatch".into()),
            };
            rows.push(row);
        }
        let pre_hashes = pre_image_hashes_from_candidates(candidates)?;
        let pre_hashes_hex: BTreeMap<String, Option<String>> = pre_hashes
            .into_iter()
            .map(|(k, v)| (k, v.map(hex::encode)))
            .collect();
        let identity = json!([
            PATCH_REVIEW_FORMAT,
            root,
            nonce,
            hex::encode(self.patches_sha256),
            pre_hashes_hex,
            rows,
            diff
        ]);
        if !recode_tape::redact::scan(&identity).is_empty() {
            return Err("review input contains recognized credential-like text".into());
        }
        let encoded = serde_json::to_vec(&identity).map_err(|_| "cannot encode review identity")?;
        Ok(hex::encode(recode_ffi::sha256(&encoded)))
    }

    #[cfg(not(unix))]
    fn review_identity_with_nonce(
        &self,
        _root: &Path,
        _candidates: &[Candidate],
        _diff: &str,
        _nonce: u64,
    ) -> Result<String, String> {
        Err("bound patch reviews are supported only on Unix".into())
    }

    #[cfg(test)]
    fn run_with_writer(
        &self,
        root: &Path,
        options: &ExecutionOptions,
        mut write: impl FnMut(&Candidate) -> Result<(), String>,
    ) -> ToolOutput {
        let PreparedApply {
            candidates,
            truncated,
            added,
            removed,
            edit_count,
            ..
        } = match self.precheck_and_prepare_apply(root, options, "Updated") {
            Ok(ready) => ready,
            Err(err_output) => return *err_output,
        };
        let mut written = 0usize;
        for candidate in &candidates {
            if cancelled(options) || !unchanged(root, candidate) {
                return if written == 0 {
                    known_error(
                        "patch stopped before writing; inspect the targets",
                        cancelled(options),
                    )
                } else {
                    unknown_error(written)
                };
            }
            // Once a write is attempted, an I/O error cannot prove that nothing changed.
            if write(candidate).is_err() {
                return unknown_error(written);
            }
            written += 1;
        }
        let mut summary = format!(
            "Applied {edit_count} edit(s) across {written} file(s) (+{added}/-{removed} lines)."
        );
        if truncated {
            summary.push_str(" [diff truncated]");
        }
        ToolOutput::ok(summary).with_data(
            json!({"files_updated":written, "diff_truncated":truncated, "outcome_unknown":false}),
        )
    }
}

fn pre_image_hashes_from_candidates(candidates: &[Candidate]) -> Result<PreImageHashes, String> {
    let mut map = BTreeMap::new();
    for candidate in candidates {
        let label = safe_label(&candidate.relative)?;
        let hash = match &candidate.kind {
            CandidateKind::Update { original, .. } | CandidateKind::Delete { original, .. } => {
                Some(recode_ffi::sha256(original.as_bytes()))
            }
            CandidateKind::Create { .. } => None,
        };
        map.insert(label, hash);
    }
    Ok(map)
}

fn disk_pre_image_hashes(root: &Path, edits: &[Edit]) -> Result<PreImageHashes, String> {
    let mut map = BTreeMap::new();
    for edit in edits {
        let label = safe_label(&edit.relative)?;
        let entry = match &edit.kind {
            EditKind::Create(_) => match fs::symlink_metadata(&edit.path) {
                Ok(_) => Some([0u8; 32]),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(format!("cannot inspect {}", edit.relative.display())),
            },
            EditKind::Update(_) | EditKind::Delete => match fs::symlink_metadata(&edit.path) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(format!("cannot inspect {}", edit.relative.display())),
                Ok(_) => {
                    let file = open_read_file(root, &edit.path)?;
                    let content = read_open_content(file, PATCH_MAX_FILE_BYTES)?;
                    Some(recode_ffi::sha256(content.as_bytes()))
                }
            },
        };
        map.insert(label, entry);
    }
    Ok(map)
}

fn open_checked_snapshot(
    root: &Path,
    path: &Path,
    label: &str,
    #[cfg(unix)] identities: &mut Vec<(u64, u64)>,
) -> Result<(String, fs::Metadata), String> {
    let file = open_read_file(root, path)
        .map_err(|_| format!("cannot open {label} as an unlinked regular file"))?;
    let metadata = file
        .metadata()
        .map_err(|_| format!("cannot inspect {label}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o7000 != 0 {
            return Err(format!("{label} has unsupported special permission bits"));
        }
        let identity = (metadata.dev(), metadata.ino());
        if identities.contains(&identity) {
            return Err("two patch paths refer to the same file".into());
        }
        identities.push(identity);
    }
    if !attributes_clear(&file) {
        return Err(format!(
            "cannot safely preserve visible attributes or ACLs on {label}"
        ));
    }
    let original = read_open_content(file, PATCH_MAX_FILE_BYTES)
        .map_err(|_| format!("cannot read {label} as a bounded UTF-8 file"))?;
    Ok((original, metadata))
}

fn unchanged(root: &Path, candidate: &Candidate) -> bool {
    if check_path(root, &candidate.path).is_err() {
        return false;
    }
    match &candidate.kind {
        CandidateKind::Create { .. } => {
            matches!(
                fs::symlink_metadata(&candidate.path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
        }
        CandidateKind::Update {
            original, metadata, ..
        }
        | CandidateKind::Delete { original, metadata } => {
            let Ok(file) = open_read_file(root, &candidate.path) else {
                return false;
            };
            if !file
                .metadata()
                .is_ok_and(|current| same_metadata(&current, metadata))
                || !attributes_clear(&file)
            {
                return false;
            }
            read_open_content(file, PATCH_MAX_FILE_BYTES).is_ok_and(|current| &current == original)
        }
    }
}

#[cfg(unix)]
fn same_metadata(current: &fs::Metadata, expected: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    current.is_file()
        && current.dev() == expected.dev()
        && current.ino() == expected.ino()
        && current.nlink() == 1
        && current.mode() == expected.mode()
        && current.uid() == expected.uid()
        && current.gid() == expected.gid()
}

#[cfg(not(unix))]
fn same_metadata(current: &fs::Metadata, expected: &fs::Metadata) -> bool {
    current.is_file() && current.permissions().readonly() == expected.permissions().readonly()
}

#[cfg(unix)]
fn attributes_clear(file: &fs::File) -> bool {
    matches!(recode_ffi::file_has_visible_xattrs(file), Ok(false))
        && matches!(recode_ffi::file_has_acls(file), Ok(false))
}

#[cfg(not(unix))]
fn attributes_clear(_file: &fs::File) -> bool {
    false
}

fn full_preview(candidates: &[Candidate], verb: &str) -> Result<String, String> {
    let mut text = format!(
        "{verb} {} file(s) with exact replacements.\n",
        candidates.len()
    );
    for candidate in candidates {
        text.push_str(&format!(
            "\n{}\n{}",
            safe_label(&candidate.relative)?,
            candidate.diff
        ));
    }
    // Redact the complete preview before shortening it so truncation cannot expose a partial key.
    crate::redact_complete_output(&text)
}

fn bound_preview(text: &str) -> (String, bool) {
    let mut end = text.len().min(PATCH_MAX_DIFF_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < text.len();
    let mut preview = text[..end].to_owned();
    if truncated {
        preview.push_str("\n[diff truncated; inspect the files for all changes]");
    }
    (preview, truncated)
}

enum RollbackEntry {
    RemoveCreated {
        path: PathBuf,
        created_dirs: Vec<PathBuf>,
    },
    RestoreFile {
        path: PathBuf,
        content: String,
        permissions: fs::Permissions,
    },
}

fn ensure_parent_dirs(root: &Path, target: &Path) -> Result<Vec<PathBuf>, String> {
    let Some(parent) = target.parent() else {
        return Err("file has no parent directory".into());
    };
    let rel_parent = parent
        .strip_prefix(root)
        .map_err(|_| "parent is outside the project")?;
    let mut cur = root.to_path_buf();
    let mut created_dirs = Vec::new();
    for component in rel_parent.components() {
        cur.push(component);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err("parent path component is not a directory".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|_| "cannot create parent directory")?;
                created_dirs.push(cur.clone());
            }
            Err(_) => return Err("cannot inspect parent directory".into()),
        }
    }
    Ok(created_dirs)
}

fn create_new_file(root: &Path, path: &Path, content: &str) -> Result<Vec<PathBuf>, String> {
    let created_dirs = ensure_parent_dirs(root, path)?;
    let result = (|| {
        check_path(root, path)?;
        let parent = path.parent().ok_or("file has no parent directory")?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|_| "cannot create temporary file")?;
        if !attributes_clear(temporary.as_file()) {
            return Err("cannot safely preserve temporary file attributes".into());
        }
        temporary
            .write_all(content.as_bytes())
            .map_err(|_| "cannot write temporary file")?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|_| "cannot sync temporary file")?;
        temporary
            .persist_noclobber(path)
            .map_err(|_| "cannot persist newly created target".into())
    })();
    if let Err(err) = result {
        for dir in created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
        return Err(err);
    }
    Ok(created_dirs)
}

fn write_snapshot_file(
    path: &Path,
    content: &str,
    permissions: fs::Permissions,
) -> Result<(), String> {
    let parent = path.parent().ok_or("file has no parent directory")?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "cannot create temporary file")?;
    temporary
        .write_all(content.as_bytes())
        .map_err(|_| "cannot write temporary file")?;
    temporary
        .as_file()
        .set_permissions(permissions)
        .map_err(|_| "cannot preserve permissions")?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| "cannot sync temporary file")?;
    temporary
        .persist(path)
        .map_err(|_| "cannot persist restored file")?;
    Ok(())
}

fn apply_candidate(root: &Path, candidate: &Candidate) -> Result<RollbackEntry, String> {
    match &candidate.kind {
        CandidateKind::Create { content } => {
            let created_dirs = create_new_file(root, &candidate.path, content)?;
            Ok(RollbackEntry::RemoveCreated {
                path: candidate.path.clone(),
                created_dirs,
            })
        }
        CandidateKind::Update {
            original,
            updated,
            metadata,
            ..
        } => {
            write_existing_parts(root, &candidate.path, original, updated, metadata)?;
            Ok(RollbackEntry::RestoreFile {
                path: candidate.path.clone(),
                content: original.clone(),
                permissions: metadata.permissions(),
            })
        }
        CandidateKind::Delete { original, metadata } => {
            fs::remove_file(&candidate.path).map_err(|_| "cannot delete target file")?;
            Ok(RollbackEntry::RestoreFile {
                path: candidate.path.clone(),
                content: original.clone(),
                permissions: metadata.permissions(),
            })
        }
    }
}

fn rollback_or_unknown(
    rollback: Vec<RollbackEntry>,
    written: usize,
    message: &str,
    is_cancelled: bool,
) -> ToolOutput {
    if rollback.is_empty() {
        return known_error(message, is_cancelled);
    }
    for entry in rollback.into_iter().rev() {
        let step = match entry {
            RollbackEntry::RemoveCreated { path, created_dirs } => {
                if fs::remove_file(&path).is_err() {
                    return unknown_error(written);
                }
                for dir in created_dirs.iter().rev() {
                    let _ = fs::remove_dir(dir);
                }
                Ok(())
            }
            RollbackEntry::RestoreFile {
                path,
                content,
                permissions,
            } => write_snapshot_file(&path, &content, permissions),
        };
        if step.is_err() {
            return unknown_error(written);
        }
    }
    known_error(message, is_cancelled)
}

#[cfg(test)]
fn write_existing(root: &Path, candidate: &Candidate) -> Result<(), String> {
    match &candidate.kind {
        CandidateKind::Update {
            original,
            updated,
            metadata,
            ..
        } => write_existing_parts(root, &candidate.path, original, updated, metadata),
        _ => Err("write_existing only supports update candidates".into()),
    }
}

fn write_existing_parts(
    root: &Path,
    path: &Path,
    original: &str,
    updated: &str,
    expected_metadata: &fs::Metadata,
) -> Result<(), String> {
    let parent = path.parent().ok_or("file has no parent")?;
    let metadata = fs::symlink_metadata(path).map_err(|_| "cannot inspect target")?;
    if !same_metadata(&metadata, expected_metadata) {
        return Err("target metadata changed".into());
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "cannot create temporary file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let temp_metadata = temporary
            .as_file()
            .metadata()
            .map_err(|_| "cannot inspect temporary file")?;
        if temp_metadata.uid() != metadata.uid() || temp_metadata.gid() != metadata.gid() {
            return Err("cannot preserve ownership".into());
        }
    }
    if !attributes_clear(temporary.as_file()) {
        return Err("cannot safely preserve temporary file attributes".into());
    }
    temporary
        .write_all(updated.as_bytes())
        .map_err(|_| "cannot write temporary file")?;
    temporary
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(|_| "cannot preserve permissions")?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| "cannot sync temporary file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let temp_metadata = temporary
            .as_file()
            .metadata()
            .map_err(|_| "cannot inspect temporary file")?;
        if temp_metadata.uid() != metadata.uid()
            || temp_metadata.gid() != metadata.gid()
            || temp_metadata.mode() != metadata.mode()
        {
            return Err("cannot preserve target ownership or mode".into());
        }
    }
    let current_ok = check_path(root, path).is_ok()
        && open_read_file(root, path).is_ok_and(|file| {
            file.metadata()
                .is_ok_and(|cur| same_metadata(&cur, expected_metadata))
                && attributes_clear(&file)
                && read_open_content(file, PATCH_MAX_FILE_BYTES).is_ok_and(|cur| cur == original)
        });
    if !attributes_clear(temporary.as_file()) || !current_ok {
        return Err("target or temporary file changed".into());
    }
    temporary
        .persist(path)
        .map_err(|_| "cannot replace target")?;
    Ok(())
}

pub(super) struct AutoVerifyResult {
    pub(super) text: Option<String>,
    pub(super) data: Option<Value>,
}

fn shell_quote_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut quoted = String::with_capacity(raw.len() + 2);
    quoted.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

fn extract_command_diagnostics(raw: &str) -> String {
    let body = raw
        .split_once("--- stdout ---\n")
        .map(|(_, rest)| rest)
        .unwrap_or(raw);
    let mut lines = Vec::new();
    for part in body.split("\n--- stderr ---\n") {
        let trimmed = part.trim();
        if !trimmed.is_empty()
            && trimmed != "[output omitted because capture was incomplete before secret redaction]"
        {
            lines.push(trimmed);
        }
    }
    let joined = lines.join("\n");
    const MAX_DIAG_BYTES: usize = 4096;
    if joined.len() <= MAX_DIAG_BYTES {
        return joined;
    }
    let mut cut = MAX_DIAG_BYTES;
    while !joined.is_char_boundary(cut) {
        cut -= 1;
    }
    format!(
        "{}\n[auto-verify diagnostics truncated at 4 KiB]",
        &joined[..cut]
    )
}

fn run_single_auto_check(
    kind: &str,
    command: &str,
    root: &Path,
    options: &ExecutionOptions,
) -> Option<(String, bool, Option<String>)> {
    let mut check_options = options.clone();
    check_options.skip_shell_change_report = true;
    let out = crate::command::run_command(command, root, root, 8_000, &check_options);
    let timed_out = out.data.get("timed_out").and_then(Value::as_bool) == Some(true);
    let exit_code = out.data.get("exit_code").and_then(Value::as_i64);
    let outcome_unknown = out.data.get("outcome_unknown").and_then(Value::as_bool) == Some(true);
    if timed_out || outcome_unknown || exit_code == Some(127) {
        return None;
    }
    if !out.is_error {
        return Some((kind.to_owned(), true, None));
    }
    let text = out.text();
    let diag = extract_command_diagnostics(&text);
    if kind == "rust" && (diag.contains("--offline") || diag.contains("as a cache miss")) {
        return None;
    }
    let msg = if diag.is_empty() {
        format!("exit code {}", exit_code.unwrap_or(-1))
    } else {
        diag
    };
    Some((kind.to_owned(), false, Some(msg)))
}

fn run_auto_verify(
    root: &Path,
    candidates: &[Candidate],
    options: &ExecutionOptions,
) -> AutoVerifyResult {
    let relative_paths: Vec<PathBuf> = candidates
        .iter()
        .filter(|candidate| !matches!(candidate.kind, CandidateKind::Delete { .. }))
        .map(|candidate| candidate.relative.clone())
        .collect();
    run_auto_verify_paths(root, &relative_paths, options)
}

pub(super) fn run_auto_verify_paths(
    root: &Path,
    relative_paths: &[PathBuf],
    options: &ExecutionOptions,
) -> AutoVerifyResult {
    if options.booth == crate::Booth::Vm
        || (options.booth == crate::Booth::Required && options.launcher.is_none())
    {
        return AutoVerifyResult {
            text: None,
            data: None,
        };
    }
    let mut py_files = Vec::new();
    let mut js_files = Vec::new();
    let mut ts_files = Vec::new();
    let mut go_dirs = std::collections::BTreeSet::new();
    let mut has_rs = false;
    for relative in relative_paths {
        let Some(ext) = relative.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if ext == "py" && py_files.len() < 8 {
            py_files.push(shell_quote_path(relative));
        } else if matches!(ext, "js" | "mjs" | "cjs") && js_files.len() < 8 {
            js_files.push(shell_quote_path(relative));
        } else if matches!(ext, "ts" | "tsx") && ts_files.len() < 8 {
            ts_files.push(shell_quote_path(relative));
        } else if ext == "go" && go_dirs.len() < 4 {
            let dir = relative
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty() && *s != ".")
                .map(|s| format!("./{}", s.replace('\\', "/")))
                .unwrap_or_else(|| ".".to_string());
            go_dirs.insert(shell_quote_path(Path::new(&dir)));
        } else if ext == "rs" {
            has_rs = true;
        }
    }
    let mut checks = Vec::new();
    if !py_files.is_empty() {
        let joined_py = py_files.join(" ");
        let cmd = format!(
            "python3 -B -c 'import ast, sys\nfor p in sys.argv[1:]:\n    with open(p, \"rb\") as f:\n        ast.parse(f.read(), p)' {joined_py}"
        );
        if let Some(res) = run_single_auto_check("python", &cmd, root, options) {
            let py_ok = res.1;
            checks.push(res);
            if py_ok {
                let ruff_cmd =
                    format!("ruff check --select F821,F401 --output-format concise {joined_py}");
                if let Some(ruff_res) =
                    run_single_auto_check("python-ruff", &ruff_cmd, root, options)
                {
                    checks.push(ruff_res);
                }
            }
        }
    }
    if !js_files.is_empty() {
        let cmd = js_files
            .iter()
            .map(|p| format!("node --check {p}"))
            .collect::<Vec<_>>()
            .join(" && ");
        if let Some(res) = run_single_auto_check("javascript", &cmd, root, options) {
            checks.push(res);
        }
    }
    if !ts_files.is_empty() && root.join("tsconfig.json").is_file() {
        let cmd = "if [ -x ./node_modules/.bin/tsc ]; then ./node_modules/.bin/tsc --noEmit --pretty false; else tsc --noEmit --pretty false; fi";
        if let Some(res) = run_single_auto_check("typescript", cmd, root, options) {
            checks.push(res);
        }
    }
    if !go_dirs.is_empty() && root.join("go.mod").is_file() {
        let pkgs: Vec<String> = go_dirs.into_iter().collect();
        let cmd = format!("go vet {}", pkgs.join(" "));
        if let Some(res) = run_single_auto_check("go", &cmd, root, options) {
            checks.push(res);
        }
    }
    if has_rs && root.join("Cargo.toml").is_file() {
        let packages = detect_touched_cargo_packages(root, relative_paths);
        let cmd = if (1..=4).contains(&packages.len()) {
            let pkg_flags = packages
                .iter()
                .map(|pkg| format!("-p {pkg}"))
                .collect::<Vec<_>>()
                .join(" ");
            format!("cargo check {pkg_flags} --quiet --offline --message-format=short")
        } else {
            "cargo check --quiet --offline --message-format=short".to_string()
        };
        if let Some(res) = run_single_auto_check("rust", &cmd, root, options) {
            checks.push(res);
        }
    }

    let mut direct_dependents = std::collections::BTreeSet::new();
    if !relative_paths.is_empty()
        && relative_paths.len() <= 4
        && let Ok(graph) = crate::graph::build_code_graph(root, root, None, 250, options)
    {
        let touched_norm: std::collections::HashSet<String> = relative_paths
            .iter()
            .filter_map(|p| p.to_str().map(|s| s.replace('\\', "/")))
            .collect();
        for edge in &graph.edges {
            if touched_norm.contains(&edge.to) && !touched_norm.contains(&edge.from) {
                direct_dependents.insert(edge.from.clone());
                if direct_dependents.len() >= 6 {
                    break;
                }
            }
        }
    }

    if checks.is_empty() && direct_dependents.is_empty() {
        return AutoVerifyResult {
            text: None,
            data: None,
        };
    }
    let mut ok_kinds = Vec::new();
    let mut sections = Vec::new();
    let mut report = Vec::new();
    for (kind, passed, diag) in checks {
        if passed {
            ok_kinds.push(kind.clone());
            report.push(json!({"check": kind, "ok": true}));
        } else {
            let text = diag.unwrap_or_default();
            sections.push(format!("Auto-verify diagnostics ({kind}):\n{text}"));
            report.push(json!({"check": kind, "ok": false, "diagnostics": text}));
        }
    }
    if !ok_kinds.is_empty() {
        sections.insert(0, format!("Auto-verify: ok ({})", ok_kinds.join(", ")));
    }
    if !direct_dependents.is_empty() {
        let deps_list: Vec<String> = direct_dependents.into_iter().collect();
        sections.push(format!(
            "Impact hint: direct dependents: {} (run code_impact or targeted tests)",
            deps_list.join(", ")
        ));
    }
    AutoVerifyResult {
        text: Some(sections.join("\n\n")),
        data: if report.is_empty() {
            None
        } else {
            Some(Value::Array(report))
        },
    }
}

fn detect_touched_cargo_packages(root: &Path, relative_paths: &[PathBuf]) -> Vec<String> {
    let Ok(root_manifest) = std::fs::read_to_string(root.join("Cargo.toml")) else {
        return Vec::new();
    };
    if !root_manifest
        .lines()
        .any(|line| line.trim() == "[workspace]")
    {
        return Vec::new();
    }
    let mut packages = std::collections::BTreeSet::new();
    for relative in relative_paths {
        if relative.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let abs = root.join(relative);
        let mut cursor = abs.parent();
        while let Some(dir) = cursor {
            if !dir.starts_with(root) {
                break;
            }
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file()
                && let Ok(text) = std::fs::read_to_string(&manifest)
                && let Some(pkg) = parse_cargo_package_name(&text)
            {
                packages.insert(pkg);
                break;
            }
            if dir == root {
                break;
            }
            cursor = dir.parent();
        }
    }
    packages.into_iter().collect()
}

fn parse_cargo_package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for raw in manifest.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package
            && let Some((key, val)) = line.split_once('=')
            && key.trim() == "name"
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
            if !cleaned.is_empty()
                && cleaned
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn known_error(message: impl Into<String>, cancelled: bool) -> ToolOutput {
    known_error_code(message, "patch_not_applied", cancelled)
}

fn known_error_code(message: impl Into<String>, code: &str, cancelled: bool) -> ToolOutput {
    ToolOutput::error(message)
        .with_data(json!({"error":code, "cancelled":cancelled, "outcome_unknown":false}))
}

fn unknown_error(written: usize) -> ToolOutput {
    ToolOutput::error("patch stopped after files may have changed; inspect the project before retrying")
        .with_data(json!({"error":"patch_outcome_unknown", "files_confirmed_written":written, "outcome_unknown":true}))
}

/// Where one replacement applies in `original`: every match for `replace_all`, else the one
/// region it names. Its errors leave out which replacement it was; the caller adds that.
fn locate_replacement(
    original: &str,
    replacement: &Replacement,
    label: &str,
) -> Result<Vec<(usize, usize, String)>, String> {
    if !replacement.replace_all {
        return Ok(vec![locate_single_replacement(
            original,
            replacement,
            label,
        )?]);
    }
    let mut spans = Vec::new();
    for (start, matched) in original.match_indices(&replacement.old) {
        if spans.len() >= 10_000 {
            return Err(format!(
                "replace_all exceeded 10000 matches in {label}; use more specific old_text"
            ));
        }
        let adjusted = preserve_line_endings(original, &replacement.new)?;
        spans.push((start, start + matched.len(), adjusted));
    }
    if spans.is_empty() {
        return Err(no_match_error(original, &replacement.old, label, true));
    }
    Ok(spans)
}

fn locate_single_replacement(
    original: &str,
    replacement: &Replacement,
    label: &str,
) -> Result<(usize, usize, String), String> {
    let located = match recode_ffi::locate(
        original.as_bytes(),
        replacement.old.as_bytes(),
        recode_ffi::LocateRung::Indentation,
    ) {
        Ok(located) => located,
        Err(_) => {
            let Some(start) = original.find(&replacement.old) else {
                return Err(no_match_error(original, &replacement.old, label, false));
            };
            let first_char = replacement
                .old
                .chars()
                .next()
                .ok_or("old_text is empty")?
                .len_utf8();
            if original[start + first_char..].contains(&replacement.old) {
                return Err(format!(
                    "old_text matched more than once in {label}; provide more surrounding context"
                ));
            }
            let adjusted = preserve_line_endings(original, &replacement.new)?;
            return Ok((start, start + replacement.old.len(), adjusted));
        }
    };
    if located.matches.is_empty() {
        return Err(no_match_error(original, &replacement.old, label, false));
    }
    if located.matches.len() > 1 {
        return Err(format_ambiguous_matches(original, &located.matches, label)?);
    }
    let found = &located.matches[0];
    let overlap = if located.rung == recode_ffi::LocateRung::Exact {
        has_overlapping_exact_match(original, &replacement.old, found)?
    } else {
        has_overlapping_match(original, &replacement.old, found, located.rung)?
    };
    if overlap {
        return Err(format!(
            "old_text matched more than one overlapping place in {label} (starting at line {}); provide more context",
            found.line_start
        ));
    }
    if !original.is_char_boundary(found.start) || !original.is_char_boundary(found.end) {
        return Err("the text locator returned an invalid UTF-8 boundary".into());
    }
    let adjusted = if located.rung == recode_ffi::LocateRung::Indentation {
        add_indent(
            &replacement.new,
            located.indent_delta.as_deref().unwrap_or_default(),
        )?
    } else {
        replacement.new.clone()
    };
    let adjusted = preserve_line_endings(original, &adjusted)?;
    Ok((found.start, found.end, adjusted))
}

fn has_overlapping_exact_match(
    original: &str,
    old_text: &str,
    found: &recode_ffi::Match,
) -> Result<bool, String> {
    let next_byte = found.start + 1;
    if next_byte >= found.end {
        return Ok(false);
    }
    let window_end = found
        .end
        .saturating_add(old_text.len().saturating_sub(1))
        .min(original.len());
    let later = recode_ffi::locate_exact(
        &original.as_bytes()[next_byte..window_end],
        old_text.as_bytes(),
    )
    .map_err(|error| format!("cannot check overlapping matches: {error}"))?;
    Ok(later
        .first()
        .is_some_and(|other| next_byte + other.start < found.end))
}

fn has_overlapping_match(
    original: &str,
    old_text: &str,
    found: &recode_ffi::Match,
    rung: recode_ffi::LocateRung,
) -> Result<bool, String> {
    let bytes = original.as_bytes();
    let Some(relative) = bytes[found.start..found.end]
        .iter()
        .position(|byte| *byte == b'\n')
    else {
        return Ok(false);
    };
    let next_line = found.start + relative + 1;
    if next_line >= found.end {
        return Ok(false);
    }
    let later = recode_ffi::locate(&bytes[next_line..], old_text.as_bytes(), rung)
        .map_err(|error| format!("cannot check overlapping matches: {error}"))?;
    Ok(later
        .matches
        .first()
        .is_some_and(|other| next_line + other.start < found.end))
}

fn add_indent(text: &str, indent: &str) -> Result<String, String> {
    let mut result = String::new();
    for line in text.split_inclusive('\n') {
        let has_content = line
            .trim_end_matches(['\r', '\n'])
            .bytes()
            .any(|byte| !matches!(byte, b' ' | b'\t'));
        let extra = if has_content { indent.len() } else { 0 };
        if result
            .len()
            .checked_add(extra)
            .and_then(|size| size.checked_add(line.len()))
            .is_none_or(|size| size > PATCH_MAX_FILE_BYTES)
        {
            return Err(format!(
                "indented replacement exceeds the {PATCH_MAX_FILE_BYTES}-byte limit"
            ));
        }
        if has_content {
            result.push_str(indent);
        }
        result.push_str(line);
    }
    Ok(result)
}

fn preserve_line_endings(original: &str, replacement: &str) -> Result<String, String> {
    if !replacement.contains('\n') {
        return Ok(replacement.into());
    }
    let mut lf = false;
    let mut crlf = false;
    for (index, byte) in original.bytes().enumerate() {
        if byte == b'\n' {
            if index > 0 && original.as_bytes()[index - 1] == b'\r' {
                crlf = true;
            } else {
                lf = true;
            }
        }
    }
    if lf && crlf {
        return Err("multiline edits are not supported in files with mixed line endings".into());
    }
    if !lf && !crlf {
        return Ok(replacement.into());
    }
    let normalized = replacement.replace("\r\n", "\n");
    if crlf {
        Ok(normalized.replace('\n', "\r\n"))
    } else {
        Ok(normalized)
    }
}

fn region_bounds_3_lines(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let line_start = bytes[..start]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |pos| pos + 1);
    let mut ctx_start = line_start;
    for _ in 0..3 {
        if ctx_start == 0 {
            break;
        }
        let prev_end = ctx_start - 1;
        ctx_start = bytes[..prev_end]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |pos| pos + 1);
    }
    let mut ctx_end = bytes[end..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(text.len(), |rel| end + rel + 1);
    for _ in 0..3 {
        if ctx_end >= text.len() {
            break;
        }
        ctx_end = bytes[ctx_end..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |rel| ctx_end + rel + 1);
    }
    (ctx_start, ctx_end)
}

fn format_numbered_line_range(
    text: &str,
    line_start: usize,
    line_end: usize,
    label: &str,
) -> Result<String, String> {
    let total_lines = text.lines().count().max(1);
    let first = line_start.max(1).min(total_lines);
    let last = line_end.max(first).min(total_lines);
    format_numbered_lines(
        text.lines().skip(first - 1).take(last - first + 1),
        first,
        label,
    )
}

/// Numbered, redacted lines for a preview; `first` is the first line's number.
fn format_numbered_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    first: usize,
    label: &str,
) -> Result<String, String> {
    let mut out = String::new();
    let mut byte_budget = 0usize;
    for (idx, line) in lines.enumerate() {
        let num = first + idx;
        let cleaned = crate::redact_complete_output(line)?;
        let safe = crate::encode_display_text(&cleaned)
            .map_err(|_| format!("cannot display lines from {label}"))?;
        let mut clipped = safe;
        if clipped.len() > 400 {
            let mut end = 400;
            while !clipped.is_char_boundary(end) {
                end -= 1;
            }
            clipped.truncate(end);
            clipped.push_str("...");
        }
        let formatted = format!("{num}: {clipped}\n");
        if byte_budget + formatted.len() > 3800 {
            out.push_str("...[region truncated at 4 KiB]\n");
            break;
        }
        byte_budget += formatted.len();
        out.push_str(&formatted);
    }
    if out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

/// Line numbers of byte offsets met mostly in increasing order: each step counts only the
/// newlines since the last offset, so the regions of a long replace-all cost one pass, not one
/// pass per match.
struct LineCounter {
    pos: usize,
    line: usize,
}

impl LineCounter {
    fn new() -> Self {
        Self { pos: 0, line: 1 }
    }

    /// The 1-based number of the line holding byte `at`.
    fn line_at(&mut self, text: &str, at: usize) -> usize {
        if at < self.pos {
            *self = Self::new();
        }
        self.line += text.as_bytes()[self.pos..at]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count();
        self.pos = at;
        self.line
    }
}

/// The lines of `text[ctx_start..ctx_end]`, numbered from `line_start`. `ctx_start` is at the
/// start of a line.
fn format_region_lines(
    text: &str,
    ctx_start: usize,
    ctx_end: usize,
    line_start: usize,
    label: &str,
) -> Result<String, String> {
    let region_lines = text[ctx_start..ctx_end].lines().count().max(1);
    format_numbered_lines(
        text[ctx_start..].lines().take(region_lines),
        line_start,
        label,
    )
}

fn no_match_error(original: &str, old_text: &str, label: &str, replace_all: bool) -> String {
    let located = recode_ffi::locate(
        original.as_bytes(),
        old_text.as_bytes(),
        recode_ffi::LocateRung::Indentation,
    )
    .ok();
    let (line_start, line_end) = located
        .as_ref()
        .and_then(|res| res.nearest.as_ref())
        .map(|n| (n.line_start, n.line_end))
        .unwrap_or_else(|| fallback_nearest_lines(original, old_text));
    let ctx_start = line_start.saturating_sub(3).max(1);
    let ctx_end = line_end.saturating_add(3);
    let snippet = format_numbered_line_range(original, ctx_start, ctx_end, label)
        .unwrap_or_else(|_| "[region unavailable]".to_owned());
    let range_label = if line_start == line_end {
        format!("line {line_start}")
    } else {
        format!("lines {line_start}-{line_end}")
    };
    let mode_hint = if replace_all {
        "replace_all requires exact matches. "
    } else {
        ""
    };
    format!(
        "{mode_hint}old_text did not match {label} (closest match is {range_label}); current text of lines {ctx_start}-{ctx_end}:\n{snippet}\nUpdate old_text to match the current region text above without re-reading the file."
    )
}

fn fallback_nearest_lines(original: &str, old_text: &str) -> (usize, usize) {
    let anchor = old_text
        .lines()
        .map(str::trim)
        .filter(|l| l.len() >= 4)
        .max_by_key(|l| l.len());
    if let Some(needle) = anchor {
        for (idx, line) in original.lines().enumerate() {
            if line.contains(needle) {
                let line_no = idx + 1;
                return (line_no, line_no);
            }
        }
    }
    let count = original.lines().count().clamp(1, 10);
    (1, count)
}

fn format_ambiguous_matches(
    original: &str,
    matches: &[recode_ffi::Match],
    label: &str,
) -> Result<String, String> {
    let mut previews = Vec::new();
    let mut total_bytes = 0usize;
    for found in matches.iter().take(10) {
        let line = original
            .lines()
            .nth(found.line_start.saturating_sub(1))
            .unwrap_or("");
        let redacted = crate::redact_complete_output(line.trim())?;
        let mut safe = crate::encode_display_text(&redacted)
            .map_err(|_| format!("cannot display match preview in {label}"))?;
        if safe.len() > 80 {
            let mut end = 80;
            while !safe.is_char_boundary(end) {
                end -= 1;
            }
            safe.truncate(end);
            safe.push_str("...");
        }
        let item = format!("line {} (`{safe}`)", found.line_start);
        if total_bytes + item.len() > 1600 {
            break;
        }
        total_bytes += item.len();
        previews.push(item);
    }
    Ok(format!(
        "old_text matched more than one place ({} matches in {label}: {}); include more surrounding context so only one region matches",
        matches.len(),
        previews.join(", ")
    ))
}

fn stale_review_error_message(candidates: &[Candidate]) -> String {
    let mut msg =
        String::from("the reviewed target region changed before apply; current region text:\n");
    let mut budget = 0usize;
    for candidate in candidates {
        if let CandidateKind::Update {
            region_snippets, ..
        } = &candidate.kind
        {
            let path_label = safe_label(&candidate.relative).unwrap_or_default();
            for snippet in region_snippets {
                let entry = format!("{path_label}:\n{snippet}\n");
                if budget + entry.len() > 3800 {
                    msg.push_str("...[truncated at 4 KiB]\n");
                    break;
                }
                budget += entry.len();
                msg.push_str(&entry);
            }
        }
    }
    msg.push_str("Run patch(dry_run=true) with the current region to obtain a fresh review_id.");
    msg
}

#[cfg(test)]
mod credential_tests;
#[cfg(test)]
mod direct_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare_error(input: &Value, root: &Path) -> String {
        match prepare(input, root) {
            Ok(_) => panic!("expected {input} to be refused"),
            Err(error) => error,
        }
    }

    #[test]
    fn a_bad_replacement_is_named_by_its_file_and_number() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a.js"), "one two").unwrap();
        let input = json!({"edits":[{"path": "a.js", "replacements": [
            {"old_text": "one", "new_text": "1"},
            {"old_text": "two", "new_text": "two"},
        ]}]});
        let error = prepare_error(&input, &root);
        assert_eq!(
            error,
            "`a.js`, replacement 2 of 2: old_text and new_text must differ"
        );
    }

    #[test]
    fn a_replacement_that_does_not_match_is_named_by_its_number_among_several() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a.js"), "one\ntwo\nthree\n").unwrap();
        let replacements = json!([
            {"old_text": "one", "new_text": "1"},
            {"old_text": "zwei", "new_text": "2"},
            {"old_text": "three", "new_text": "3"},
        ]);
        let input = json!({"edits": [{"path": "a.js", "replacements": replacements}]});
        let out = prepare(&input, &root)
            .unwrap()
            .preview(&root, &ExecutionOptions::default());
        assert!(out.is_error, "{}", out.text());
        assert!(
            out.text()
                .contains("replacement 2 of 3: old_text did not match"),
            "{}",
            out.text()
        );

        let single = json!({"edits": [{"path": "a.js", "old_text": "zwei", "new_text": "2"}]});
        let out = prepare(&single, &root)
            .unwrap()
            .preview(&root, &ExecutionOptions::default());
        assert!(out.is_error, "{}", out.text());
        assert!(!out.text().contains("replacement 1 of 1"), "{}", out.text());
    }

    #[test]
    fn every_refusal_of_one_edit_names_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a.js"), "one").unwrap();
        let refused = [
            json!({"path": "a.js", "old_text": "one", "new_text": "one"}),
            json!({"path": "a.js", "old_text": "", "new_text": "x"}),
            json!({"path": "b.js", "content": "bad\u{0}byte"}),
            json!({"path": "a.js", "op": "rename"}),
            json!({"path": "a.js", "old_text": "one", "new_text": "1", "extra": true}),
        ];
        for edit in refused {
            let error = prepare_error(&json!({"edits": [edit]}), &root);
            let path = edit["path"].as_str().unwrap();
            assert!(error.starts_with(&format!("`{path}`")), "{error}");
        }
    }

    #[test]
    fn an_absolute_path_inside_the_project_is_the_same_edit_as_its_relative_path() {
        // read_file, write_file, move_file and delete_file take either; a model that read a file
        // by its absolute path edits it the same way.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "before").unwrap();
        let edit =
            |path: &str| json!({"edits":[{"path": path, "old_text":"before", "new_text":"after"}]});

        let absolute = root.join("src/a.rs");
        let by_absolute = prepare(&edit(absolute.to_str().unwrap()), &root).unwrap();
        let by_relative = prepare(&edit("src/a.rs"), &root).unwrap();
        assert_eq!(by_absolute.paths(), vec![absolute.clone()]);
        assert_eq!(by_absolute.paths(), by_relative.paths());

        let escape = format!("{}/../outside.rs", root.display());
        for outside in ["/etc/hosts", escape.as_str()] {
            let error = prepare_error(&edit(outside), &root);
            assert!(!error.is_empty(), "{outside} must be refused");
        }
        let error = prepare_error(&edit("/etc/hosts"), &root);
        assert!(error.contains("outside the project"), "{error}");
        assert!(error.contains("relative to the project root"), "{error}");
    }

    #[test]
    fn a_region_reads_the_same_as_the_numbered_lines_counted_from_the_top() {
        let text =
            "one\ntwo\n\nfour api_key=sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\nfive\nsix";
        for sample in [text, "one\r\ntwo\n\nthree\n", "\n", ""] {
            same_as_counted_from_the_top(sample);
        }
        let shown = format_region_lines(text, 0, text.len(), 1, "f").unwrap();
        assert!(
            shown.starts_with("1: \"one\"\n2: \"two\"\n3: \"\"\n4: \"four"),
            "{shown}"
        );
        assert!(!shown.contains("AAAAAAAAAAAA"), "lines are still redacted");
    }

    /// The region around each possible match in `text`, numbered from a running count, reads the
    /// same as when its first line is counted from the top.
    fn same_as_counted_from_the_top(text: &str) {
        let bounds: Vec<usize> = (0..=text.len())
            .filter(|&at| text.is_char_boundary(at))
            .collect();
        let regions: Vec<(usize, usize)> = bounds
            .iter()
            .flat_map(|&start| {
                bounds
                    .iter()
                    .filter(move |&&end| end >= start)
                    .map(move |&end| region_bounds_3_lines(text, start, end))
            })
            .collect();
        let mut counter = LineCounter::new();
        // In match order, then backwards, so the counter also restarts.
        for &(ctx_start, ctx_end) in regions.iter().chain(regions.iter().rev()) {
            let line = text[..ctx_start].matches('\n').count() + 1;
            assert_eq!(counter.line_at(text, ctx_start), line);
            let region_lines = text[ctx_start..ctx_end].lines().count().max(1);
            assert_eq!(
                format_region_lines(text, ctx_start, ctx_end, line, "f"),
                format_numbered_line_range(text, line, line + region_lines - 1, "f"),
                "{text:?} region {ctx_start}..{ctx_end}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn review_identity_changes_if_the_rendered_diff_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "before").unwrap();
        let patch = prepare(
            &json!({"edits":[{"path":"a", "old_text":"before", "new_text":"after"}]}),
            &root,
        )
        .unwrap();
        let candidates = patch
            .candidates(&root, &ExecutionOptions::default())
            .unwrap();
        let diff = full_preview(&candidates, "Previewed").unwrap();
        let first = patch
            .review_identity_with_nonce(&root, &candidates, &diff, 0)
            .unwrap();
        let changed = patch
            .review_identity_with_nonce(&root, &candidates, &(diff + "\n"), 0)
            .unwrap();
        assert_ne!(first, changed);
    }

    #[test]
    fn expired_review_id_is_rejected_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "before").unwrap();
        let prev = prepare(
            &json!({"dry_run":true, "edits":[{"path":"a", "old_text":"before", "new_text":"after"}]}),
            &root,
        )
        .unwrap()
        .preview(&root, &ExecutionOptions::default());
        assert!(!prev.is_error, "{}", prev.text());
        let review_id = prev.data["review_id"].as_str().unwrap().to_owned();

        {
            let mut guard = review_cache().lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entries
                .iter_mut()
                .find(|e| e.review_id == review_id)
                .unwrap();
            entry.created_at -= Duration::from_secs(PATCH_REVIEW_TTL_SECS + 5);
        }

        // Omitting edits on expired review_id must fail cleanly without writing.
        let apply_omitted = prepare(
            &json!({"dry_run":false, "review_id":review_id.clone()}),
            &root,
        )
        .unwrap()
        .run(&root, &ExecutionOptions::default());
        assert!(apply_omitted.is_error);
        assert_eq!(apply_omitted.data["error"], "patch_review_changed");
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "before");
    }

    #[test]
    fn a_write_error_after_replacement_reports_an_unknown_partial_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "second").unwrap();
        let edits = json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]);
        let preview = prepare(&json!({"dry_run":true, "edits":edits.clone()}), &root)
            .unwrap()
            .preview(&root, &ExecutionOptions::default());
        let review_id = preview.data["review_id"].as_str().unwrap();
        let patch = prepare(
            &json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            &root,
        )
        .unwrap();
        let mut calls = 0;
        let result = patch.run_with_writer(&root, &ExecutionOptions::default(), |candidate| {
            calls += 1;
            write_existing(&root, candidate)?;
            if calls == 2 {
                Err("simulated lost acknowledgement".into())
            } else {
                Ok(())
            }
        });
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], true);
        assert_eq!(result.data["files_confirmed_written"], 1);
        // The failed call did change the second file. It must not be reported as unwritten.
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "two");
    }

    #[test]
    fn a_changed_later_target_is_not_overwritten_after_an_earlier_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "second").unwrap();
        let edits = json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]);
        let preview = prepare(&json!({"dry_run":true, "edits":edits.clone()}), &root)
            .unwrap()
            .preview(&root, &ExecutionOptions::default());
        let review_id = preview.data["review_id"].as_str().unwrap();
        let patch = prepare(
            &json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            &root,
        )
        .unwrap();
        let result = patch.run_with_writer(&root, &ExecutionOptions::default(), |candidate| {
            write_existing(&root, candidate)?;
            fs::write(root.join("b"), "external change").map_err(|error| error.to_string())?;
            Ok(())
        });
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], true);
        assert_eq!(result.data["files_confirmed_written"], 1);
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(root.join("b")).unwrap(),
            "external change"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_changed_later_mode_is_not_overwritten_after_an_earlier_write() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("a"), "first").unwrap();
        fs::write(root.join("b"), "second").unwrap();
        fs::set_permissions(root.join("b"), fs::Permissions::from_mode(0o644)).unwrap();
        let edits = json!([
            {"path":"a", "old_text":"first", "new_text":"one"},
            {"path":"b", "old_text":"second", "new_text":"two"}
        ]);
        let preview = prepare(&json!({"dry_run":true, "edits":edits.clone()}), &root)
            .unwrap()
            .preview(&root, &ExecutionOptions::default());
        let review_id = preview.data["review_id"].as_str().unwrap();
        let patch = prepare(
            &json!({"dry_run":false, "review_id":review_id, "edits":edits}),
            &root,
        )
        .unwrap();
        let result = patch.run_with_writer(&root, &ExecutionOptions::default(), |candidate| {
            write_existing(&root, candidate)?;
            fs::set_permissions(root.join("b"), fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
            Ok(())
        });
        assert!(result.is_error);
        assert_eq!(result.data["outcome_unknown"], true);
        assert_eq!(result.data["files_confirmed_written"], 1);
        assert_eq!(fs::read_to_string(root.join("a")).unwrap(), "one");
        assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "second");
        assert_eq!(
            fs::metadata(root.join("b")).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn detect_touched_cargo_packages_scopes_workspace_crates_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/a\", \"crates/b\"]\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("crates/a/src")).unwrap();
        fs::create_dir_all(root.join("crates/b/src")).unwrap();
        fs::write(
            root.join("crates/a/Cargo.toml"),
            "[package]\nname = \"crate-a\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            root.join("crates/b/Cargo.toml"),
            "[package]\nname = \"crate-b\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let one = detect_touched_cargo_packages(&root, &[PathBuf::from("crates/a/src/lib.rs")]);
        assert_eq!(one, vec!["crate-a"]);

        let both = detect_touched_cargo_packages(
            &root,
            &[
                PathBuf::from("crates/b/src/main.rs"),
                PathBuf::from("crates/a/src/lib.rs"),
                PathBuf::from("README.md"),
            ],
        );
        assert_eq!(both, vec!["crate-a", "crate-b"]);

        // Single non-workspace crate falls back to unscoped `cargo check`.
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"solo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        assert!(
            detect_touched_cargo_packages(&root, &[PathBuf::from("crates/a/src/lib.rs")])
                .is_empty()
        );
    }

    #[test]
    fn unexpected_patch_fields_report_offending_keys_and_allowed_schema() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();

        let top_err = prepare(
            &json!({"dry_run": true, "path": "a.rs", "old_text": "x", "new_text": "y"}),
            &root,
        )
        .err()
        .unwrap();
        assert!(top_err.contains("path"), "{top_err}");
        assert!(top_err.contains("edits"), "{top_err}");

        let item_err = prepare(
            &json!({"dry_run": true, "edits": [{"path": "a.rs", "file_path": "a.rs", "old_text": "x", "new_text": "y"}]}),
            &root,
        )
        .err()
        .unwrap();
        assert!(item_err.contains("file_path"), "{item_err}");
        assert!(item_err.contains("old_text"), "{item_err}");
    }

    #[test]
    fn auto_verify_emits_impact_hint_for_direct_dependents_and_handles_missing_tools() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("pkg")).unwrap();
        fs::write(root.join("pkg/base.py"), "def ok():\n    return 1\n").unwrap();
        fs::write(root.join("pkg/consumer.py"), "from .base import ok\n").unwrap();

        let res = run_auto_verify_paths(
            &root,
            &[PathBuf::from("pkg/base.py")],
            &ExecutionOptions::default(),
        );
        let text = res.text.unwrap_or_default();
        assert!(
            text.contains("Impact hint: direct dependents: pkg/consumer.py"),
            "{text}"
        );
    }

    #[test]
    fn direct_patch_applies_with_matching_hash_and_rejects_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let target = root.join("src.rs");
        fs::write(&target, "fn v() -> i32 { 1 }\n").unwrap();

        let hash = hash_file_for_patch(&root, &target).unwrap();
        let mut hashes = HashMap::new();
        hashes.insert(target.clone(), hash);

        let prepared = prepare_with_direct(
            &json!({
                "dry_run": false,
                "edits": [{"path": "src.rs", "old_text": "1", "new_text": "2"}]
            }),
            &root,
            Some(&hashes),
        )
        .unwrap();
        let out = prepared.run(&root, &ExecutionOptions::default());
        assert!(!out.is_error, "{:?}", out);
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "fn v() -> i32 { 2 }\n"
        );

        // Changing the file externally makes the old hash stale.
        fs::write(&target, "fn v() -> i32 { 3 }\n").unwrap();
        let stale = prepare_with_direct(
            &json!({
                "dry_run": false,
                "edits": [{"path": "src.rs", "old_text": "3", "new_text": "4"}]
            }),
            &root,
            Some(&hashes),
        )
        .unwrap();
        let stale_out = stale.run(&root, &ExecutionOptions::default());
        assert!(stale_out.is_error);
        assert_eq!(
            stale_out.data.get("error").and_then(Value::as_str),
            Some("patch_review_changed")
        );
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "fn v() -> i32 { 3 }\n"
        );

        // Deletes and missing hashes are rejected without review_id.
        let del_err = prepare_with_direct(
            &json!({
                "dry_run": false,
                "edits": [{"path": "src.rs", "op": "delete"}]
            }),
            &root,
            Some(&hashes),
        )
        .err()
        .unwrap();
        assert!(del_err.contains("review_id"), "{del_err}");

        let empty_hashes = HashMap::new();
        let missing_err = prepare_with_direct(
            &json!({
                "dry_run": false,
                "edits": [{"path": "src.rs", "old_text": "3", "new_text": "4"}]
            }),
            &root,
            Some(&empty_hashes),
        )
        .err()
        .unwrap();
        assert!(missing_err.contains("read_file"), "{missing_err}");
    }
}
