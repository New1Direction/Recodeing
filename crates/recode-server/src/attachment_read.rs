//! Reads back an image the page uploaded to `.recode/attachments/`, so a message can show it.
//!
//! Only a plain file name is accepted: letters, digits, `.`, `_` and `-`, ending in an image
//! extension. The file must be a regular file inside the project, reached without a symbolic
//! link, and no larger than [`MAX_ATTACHMENT_BYTES`].
//!
//! Limits: the check and the read are separate steps, so this guards against what a repository
//! ships, not against another process swapping the file at the same moment. The bytes are sent
//! with the type their extension names; they are not decoded to check they are an image.

use crate::project_fs::check_no_symlink;
use crate::{Shared, api_authenticated, apply_security_headers, status_response};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use recode_core::Coded;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// Where uploaded images live, inside the project.
const ATTACHMENTS_DIR: &str = ".recode/attachments";
/// Largest image served, in bytes. Uploads are smaller; this only bounds a hand-placed file.
pub(crate) const MAX_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;
/// Longest file name accepted.
const MAX_NAME_CHARS: usize = 120;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum AttachmentReadError {
    #[error("not an attachment name")]
    BadName,
    #[error("no such attachment")]
    Missing,
    #[error("the attachment is larger than the limit")]
    TooLarge,
    #[error("the attachment could not be read")]
    Unreadable,
}

impl Coded for AttachmentReadError {
    fn code(&self) -> &'static str {
        match self {
            Self::BadName => "attachment_bad_name",
            Self::Missing => "attachment_missing",
            Self::TooLarge => "attachment_too_large",
            Self::Unreadable => "attachment_unreadable",
        }
    }
}

/// The image type a file name's extension names, if the name is one the page could have made.
fn attachment_mime(name: &str) -> Option<&'static str> {
    let plain = !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !plain {
        return None;
    }
    let (_, ext) = name.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// The attachment `name` in `project`, with its type.
pub(crate) fn read_attachment(
    project: &Path,
    name: &str,
) -> Result<(&'static str, Vec<u8>), AttachmentReadError> {
    let mime = attachment_mime(name).ok_or(AttachmentReadError::BadName)?;
    let relative = Path::new(ATTACHMENTS_DIR).join(name);
    let target = check_no_symlink(project, &relative).map_err(|_| AttachmentReadError::Missing)?;
    let meta = fs::symlink_metadata(&target).map_err(|_| AttachmentReadError::Missing)?;
    if !meta.is_file() {
        return Err(AttachmentReadError::Missing);
    }
    if meta.len() > MAX_ATTACHMENT_BYTES {
        return Err(AttachmentReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    fs::File::open(&target)
        .and_then(|file| file.take(MAX_ATTACHMENT_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| AttachmentReadError::Unreadable)?;
    if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err(AttachmentReadError::TooLarge);
    }
    Ok((mime, bytes))
}

pub(crate) async fn get_attachment(
    State(state): State<Arc<Shared>>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let project = state.current_project();
    match tokio::task::spawn_blocking(move || read_attachment(&project, &name)).await {
        Ok(Ok((mime, bytes))) => {
            let mut response = (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, "private, no-store"),
                ],
                bytes,
            )
                .into_response();
            apply_security_headers(&mut response, &state);
            response
        }
        Ok(Err(error)) => {
            let status = match error {
                AttachmentReadError::BadName => StatusCode::BAD_REQUEST,
                AttachmentReadError::Missing => StatusCode::NOT_FOUND,
                AttachmentReadError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
                AttachmentReadError::Unreadable => StatusCode::INTERNAL_SERVER_ERROR,
            };
            eprintln!("attachment not served: {} ({})", error, error.code());
            status_response(&state, status)
        }
        Err(error) => {
            eprintln!("attachment read task failed: {error}");
            status_response(&state, StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn project_with(name: &str, bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join(ATTACHMENTS_DIR)).unwrap();
        fs::write(project.join(ATTACHMENTS_DIR).join(name), bytes).unwrap();
        (temp, project)
    }

    #[test]
    fn reads_an_uploaded_image_with_its_type() {
        let (_temp, project) = project_with("1796412237948-image.png", b"png bytes");
        assert_eq!(
            read_attachment(&project, "1796412237948-image.png"),
            Ok(("image/png", b"png bytes".to_vec()))
        );
        let (_temp, project) = project_with("shot.JPG", b"jpeg");
        assert_eq!(
            read_attachment(&project, "shot.JPG").unwrap().0,
            "image/jpeg"
        );
    }

    #[test]
    fn refuses_anything_but_a_plain_image_name() {
        let (_temp, project) = project_with("notes.txt", b"secret");
        for name in [
            "notes.txt",
            "../README.png",
            "a/b.png",
            ".hidden.png",
            "",
            "space name.png",
            "x.png\0",
            "noext",
        ] {
            assert_eq!(
                read_attachment(&project, name),
                Err(AttachmentReadError::BadName),
                "{name:?}"
            );
        }
        let long = format!("{}.png", "a".repeat(MAX_NAME_CHARS));
        assert_eq!(
            read_attachment(&project, &long),
            Err(AttachmentReadError::BadName)
        );
    }

    #[test]
    fn never_follows_a_symbolic_link() {
        let (temp, project) = project_with("real.png", b"inside");
        let outside = temp.path().join("outside.png");
        fs::write(&outside, b"outside the project").unwrap();
        symlink(&outside, project.join(ATTACHMENTS_DIR).join("link.png")).unwrap();
        assert_eq!(
            read_attachment(&project, "link.png"),
            Err(AttachmentReadError::Missing)
        );

        let shipped = tempfile::tempdir().unwrap();
        let elsewhere = shipped.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("attachments")).unwrap();
        fs::write(elsewhere.join("attachments/real.png"), b"elsewhere").unwrap();
        let cloned = shipped.path().join("cloned");
        fs::create_dir_all(&cloned).unwrap();
        symlink(&elsewhere, cloned.join(".recode")).unwrap();
        assert_eq!(
            read_attachment(&cloned, "real.png"),
            Err(AttachmentReadError::Missing)
        );
    }

    #[test]
    fn a_missing_or_oversized_file_is_not_served() {
        let (_temp, project) = project_with("real.png", b"x");
        assert_eq!(
            read_attachment(&project, "gone.png"),
            Err(AttachmentReadError::Missing)
        );
        fs::create_dir(project.join(ATTACHMENTS_DIR).join("dir.png")).unwrap();
        assert_eq!(
            read_attachment(&project, "dir.png"),
            Err(AttachmentReadError::Missing)
        );
        let big = fs::File::create(project.join(ATTACHMENTS_DIR).join("big.png")).unwrap();
        big.set_len(MAX_ATTACHMENT_BYTES + 1).unwrap();
        assert_eq!(
            read_attachment(&project, "big.png"),
            Err(AttachmentReadError::TooLarge)
        );
    }
}
