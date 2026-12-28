//! A picture of a drawing that was just made, so the model sees it without another step.

use crate::*;
use recode_core::ImageSource;
use recode_tools::browser::{Browser, address_of, find_headless_browser};
use serde_json::json;
use std::time::Duration;

/// Enough to read the labels of a chart, and few enough tokens to send each time.
const WIDTH: f64 = 900.0;
/// The drawing is made and checked already, so a slow browser is not waited for.
const PATIENCE: Duration = Duration::from_secs(12);
const LONGEST_LOAD: Duration = Duration::from_secs(3);

impl Agent {
    /// `None` when this model cannot see, there is no browser, or it failed: the drawing itself
    /// is not affected, and `check_page` says what is wrong with a browser.
    pub(super) async fn preview(&self, path: &Path, width: f64, height: f64) -> Option<Part> {
        if !(self.provider.caps(&self.model).vision && width > 0.0 && height > 0.0) {
            return None;
        }
        let data = tokio::time::timeout(PATIENCE, self.shot(path, width, height))
            .await
            .ok()?
            .ok()?;
        Some(Part::Image {
            source: ImageSource::Base64 {
                media_type: "image/png".into(),
                data,
            },
        })
    }

    async fn shot(&self, path: &Path, width: f64, height: f64) -> Result<String, String> {
        let bin = find_headless_browser(&self.root).ok_or("no browser")?;
        let size = (width.ceil() as u32, height.ceil() as u32);
        let scale = (WIDTH / width).min(WIDTH / height).min(1.0);
        let profiles = self.browser_profiles()?;
        let mut browser = Browser::open(&bin, &self.root, &profiles, size).await?;
        browser.set_view(size, false, 1.0).await?;
        browser.go(&address_of(path)?, LONGEST_LOAD).await?;
        let made = browser
            .call(
                "Page.captureScreenshot",
                json!({"format": "png", "clip": {"x": 0, "y": 0, "width": width, "height": height, "scale": scale}}),
            )
            .await?;
        made["data"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "no picture".into())
    }
}
