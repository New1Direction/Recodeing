//! Errors. Each message is written for whoever acts on it, often a model: it says what was wrong
//! and what to do instead.

/// What went wrong in the store or its rules.
#[derive(Debug, thiserror::Error)]
pub enum PressError {
    #[error("no such pressing, version or file")]
    NotFound,
    #[error(
        "version conflict: the live version is {live}; read it and publish against base_version {live}"
    )]
    Conflict { live: u32 },
    #[error("base_version is required to change a pressing; the live version is {live}")]
    MissingBase { live: u32 },
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    TooLarge(String),
    #[error("index.html must begin with <!DOCTYPE html>")]
    NotHtml,
    #[error("{path} is not a text file")]
    NotText { path: String },
    #[error(
        "this pressings database was written by a newer Recodeing (schema {found}); update Recodeing"
    )]
    Newer { found: i64 },
    #[error("this file is not a Pressings database")]
    NotPressings,
    #[error("{0}")]
    Edit(#[from] crate::edit::EditError),
    #[error("{0}")]
    Server(String),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
}
