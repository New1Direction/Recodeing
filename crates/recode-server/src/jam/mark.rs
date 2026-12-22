//! One mark on a canvas: what an agent or a page may send, and what is kept of it.
//!
//! Everything sent is read into numbers, colours and a short id, and a field that is not known is
//! refused by name. Nothing else of what was sent is kept or passed on.
//!
//! Limits: a path, an ellipse or a rectangle, in one fill and one stroke colour.

use super::path::{self, Segment};
use super::raster::Rgb;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const MAX_LAYER: u64 = 9;
const DEFAULT_LAYER: u8 = 5;

/// What a mark looks like, for the model. Sent when a canvas opens, in a worker's brief, and with
/// a refusal, and not in the tool's own description, which every session pays for.
pub(super) const MARK_FORMAT: &str = "A mark is a path {\"d\":\"M10 10C…\"}, an ellipse \
{\"cx\",\"cy\",\"rx\",\"ry\",\"turn\"?} or a rect {\"x\",\"y\",\"w\",\"h\"}, with any of: \"fill\" and \
\"stroke\" (#rrggbb), \"width\" (stroke), \"opacity\" (0-1), \"blur\" (soft edge, in canvas units), \
\"layer\" (0 back to 9 front, 5 if left out), \"id\" (a name of your own: drawing it again replaces \
it in place). Up to 64 marks a call.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Mark {
    pub(super) id: String,
    pub(super) by: String,
    /// Its place among the marks of its layer. A replaced mark keeps the place it had.
    pub(super) z: u64,
    pub(super) layer: u8,
    pub(super) d: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) stroke: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) width: f64,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub(super) opacity: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) blur: f64,
    /// The box around it, `[x, y, w, h]`.
    #[serde(rename = "box")]
    pub(super) bounds: [i32; 4],
}

fn one() -> f64 {
    1.0
}
fn is_one(value: &f64) -> bool {
    *value == 1.0
}
fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

/// `#rgb` or `#rrggbb`.
pub(super) fn colour(text: &str) -> Option<Rgb> {
    let digits = text.trim().strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let number = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        3 => Some([8, 4, 0].map(|shift| ((number >> shift & 0xf) * 17) as u8)),
        6 => Some([16, 8, 0].map(|shift| (number >> shift & 0xff) as u8)),
        _ => None,
    }
}

pub(super) fn hex(colour: Rgb) -> String {
    format!("#{}", hex::encode(colour))
}

fn number(mark: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match mark.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a number")),
    }
}

fn needed(mark: &Map<String, Value>, key: &str) -> Result<f64, String> {
    number(mark, key)?.ok_or_else(|| format!("`{key}` is missing"))
}

fn paint(mark: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match mark.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text == "none" => Ok(None),
        Some(value) => value
            .as_str()
            .and_then(colour)
            .map(|rgb| Some(hex(rgb)))
            .ok_or_else(|| format!("`{key}` must be a colour like #c8a165")),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn outline(mark: &Map<String, Value>) -> Result<Vec<Segment>, String> {
    if let Some(data) = mark.get("d") {
        return path::parse(data.as_str().ok_or("`d` must be text")?);
    }
    if mark.contains_key("cx") {
        let turn = number(mark, "turn")?.unwrap_or(0.0);
        return path::ellipse(
            (needed(mark, "cx")?, needed(mark, "cy")?),
            (needed(mark, "rx")?, needed(mark, "ry")?),
            turn,
        );
    }
    if mark.contains_key("w") {
        return path::rectangle(
            (needed(mark, "x")?, needed(mark, "y")?),
            (needed(mark, "w")?, needed(mark, "h")?),
        );
    }
    Err("it needs `d`, or `cx cy rx ry`, or `x y w h`".to_string())
}

/// Reads one mark as it was sent. `fallback_id` names a mark that has no id.
pub(super) fn read_mark(value: &Value, by: &str, fallback_id: String) -> Result<Mark, String> {
    const KEYS: [&str; 18] = [
        "shape", "d", "cx", "cy", "rx", "ry", "turn", "x", "y", "w", "h", "fill", "stroke",
        "width", "opacity", "blur", "layer", "id",
    ];
    let mark = value.as_object().ok_or("it must be an object")?;
    if let Some(key) = mark.keys().find(|key| !KEYS.contains(&key.as_str())) {
        let key: String = key.chars().take(24).collect();
        return Err(format!("`{key}` is not a field of a mark"));
    }
    let segments = outline(mark)?;
    let fill = paint(mark, "fill")?;
    let stroke = paint(mark, "stroke")?;
    if fill.is_none() && stroke.is_none() {
        return Err("it has no `fill` and no `stroke`, so it would not show".to_string());
    }
    let width = number(mark, "width")?.unwrap_or(1.0).clamp(0.0, 400.0);
    let layer = match mark.get("layer") {
        None | Some(Value::Null) => DEFAULT_LAYER,
        Some(value) => value
            .as_u64()
            .filter(|layer| *layer <= MAX_LAYER)
            .and_then(|layer| u8::try_from(layer).ok())
            .ok_or("`layer` must be a whole number from 0 to 9")?,
    };
    let id = match mark.get("id") {
        None | Some(Value::Null) => fallback_id,
        Some(value) => value
            .as_str()
            .filter(|id| valid_id(id))
            .map(str::to_string)
            .ok_or("`id` must be 1 to 40 letters, digits, `-`, `_` or `.`")?,
    };
    Ok(Mark {
        id,
        by: by.to_string(),
        z: 0,
        layer,
        width: if stroke.is_some() { width } else { 0.0 },
        fill,
        stroke,
        opacity: number(mark, "opacity")?.unwrap_or(1.0).clamp(0.0, 1.0),
        blur: number(mark, "blur")?.unwrap_or(0.0).clamp(0.0, 200.0),
        bounds: path::bounds(&segments),
        d: path::to_data(&segments),
    })
}
