//! Making images, whichever way is set up.
//!
//! [`ImageProvider`] is the seam: [`GeminiImages`] sends the request to a model, and [`Plates`]
//! draws an abstract SVG on this machine, the same one every time for the same request. The
//! result always says which one ran, and a provider that fails is an error: a drawing is never
//! quietly put where a generated picture was asked for.
//!
//! The Gemini request shape follows `nb3.py` in google-gemini/demolab, Apache License 2.0,
//! Copyright 2026 Google LLC. One thing is deliberately different: that script sends a timed-out
//! request again. An image request that may have been accepted may also have been billed, so
//! here it is sent once and the failure is reported.
//!
//! # Limits
//!
//! `Plates` cannot draw a subject. It makes backgrounds and textures; pictures of things are
//! drawn as SVG by the model itself or need an image model. The cost of an image is not in the
//! response, so it is reported as unknown.

mod plates;

use async_trait::async_trait;
use base64::Engine as _;
use recode_core::Coded;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

pub use plates::{Plate, Plates};

pub const RATIOS: [&str; 14] = [
    "1:1", "2:3", "3:2", "3:4", "4:3", "4:5", "5:4", "9:16", "16:9", "21:9", "1:4", "4:1", "1:8",
    "8:1",
];
const MAX_IMAGE_BYTES: usize = 40 * 1024 * 1024;
const MAX_REFERENCES: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("the image request is not valid: {0}")]
    Request(String),
    #[error("{provider} refused the request ({status}): {message}")]
    Refused {
        provider: &'static str,
        status: u16,
        message: String,
    },
    /// Nothing says whether the request was run, so it was not sent again.
    #[error(
        "no usable answer from {provider}: {message}. The request was not sent again, because it may have been run and billed"
    )]
    Unknown {
        provider: &'static str,
        message: String,
    },
    #[error("{provider} answered without an image: {message}")]
    NoImage {
        provider: &'static str,
        message: String,
    },
}

impl Coded for ImageError {
    fn code(&self) -> &'static str {
        match self {
            Self::Request(_) => "image_request",
            Self::Refused { .. } => "image_refused",
            Self::Unknown { .. } => "image_unknown",
            Self::NoImage { .. } => "image_missing",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    #[default]
    Auto,
    Opaque,
    Transparent,
}

/// An image given along with the words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageRequest {
    pub prompt: String,
    pub ratio: String,
    /// `1K`, `2K` or `4K`.
    pub size: String,
    pub background: Background,
    pub references: Vec<Reference>,
    /// How to draw it when no image model is set up.
    pub plate: Plate,
}

impl ImageRequest {
    pub fn check(&self) -> Result<(), ImageError> {
        let fail = |text: String| Err(ImageError::Request(text));
        if self.prompt.trim().is_empty() || self.prompt.len() > 8_000 {
            return fail("`prompt` is 1 to 8,000 characters".into());
        }
        if !RATIOS.contains(&self.ratio.as_str()) {
            return fail(format!(
                "`{}` is not one of {}",
                self.ratio,
                RATIOS.join(", ")
            ));
        }
        if !["1K", "2K", "4K"].contains(&self.size.as_str()) {
            return fail(format!("`{}` is not 1K, 2K or 4K", self.size));
        }
        if self.references.len() > MAX_REFERENCES {
            return fail(format!("at most {MAX_REFERENCES} reference images"));
        }
        self.plate.check().map_err(ImageError::Request)
    }

    /// Width and height in parts, such as 16 and 9.
    fn parts(&self) -> (f64, f64) {
        self.ratio
            .split_once(':')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
            .unwrap_or((1.0, 1.0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MadeImage {
    /// `gemini` or `svg`.
    pub provider: &'static str,
    /// The model that made it, if one did.
    pub model: Option<String>,
    pub bytes: Vec<u8>,
    pub kind: ImageKind,
    /// Tokens as the service counted them. `None` when it did not say.
    pub tokens: Option<(u64, u64)>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Webp,
    Svg,
}

impl ImageKind {
    /// What the bytes are, going by the bytes.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            _ => {
                let head = &bytes[..bytes.len().min(512)];
                let text = String::from_utf8_lossy(head);
                let text = text.trim_start();
                (text.starts_with("<svg") || (text.starts_with("<?xml") && text.contains("<svg")))
                    .then_some(Self::Svg)
            }
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Svg => "svg",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Svg => "image/svg+xml",
        }
    }
}

#[async_trait]
pub trait ImageProvider: Send + Sync {
    /// `gemini` or `svg`.
    fn name(&self) -> &'static str;
    /// The web address the request goes to, so the gate can be told. `None` when it stays here.
    fn address(&self) -> Option<&str>;
    async fn make(&self, request: &ImageRequest) -> Result<MadeImage, ImageError>;
}

/// Google's Gemini image models over the Interactions API.
pub struct GeminiImages {
    client: reqwest::Client,
    url: String,
    model: String,
    key: String,
}

impl GeminiImages {
    pub const NAME: &'static str = "gemini";
    pub const DEFAULT_URL: &'static str =
        "https://generativelanguage.googleapis.com/v1beta/interactions";
    pub const DEFAULT_MODEL: &'static str = "gemini-nano-banana-3";
    const REVISION: &'static str = "2026-05-20";

