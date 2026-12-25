//! Colours: parsing, contrast and the built-in palettes.
//!
//! Contrast follows WCAG 2.2 (relative luminance and the 4.5:1 and 3:1 thresholds).
//!
//! Limits: colours are sRGB only. CSS names other than `black`, `white` and `transparent`, and
//! wide-gamut forms such as `oklch()`, are not parsed; a browser reports computed colours as
//! `rgb()`, which is.

use serde::{Deserialize, Serialize};

/// An sRGB colour with alpha.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// 0 is clear, 1 is solid.
    pub a: f64,
}

impl Rgba {
    pub const fn solid(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// Parse `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)`, `black`, `white` or
    /// `transparent`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        match text.as_str() {
            "black" => return Some(Self::solid(0, 0, 0)),
            "white" => return Some(Self::solid(255, 255, 255)),
            "transparent" => {
                return Some(Self {
                    a: 0.0,
                    ..Self::solid(0, 0, 0)
                });
            }
            _ => {}
        }
        if let Some(hex) = text.strip_prefix('#') {
            if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let pair = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
            let nibble = |at: usize| Some(u8::from_str_radix(hex.get(at..=at)?, 16).ok()? * 17);
            return match hex.len() {
                3 => Some(Self::solid(nibble(0)?, nibble(1)?, nibble(2)?)),
                6 => Some(Self::solid(pair(0)?, pair(2)?, pair(4)?)),
                8 => Some(Self {
                    a: f64::from(pair(6)?) / 255.0,
                    ..Self::solid(pair(0)?, pair(2)?, pair(4)?)
                }),
                _ => None,
            };
        }
        let inner = text
            .strip_prefix("rgba(")
            .or_else(|| text.strip_prefix("rgb("))?
            .strip_suffix(')')?;
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|part| !part.is_empty())
            .collect();
        if !(3..=4).contains(&parts.len()) {
            return None;
        }
        let channel = |at: usize| {
            let value: f64 = parts.get(at)?.parse().ok()?;
            (0.0..=255.0)
                .contains(&value)
                .then_some(value.round() as u8)
        };
        let alpha = match parts.get(3) {
            None => 1.0,
            Some(part) => match part.strip_suffix('%') {
                Some(percent) => percent.parse::<f64>().ok()? / 100.0,
                None => part.parse().ok()?,
            },
        };
        Some(Self {
            a: alpha.clamp(0.0, 1.0),
            ..Self::solid(channel(0)?, channel(1)?, channel(2)?)
        })
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// This colour painted over a solid one.
    pub fn over(self, under: Rgba) -> Rgba {
        let mix = |top: u8, bottom: u8| {
            (f64::from(top) * self.a + f64::from(bottom) * (1.0 - self.a)).round() as u8
        };
        Rgba::solid(
            mix(self.r, under.r),
            mix(self.g, under.g),
            mix(self.b, under.b),
        )
    }

    /// WCAG relative luminance, 0 for black to 1 for white.
    pub fn luminance(self) -> f64 {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }
}

/// The WCAG contrast ratio of two solid colours, from 1 to 21.
pub fn contrast(first: Rgba, second: Rgba) -> f64 {
    let (a, b) = (first.luminance(), second.luminance());
    let (light, dark) = if a >= b { (a, b) } else { (b, a) };
    (light + 0.05) / (dark + 0.05)
}

/// The ratio text of this size needs for WCAG AA: 3 when large, 4.5 otherwise.
pub fn needed_contrast(font_px: f64, weight: f64) -> f64 {
    if font_px >= 24.0 || (font_px >= 18.66 && weight >= 700.0) {
        3.0
    } else {
        4.5
    }
}

/// The colours a drawing uses. Every built-in theme is checked in tests: text at 4.5:1 or more,
/// marks at 3:1 or more on the ground.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub ground: &'static str,
    pub ink: &'static str,
    pub muted: &'static str,
    pub hairline: &'static str,
    /// Fill behind groups and table stripes.
    pub wash: &'static str,
    /// Marks that are context for a highlighted one. At least 3:1 on the ground.
    pub quiet: &'static str,
    /// Marks for series, in order. Neighbours differ in lightness as well as hue, so they stay
    /// apart in greyscale and for common colour-vision differences.
    pub series: [&'static str; 8],
}

pub const LIGHT: Theme = Theme {
    ground: "#ffffff",
    ink: "#111111",
    muted: "#575b5f",
    hairline: "#d8dce0",
    wash: "#f3f5f7",
    quiet: "#8a9198",
    series: [
        "#1f5fbf", "#c2410c", "#0f766e", "#7a3fa8", "#8a6100", "#a3174f", "#35506b", "#4d7c0f",
    ],
};

pub const DARK: Theme = Theme {
    ground: "#14171a",
    ink: "#f2f4f5",
    muted: "#a9b0b6",
    hairline: "#363c42",
    wash: "#1d2125",
    quiet: "#6f7780",
    series: [
        "#7fb0ff", "#ff9a5c", "#4fd1c0", "#c99af0", "#e3b341", "#ff8fb4", "#a9c1d9", "#a8d15c",
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_in_the_forms_a_browser_and_a_person_write() {
        assert_eq!(Rgba::parse("#fff"), Some(Rgba::solid(255, 255, 255)));
        assert_eq!(
            Rgba::parse("rgb(17, 34, 51)"),
            Some(Rgba::solid(17, 34, 51))
        );
        assert_eq!(Rgba::parse("rgba(0,0,0,0.5)").unwrap().a, 0.5);
        assert_eq!(Rgba::parse("rgb(0 0 0 / 25%)").unwrap().a, 0.25);
        assert_eq!(Rgba::parse("#12345"), None);
        assert_eq!(Rgba::parse("rgb(300,0,0)"), None);
        assert_eq!(Rgba::parse("tomato"), None);
    }

    #[test]
    fn contrast_matches_the_published_examples() {
        let (white, black) = (Rgba::solid(255, 255, 255), Rgba::solid(0, 0, 0));
        assert!((contrast(white, black) - 21.0).abs() < 1e-9);
        let grey = Rgba::parse("#767676").unwrap();
        assert!((contrast(grey, white) - 4.54).abs() < 0.01);
        assert_eq!(needed_contrast(24.0, 400.0), 3.0);
        assert_eq!(needed_contrast(18.0, 700.0), 4.5);
    }

    #[test]
    fn built_in_themes_keep_text_and_marks_readable() {
        for theme in [LIGHT, DARK] {
            let ground = Rgba::parse(theme.ground).unwrap();
            let wash = Rgba::parse(theme.wash).unwrap();
            for text in [theme.ink, theme.muted] {
                assert!(contrast(Rgba::parse(text).unwrap(), ground) >= 4.5);
                assert!(contrast(Rgba::parse(text).unwrap(), wash) >= 4.5);
            }
            assert!(contrast(Rgba::parse(theme.quiet).unwrap(), ground) >= 3.0);
            // Series colours are also used for the direct labels, so they meet the text ratio.
            for mark in theme.series {
                assert!(
                    contrast(Rgba::parse(mark).unwrap(), ground) >= 4.5,
                    "{mark}"
                );
            }
        }
    }
}
