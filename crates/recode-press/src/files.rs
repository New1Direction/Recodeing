//! Rules for the files of a version: paths, sizes, media types, and what counts as an HTML page.

use crate::PressError;

/// The largest `index.html`.
pub const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;
/// The most files one publish may name.
pub const MAX_FILES: usize = 256;
/// The largest single file.
pub const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// The most bytes one publish may carry.
pub const MAX_PUBLISH_BYTES: usize = 64 * 1024 * 1024;
/// The longest path, in bytes.
pub const MAX_PATH_BYTES: usize = 255;
/// The page every version opens with.
pub const INDEX: &str = "index.html";

/// The largest a file served at `path` may be: index.html has its own, smaller limit.
pub fn size_limit(path: &str) -> usize {
    if path == INDEX {
        MAX_PAGE_BYTES
    } else {
        MAX_FILE_BYTES
    }
}

/// A path inside a version: relative, `/`-separated, no empty, `.` or `..` segment, no segment
/// starting with `.`, no backslash or NUL, at most 255 bytes.
pub fn validate_path(path: &str) -> Result<(), PressError> {
    let refuse = |why: &str| {
        Err(PressError::Invalid(format!(
            "{path:?} is not a usable file path: {why}"
        )))
    };
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return refuse("it must be 1 to 255 bytes long");
    }
    if path.contains('\\') || path.contains('\0') {
        return refuse("it may not contain a backslash or NUL");
    }
    if path.starts_with('/') {
        return refuse("it must be relative, like css/site.css");
    }
    if path
        .split('/')
        .any(|segment| segment.is_empty() || segment.starts_with('.'))
    {
        return refuse("no empty segments, and no segment may start with a dot");
    }
    Ok(())
}

/// The media type a file is served with, from its extension (any case).
pub fn media_type(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((_, extension)) = name.rsplit_once('.') else {
        return "application/octet-stream";
    };
    match extension.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "csv" => "text/csv; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Whether `bytes` begin with `<!DOCTYPE html>` (any case), after an optional byte-order mark
/// and whitespace.
pub fn reads_as_html(bytes: &[u8]) -> bool {
    let rest = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let start = rest
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(rest.len());
    let doctype = b"<!doctype html";
    let end = start + doctype.len();
    // The name ends there: `<!doctype htmlx>` is not an HTML doctype.
    rest.len() > end
        && rest[start..end].eq_ignore_ascii_case(doctype)
        && (rest[end].is_ascii_whitespace() || rest[end] == b'>')
}

/// Whether `bytes` are text a person or model can read and edit: UTF-8 with no NUL.
pub fn is_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}