    /// `url` other than the default must be https, or http to this machine.
    pub fn new(
        key: String,
        model: Option<String>,
        url: Option<String>,
    ) -> Result<Self, ImageError> {
        let url = url.unwrap_or_else(|| Self::DEFAULT_URL.into());
        let parsed = url::Url::parse(&url).map_err(|error| {
            ImageError::Request(format!("the image address is not valid: {error}"))
        })?;
        let local = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && local) {
            return Err(ImageError::Request(
                "the image address must be https".into(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .connect_timeout(Duration::from_secs(20))
            // The key must not follow a redirect to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| ImageError::Request(error.to_string()))?;
        Ok(Self {
            client,
            url,
            model: model.unwrap_or_else(|| Self::DEFAULT_MODEL.into()),
            key,
        })
    }

    fn payload(&self, request: &ImageRequest) -> Value {
        let mut input: Vec<Value> = request
            .references
            .iter()
            .map(|image| {
                json!({"type": "image", "mime_type": image.mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(&image.bytes)})
            })
            .collect();
        input.push(json!({"type": "text", "text": request.prompt}));
        json!({
            "model": self.model,
            "input": input,
            "response_format": {
                "type": "image",
                "mime_type": "image/png",
                "aspect_ratio": request.ratio,
                "image_size": request.size,
                "background": request.background,
            },
            "generation_config": {"thinking_level": "medium"},
        })
    }

    /// The service's text with the key taken out, in case it is echoed.
    fn clean(&self, text: &str) -> String {
        let text = if self.key.is_empty() {
            text.to_string()
        } else {
            text.replace(&self.key, "[key]")
        };
        text.chars().take(400).collect()
    }
}

#[async_trait]
impl ImageProvider for GeminiImages {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn address(&self) -> Option<&str> {
        Some(&self.url)
    }

    async fn make(&self, request: &ImageRequest) -> Result<MadeImage, ImageError> {
        request.check()?;
        let provider = Self::NAME;
        let unknown = |message: String| ImageError::Unknown { provider, message };
        let response = self
            .client
            .post(&self.url)
            .header("x-goog-api-key", &self.key)
            .header("Api-Revision", Self::REVISION)
            .json(&self.payload(request))
            .send()
            .await
            .map_err(|error| {
                let text = self.clean(&error.without_url().to_string());
                unknown(text)
            })?;
        let status = response.status();
        if response
            .content_length()
            .is_some_and(|size| size > (MAX_IMAGE_BYTES * 2) as u64)
        {
            return Err(unknown("the answer is too large".into()));
        }
        let body = response
            .bytes()
            .await
            .map_err(|error| unknown(self.clean(&error.without_url().to_string())))?;
        if !status.is_success() {
            let message = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|value| Some(value.pointer("/error/message")?.as_str()?.to_string()))
                .unwrap_or_else(|| {
                    String::from_utf8_lossy(&body[..body.len().min(400)]).into_owned()
                });
            return Err(ImageError::Refused {
                provider,
                status: status.as_u16(),
                message: self.clean(&message),
            });
        }
        let answer: Value = serde_json::from_slice(&body)
            .map_err(|error| unknown(format!("the answer is not JSON: {error}")))?;
        let missing = |message: String| ImageError::NoImage { provider, message };
        let content = || {
            answer["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|step| step["type"] == "model_output")
                .flat_map(|step| step["content"].as_array().into_iter().flatten())
        };
        let Some(data) = content()
            .filter(|part| part["type"] == "image")
            .find_map(|part| part["data"].as_str())
        else {
            let said: Vec<&str> = content().filter_map(|part| part["text"].as_str()).collect();
            let said = if said.is_empty() {
                answer["status"]
                    .as_str()
                    .unwrap_or("no reason given")
                    .to_string()
            } else {
                said.join(" ")
            };
            return Err(missing(self.clean(&said)));
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| missing(format!("the image is not valid base64: {error}")))?;
        let kind = ImageKind::of(&bytes).filter(|kind| *kind != ImageKind::Svg);
        let (Some(kind), true) = (kind, bytes.len() <= MAX_IMAGE_BYTES) else {
            return Err(missing(
                "the bytes are not a PNG, JPEG or WebP image of a usable size".into(),
            ));
        };
        let mut warnings = Vec::new();
        if request.background == Background::Transparent && !has_alpha(&bytes, kind) {
            warnings.push("a transparent background was asked for and the image has none".into());
        }
        let count = |name: &str| answer["usage"][name].as_u64();
        Ok(MadeImage {
            provider,
            model: Some(self.model.clone()),
            bytes,
            kind,
            tokens: count("total_input_tokens").zip(count("total_output_tokens")),
            warnings,
        })
    }
}

/// Whether the file can carry transparency, going by its header.
fn has_alpha(bytes: &[u8], kind: ImageKind) -> bool {
    match kind {
        // The colour type byte of the PNG header: 4 and 6 have an alpha channel, 3 may.
        ImageKind::Png => {
            matches!(bytes.get(25), Some(4 | 6))
                || bytes.windows(4).take(4096).any(|w| w == b"tRNS")
        }
        ImageKind::Jpeg => false,
        ImageKind::Webp | ImageKind::Svg => true,
    }
}
