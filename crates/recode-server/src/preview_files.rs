//! The files of a folder that the previews of the dashboard give to a page.

use axum::http::StatusCode;
use recode_tools::{NoFile, PageFiles};
use std::path::{Component, Path};

/// A larger file is not given.
const MOST: usize = 12 * 1024 * 1024;

/// The file that a page asked for by its path in `folder`, or the answer when the page does not get it.
pub(crate) fn read(folder: &Path, asked: &Path) -> Result<Vec<u8>, StatusCode> {
    let is_plain = |part| matches!(part, Component::Normal(_));
    if !asked.components().all(is_plain) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let files = PageFiles::of(folder).map_err(|_| StatusCode::NOT_FOUND)?;
    files.read(asked, MOST).map_err(|why| match why {
        NoFile::Secret => StatusCode::FORBIDDEN,
        _ => StatusCode::NOT_FOUND,
    })
}
