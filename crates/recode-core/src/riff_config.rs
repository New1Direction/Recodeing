//! Settings for the built-in riffs and the tools they bring.

use serde::{Deserialize, Serialize};

/// Where the pictures a riff asks for come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSource {
    /// Gemini when a key is set, drawn SVG plates otherwise. The result says which.
    #[default]
    Auto,
    /// Gemini only. Without a key the tool reports an error.
    Gemini,
    /// Drawn SVG plates only. Nothing is sent anywhere.
    Drawn,
}

/// Where the image key is looked for when `image_key_env` is not set, in this order.
pub const DEFAULT_IMAGE_KEY_ENVS: [&str; 2] = ["GEMINI_API_KEY", "GOOGLE_API_KEY"];

/// The `riffs` settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RiffSettings {
    /// Offer the riffs that come with Recodeing, their tools, and riffs loaded by the model. Off,
    /// `/name` still runs riffs from disk, and requests are the same as without this feature.
    pub builtin: bool,
    /// Tell the model when a request fits a riff, or the person when only they may start it.
    pub suggest: bool,
    /// Let riff tools read public web pages and search (`fetch_page`, `search_web`). The `web`
    /// settings choose the search service and the limits.
    pub web: bool,
    pub images: ImageSource,
    /// Environment variable holding the image key. Unset: `GEMINI_API_KEY`, then
    /// `GOOGLE_API_KEY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_key_env: Option<String>,
    /// The image model. Unset: the one this version was tested with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_model: Option<String>,
    /// The address image requests go to, for a gateway that speaks the same format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
}

impl Default for RiffSettings {
    fn default() -> Self {
        RiffSettings {
            builtin: true,
            suggest: true,
            web: false,
            images: ImageSource::Auto,
            image_key_env: None,
            image_model: None,
            image_url: None,
        }
    }
}
