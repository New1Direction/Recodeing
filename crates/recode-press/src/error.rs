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

impl recode_core::Coded for PressError {
    fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "pressings_not_found",
            Self::Conflict { .. } => "pressings_conflict",
            Self::MissingBase { .. } => "pressings_missing_base",
            Self::Invalid(_) => "pressings_invalid",
            Self::TooLarge(_) => "pressings_too_large",
            Self::NotHtml => "pressings_not_html",
            Self::NotText { .. } => "pressings_not_text",
            Self::Newer { .. } => "pressings_store_too_new",
            Self::NotPressings => "pressings_store_foreign",
            Self::Edit(error) => error.code(),
            Self::Server(_) => "pressings_server",
            Self::Io(_) => "pressings_io",
            Self::Sql(_) => "pressings_db",
        }
    }
}
