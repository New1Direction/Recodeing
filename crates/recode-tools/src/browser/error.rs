//! Why a page cannot be looked at.

use recode_core::Coded;

/// Why a page cannot be looked at. Its text says all of it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BrowserError {
    /// What was named is no page of the project that can be opened.
    #[error("{0}")]
    NoPage(String),
    /// The browser, or the folder for its profile, is not there or does not work.
    #[error("{0}")]
    NotStarted(String),
    /// The browser has ended, or it did not answer in time.
    #[error("{0}")]
    Lost(String),
    /// The browser or the page did not do what it was asked.
    #[error("{0}")]
    Failed(String),
}

impl Coded for BrowserError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoPage(_) => "browser_no_page",
            Self::NotStarted(_) => "browser_not_started",
            Self::Lost(_) => "browser_lost",
            Self::Failed(_) => "browser_failed",
        }
    }
}

/// For a caller that answers with a text.
impl From<BrowserError> for String {
    fn from(error: BrowserError) -> String {
        error.to_string()
    }
}
