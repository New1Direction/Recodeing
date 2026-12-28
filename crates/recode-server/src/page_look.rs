//! A page as the browser shows it, for the page check and for the picture of a web address.

use crate::Shared;
use recode_tools::browser::{Browser, BrowserError};
use recode_tools::write_bytes;
use std::path::Path;
use std::time::Duration;
use tokio::time::timeout;

const LONGEST_LOOK: Duration = Duration::from_secs(35);
/// A page that is still loading then is looked at as it is.
const LONGEST_LOAD: Duration = Duration::from_secs(10);

/// How a page is looked at.
pub(crate) struct View<'a> {
    /// The browser.
    pub(crate) bin: &'a Path,
    pub(crate) size: (u32, u32),
    pub(crate) is_mobile: bool,
    /// Where in the project its picture is kept.
    pub(crate) picture: &'a str,
}

/// What a page shows.
pub(crate) struct Seen {
    pub(crate) html: String,
    /// What went wrong in it, and which files it did not get.
    pub(crate) errors: Vec<String>,
}

/// Opens `address` and keeps a picture of it. An `Err` says why it cannot.
pub(crate) async fn look(
    state: &Shared,
    project: &Path,
    address: &str,
    view: View<'_>,
) -> Result<Seen, BrowserError> {
    let dirs = state
        .resolve_dirs()
        .ok_or_else(|| BrowserError::NotStarted("there is no home folder".into()))?;
    let looked = async {
        let profiles = dirs.browser_profiles();
        let mut browser = Browser::open(view.bin, project, &profiles, view.size).await?;
        browser.set_view(view.size, view.is_mobile, 1.0).await?;
        browser.go(address, LONGEST_LOAD).await?;
        let html = browser.text().await?;
        let picture = browser.picture().await?;
        write_bytes(project, &project.join(view.picture), &picture)
            .map_err(BrowserError::Failed)?;
        let errors = std::mem::take(&mut browser.errors);
        Ok(Seen { html, errors })
    };
    timeout(LONGEST_LOOK, looked).await.unwrap_or_else(|_| {
        let seconds = LONGEST_LOOK.as_secs();
        let why = format!("it took longer than {seconds} seconds");
        Err(BrowserError::Lost(why))
    })
}
