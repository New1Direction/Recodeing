//! A picture of a drawing that was just made, so the model sees it without another step.

use crate::browser::Browser;
use crate::*;
use recode_core::ImageSource;
use serde_json::json;
use std::time::Duration;

/// Enough to read the labels of a chart, and few enough tokens to send each time.
const WIDTH: f64 = 900.0;
/// The drawing is made and checked already, so a slow browser is not waited for.
const PATIENCE: Duration = Duration::from_secs(12);

impl Agent {
    /// `None` when this model cannot see, there is no browser, or it failed: the drawing itself
    /// is not affected, and `check_page` says what is wrong with a browser.
    pub(super) async fn preview(&self, path: &Path, width: f64, height: f64) -> Option<Part> {
        if !self.provider.caps(&self.model).vision || !(width > 0.0 && height > 0.0) {
            return None;
        }
        let bin = verify_ui::find_headless_browser()?;
        let address = format!("file://{}", path.display());
        let data = tokio::time::timeout(PATIENCE, shot(&bin, &self.root, &address, width, height))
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
}

async fn shot(
    bin: &Path,
    project: &Path,
    address: &str,
    width: f64,
    height: f64,
) -> Result<String, String> {
    let scale = (WIDTH / width).min(WIDTH / height).min(1.0);
    let (wide, tall) = (width.ceil() as u32, height.ceil() as u32);
    let mut browser = Browser::open(bin, wide, tall).await?;
    browser.ws.set_view(wide, tall, false, 1.0).await;
    browser.ws.keep_files_in(project).await?;
    browser.ws.go(address).await?;
    let made = browser
        .ws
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
