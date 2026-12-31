//! The files of a folder that the previews of the dashboard give to a page.
//!
//! # Limits
//!
//! - A preview asks for no token, so every program on this computer can have what it gives, and so can the scripts of
//!   the page. Of the person's home folder, and of a folder that holds it, it gives nothing for that reason: there it
//!   would be all that the person has.
//! - In any other folder only a name says that a file is private ([`PageFiles`]).

use crate::Shared;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use recode_ext::home_folder;
use recode_tools::{NoFile, PageFiles};
use std::path::{Component, Path};

/// A larger file is not given.
const MOST: usize = 12 * 1024 * 1024;

/// Why a page does not get a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    HomeFolder,
    Status(StatusCode),
}

impl Refused {
    /// The person sees it where the page would be.
    pub(crate) fn answer(self, state: &Shared) -> Response {
        match self {
            Self::HomeFolder => (
                StatusCode::FORBIDDEN,
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("text/plain; charset=utf-8"),
                    ),
                    (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                    crate::preview_origin::who_may_frame_a_preview(state),
                ],
                "There is no preview while your home folder is open, because a previewed page could read everything in it. Open the folder of the app.",
            )
                .into_response(),
            Self::Status(code) => crate::status_response(state, code),
        }
    }
}

/// The file that a page asked for by its path in `folder`, or why the page does not get it.
pub(crate) fn read(state: &Shared, folder: &Path, asked: &Path) -> Result<Vec<u8>, Refused> {
    match home_folder::wide(folder, state.home_folder().as_deref()) {
        Some(_) => Err(Refused::HomeFolder),
        None => read_for_the_person(folder, asked),
    }
}

/// [`read`] for a route that asks for the token.
pub(crate) fn read_for_the_person(folder: &Path, asked: &Path) -> Result<Vec<u8>, Refused> {
    let is_plain = |part| matches!(part, Component::Normal(_));
    if !asked.components().all(is_plain) {
        return Err(Refused::Status(StatusCode::BAD_REQUEST));
    }
    let files = PageFiles::of(folder).map_err(|_| Refused::Status(StatusCode::NOT_FOUND))?;
    files.read(asked, MOST).map_err(|why| {
        Refused::Status(match why {
            NoFile::Secret => StatusCode::FORBIDDEN,
            _ => StatusCode::NOT_FOUND,
        })
    })
}
