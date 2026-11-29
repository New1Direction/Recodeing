//! Declarative theme, ASCII banner, typography, and prompt-mod packs (`recode-theme@v1`).
//!
//! Pure types, built-in presets, validation, and sanitization live here; disk discovery lives in
//! `recode-ext::themes`.

use serde::{Deserialize, Serialize};

const MAX_ASCII_LINES: usize = 14;
const MAX_ASCII_LINE_CHARS: usize = 72;
const MAX_ASCII_BYTES: usize = 2048;
const MAX_PROMPTS: usize = 8;

/// Overall color scheme polarity for browser `color-scheme` and surface contrast tuning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// Offline-safe typography preset selectable globally or per theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FontPreset {
    #[default]
    CleanSans,
    Geometric,
    Editorial,
    StudioMono,
}

impl FontPreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CleanSans => "clean-sans",
            Self::Geometric => "geometric",
            Self::Editorial => "editorial",
            Self::StudioMono => "studio-mono",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "clean-sans" | "sans" | "clean" => Some(Self::CleanSans),
            "geometric" | "avenir" => Some(Self::Geometric),
            "editorial" | "serif" => Some(Self::Editorial),
            "studio-mono" | "mono" => Some(Self::StudioMono),
            _ => None,
        }
    }
}

/// Thirteen validated hex color tokens shared by the Web Dashboard and TUI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeColors {
    pub bg: String,
    pub rail: String,
    pub panel: String,
    pub card: String,
    pub border: String,
    pub border_soft: String,
    pub text: String,
    pub muted: String,
    pub dim: String,
    pub accent: String,
    pub accent_ink: String,
    pub secondary: String,
    pub danger: String,
}

/// Optional sanitized ASCII art banner displayed in empty workspace states.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsciiMod {
    pub art: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// Optional lightweight UI label/prompt overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeUiMod {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_prompt_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_status_badge: Option<String>,
}

/// A quick-prompt suggestion button bundled with a theme pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModPrompt {
    pub label: String,
    pub prompt: String,
}

const fn default_radius() -> u8 {
    12
}

/// A validated, sanitized Recodeing theme and customization pack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemePack {
    #[serde(default, rename = "$schema", skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub mode: ThemeMode,
    #[serde(default)]
    pub font: FontPreset,
    #[serde(default = "default_radius")]
    pub radius: u8,
    pub colors: ThemeColors,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ascii: Option<AsciiMod>,
    #[serde(default)]
    pub ui: ThemeUiMod,
    #[serde(default)]
    pub prompts: Vec<ModPrompt>,
}

/// Parse `#RRGGBB` or `#RGB` into `(r, g, b)`.
pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let trimmed = hex.trim();
    let raw = trimmed.strip_prefix('#')?;
    match raw.len() {
        6 => {
            if !raw.is_ascii() {
                return None;
            }
            let r = u8::from_str_radix(raw.get(0..2)?, 16).ok()?;
            let g = u8::from_str_radix(raw.get(2..4)?, 16).ok()?;
            let b = u8::from_str_radix(raw.get(4..6)?, 16).ok()?;
            Some((r, g, b))
        }
        3 => {
            if !raw.is_ascii() {
                return None;
            }
            let r = u8::from_str_radix(raw.get(0..1)?, 16).ok()? * 17;
            let g = u8::from_str_radix(raw.get(1..2)?, 16).ok()? * 17;
            let b = u8::from_str_radix(raw.get(2..3)?, 16).ok()? * 17;
            Some((r, g, b))
        }
        _ => None,
    }
}

/// Normalize `#RGB` or `#RRGGBB` into lowercase `#rrggbb`.
pub fn normalize_hex(hex: &str) -> Option<String> {
    let (r, g, b) = parse_hex_rgb(hex)?;
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Check whether `id` is a safe lowercase slug (`1..=48` ASCII chars, starting with `[a-z0-9]`).
pub fn valid_theme_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

fn is_bidi_or_unsafe_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200e}'
            | '\u{200f}'
            | '\u{061c}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Strip control characters and Unicode bidi overrides, then truncate to `max_chars`.
pub fn sanitize_inline(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|&ch| !ch.is_control() && !is_bidi_or_unsafe_char(ch))
        .take(max_chars)
        .collect()
}

/// Normalize newlines, strip control/bidi characters, and enforce size bounds on ASCII art.
pub fn sanitize_ascii_art(art: &str) -> Option<String> {
    let normalized = art.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut total_bytes = 0usize;

    for raw_line in normalized.lines().take(MAX_ASCII_LINES) {
        let clean_line: String = raw_line
            .chars()
            .filter(|&ch| !ch.is_control() && !is_bidi_or_unsafe_char(ch))
            .take(MAX_ASCII_LINE_CHARS)
            .collect();
        let clean_line = clean_line.trim_end().to_owned();
        let added_bytes = clean_line.len() + usize::from(!lines.is_empty());
        if total_bytes + added_bytes > MAX_ASCII_BYTES {
            break;
        }
        total_bytes += added_bytes;
        lines.push(clean_line);
    }

    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn clean_opt(opt: Option<String>, max_chars: usize) -> Option<String> {
    opt.map(|s| sanitize_inline(s.trim(), max_chars))
        .filter(|s| !s.is_empty())
}

impl ThemeColors {
    fn normalize(self) -> Result<Self, String> {
        let check = |field: &str, val: &str| -> Result<String, String> {
            normalize_hex(val).ok_or_else(|| format!("invalid hex color for `colors.{field}`"))
        };
        Ok(Self {
            bg: check("bg", &self.bg)?,
            rail: check("rail", &self.rail)?,
            panel: check("panel", &self.panel)?,
            card: check("card", &self.card)?,
            border: check("border", &self.border)?,
            border_soft: check("border_soft", &self.border_soft)?,
            text: check("text", &self.text)?,
            muted: check("muted", &self.muted)?,
            dim: check("dim", &self.dim)?,
            accent: check("accent", &self.accent)?,
            accent_ink: check("accent_ink", &self.accent_ink)?,
            secondary: check("secondary", &self.secondary)?,
            danger: check("danger", &self.danger)?,
        })
    }
}

impl ThemePack {
    /// Validate required fields, normalize colors, and sanitize optional display/ASCII strings.
    pub fn validate_and_normalize(mut self) -> Result<Self, String> {
        let id = self.id.trim().to_ascii_lowercase();
        if !valid_theme_id(&id) {
            return Err("invalid theme `id`: must match ^[a-z0-9][a-z0-9_-]{0,47}$".into());
        }
        let name = sanitize_inline(self.name.trim(), 48);
        if name.is_empty() {
            return Err("theme `name` must not be empty".into());
        }
        self.id = id;
        self.name = name;
        self.description = sanitize_inline(self.description.trim(), 140);
        self.author = clean_opt(self.author, 48);
        self.radius = self.radius.min(20);
        self.colors = self.colors.normalize()?;
        self.ascii = self.ascii.and_then(|ascii| {
            sanitize_ascii_art(&ascii.art).map(|art| AsciiMod {
                art,
                caption: clean_opt(ascii.caption, 80),
            })
        });
        self.ui = ThemeUiMod {
            brand_subtitle: clean_opt(self.ui.brand_subtitle, 32),
            empty_title: clean_opt(self.ui.empty_title, 72),
            composer_placeholder: clean_opt(self.ui.composer_placeholder, 96),
            tui_prompt_prefix: self
                .ui
                .tui_prompt_prefix
                .map(|s| sanitize_inline(&s, 8))
                .filter(|s| !s.trim().is_empty()),
            tui_status_badge: clean_opt(self.ui.tui_status_badge, 16),
        };
        self.prompts = self
            .prompts
            .into_iter()
            .filter_map(|p| {
                let label = sanitize_inline(p.label.trim(), 32);
                let prompt = sanitize_inline(p.prompt.trim(), 1024);
                if label.is_empty() || prompt.is_empty() {
                    None
                } else {
                    Some(ModPrompt { label, prompt })
                }
            })
            .take(MAX_PROMPTS)
            .collect();
        Ok(self)
    }

    /// Return the default built-in theme (`prism`).
    pub fn builtin_default() -> Self {
        Self {
            schema: Some("recode-theme@v1".into()),
            id: "prism".into(),
            name: "Prism Craft".into(),
            description: "Crisp dark studio with mint & violet accents.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::CleanSans,
            radius: 12,
            colors: ThemeColors {
                bg: "#131317".into(),
                rail: "#101014".into(),
                panel: "#18181f".into(),
                card: "#1d1d26".into(),
                border: "#2d2c3a".into(),
                border_soft: "#242330".into(),
                text: "#f3f1f8".into(),
                muted: "#a5a0b5".into(),
                dim: "#736e84".into(),
                accent: "#a7f3d0".into(),
                accent_ink: "#0a1f17".into(),
                secondary: "#c4b5fd".into(),
                danger: "#fda4af".into(),
            },
            ascii: None,
            ui: ThemeUiMod::default(),
            prompts: Vec::new(),
        }
    }
}

/// Curated built-in themes available out of the box across Web Dashboard and TUI.
pub fn builtin_themes() -> Vec<ThemePack> {
    vec![
        ThemePack::builtin_default(),
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "amber-crt".into(),
            name: "Amber CRT".into(),
            description: "Warm retro phosphor terminal with studio monospace & ASCII deck.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::StudioMono,
            radius: 6,
            colors: ThemeColors {
                bg: "#110e09".into(),
                rail: "#0c0905".into(),
                panel: "#19140c".into(),
                card: "#211a10".into(),
                border: "#3b2f1c".into(),
                border_soft: "#2b2214".into(),
                text: "#ffe9b8".into(),
                muted: "#c7a76c".into(),
                dim: "#8c7244".into(),
                accent: "#ffb000".into(),
                accent_ink: "#140d00".into(),
                secondary: "#ffd166".into(),
                danger: "#ff6b6b".into(),
            },
            ascii: Some(AsciiMod {
                art: [
                    "┌──────────────────────────────────────────┐",
                    "│  ╔═╗╔═╗╔═╗╔═╗╔╦╗╔═╗╦╔╗╔╔═╗  // PHOSPHOR  │",
                    "│  ╠╦╝║╣ ║  ║ ║ ║║║╣ ║║║║║ ╦  SIGNAL LOCK  │",
                    "│  ╩╚═╚═╝╚═╝╚═╝═╩╝╚═╝╩╝╚╝╚═╝  [ CRT-80 ]   │",
                    "└──────────────────────────────────────────┘",
                ]
                .join("\n"),
                caption: Some("Phosphor deck ready — local workspace channel active".into()),
            }),
            ui: ThemeUiMod {
                brand_subtitle: Some("Phosphor Deck".into()),
                empty_title: Some("Signal locked. Ready to build.".into()),
                composer_placeholder: Some("Enter command or ask Recodeing… (@ files)".into()),
                tui_prompt_prefix: Some("λ ".into()),
                tui_status_badge: Some("CRT".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "tokyo-night".into(),
            name: "Tokyo Night".into(),
            description: "Deep midnight slate with cobalt & soft lavender highlights.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::CleanSans,
            radius: 12,
            colors: ThemeColors {
                bg: "#16161e".into(),
                rail: "#121219".into(),
                panel: "#1a1b26".into(),
                card: "#212333".into(),
                border: "#333754".into(),
                border_soft: "#26293d".into(),
                text: "#e2e8f8".into(),
                muted: "#9aa5ce".into(),
                dim: "#687096".into(),
                accent: "#7aa2f7".into(),
                accent_ink: "#0b1120".into(),
                secondary: "#bb9af7".into(),
                danger: "#f7768e".into(),
            },
            ascii: Some(AsciiMod {
                art: [
                    "   /\\   RECODEING :: TOKYO NIGHT",
                    "  /  \\  ─────────────────────────",
                    " /_/\\_\\  parallel agents · local",
                ]
                .join("\n"),
                caption: Some("Night studio mode".into()),
            }),
            ui: ThemeUiMod {
                brand_subtitle: Some("Night Studio".into()),
                empty_title: None,
                composer_placeholder: None,
                tui_prompt_prefix: None,
                tui_status_badge: Some("NIGHT".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "catppuccin-mocha".into(),
            name: "Catppuccin Mocha".into(),
            description: "Soothing pastel palette with warm espresso surfaces.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::Geometric,
            radius: 14,
            colors: ThemeColors {
                bg: "#181825".into(),
                rail: "#11111b".into(),
                panel: "#1e1e2e".into(),
                card: "#262639".into(),
                border: "#3b3c54".into(),
                border_soft: "#2e2f44".into(),
                text: "#cdd6f4".into(),
                muted: "#a6adc8".into(),
                dim: "#7f849c".into(),
                accent: "#a6e3a1".into(),
                accent_ink: "#0e1c11".into(),
                secondary: "#cba6f7".into(),
                danger: "#f38ba8".into(),
            },
            ascii: Some(AsciiMod {
                art: [
                    "   /\\_/\\   ( recodeing )",
                    "  ( o.o )   mocha lounge · ready",
                    "   > ^ <",
                ]
                .join("\n"),
                caption: Some("Warm pastel workspace".into()),
            }),
            ui: ThemeUiMod {
                brand_subtitle: Some("Mocha Lounge".into()),
                empty_title: None,
                composer_placeholder: None,
                tui_prompt_prefix: Some("» ".into()),
                tui_status_badge: None,
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "synthwave".into(),
            name: "Synthwave '84".into(),
            description: "Outrun neon cyan & magenta over deep ultraviolet glass.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::StudioMono,
            radius: 10,
            colors: ThemeColors {
                bg: "#140f24".into(),
                rail: "#0f0b1c".into(),
                panel: "#1b1430".into(),
                card: "#241b3f".into(),
                border: "#3f2d68".into(),
                border_soft: "#2d204d".into(),
                text: "#f4efff".into(),
                muted: "#b7a7db".into(),
                dim: "#8171a8".into(),
                accent: "#36f9f6".into(),
                accent_ink: "#081b1c".into(),
                secondary: "#ff7edb".into(),
                danger: "#fe4450".into(),
            },
            ascii: Some(AsciiMod {
                art: [
                    "  __  ___  __  __  ___  ___  _  _  __",
                    " | _\\| __|/ _||  \\| __||_ _|| \\| |/ _|",
                    " | v / _|| (_ | D | _|  | | | \\  | (_ |",
                    " |_|_\\___|\\__||__/|___||___||_|\\_|\\__|",
                ]
                .join("\n"),
                caption: Some("Synth Deck // 1984 Horizon".into()),
            }),
            ui: ThemeUiMod {
                brand_subtitle: Some("Synth Deck".into()),
                empty_title: Some("Neon grid online. What are we shipping?".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some(">> ".into()),
                tui_status_badge: Some("84".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "paper-light".into(),
            name: "Paper Studio".into(),
            description: "Warm editorial daylight canvas with crisp ink contrast.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Light,
            font: FontPreset::Editorial,
            radius: 12,
            colors: ThemeColors {
                bg: "#f7f5f0".into(),
                rail: "#efece4".into(),
                panel: "#ffffff".into(),
                card: "#faf8f4".into(),
                border: "#dcd6c8".into(),
                border_soft: "#e8e3d8".into(),
                text: "#1c1917".into(),
                muted: "#57534e".into(),
                dim: "#78716c".into(),
                accent: "#0f766e".into(),
                accent_ink: "#ffffff".into(),
                secondary: "#6d28d9".into(),
                danger: "#dc2626".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Editorial Light".into()),
                empty_title: None,
                composer_placeholder: None,
                tui_prompt_prefix: None,
                tui_status_badge: Some("PAPER".into()),
            },
            prompts: Vec::new(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_are_all_valid_and_unique() {
        let builtins = builtin_themes();
        assert_eq!(builtins.len(), 6);
        let mut seen = std::collections::HashSet::new();
        for theme in builtins {
            let id = theme.id.clone();
            assert!(seen.insert(id.clone()), "duplicate builtin id {id}");
            let normalized = theme.validate_and_normalize().expect("valid builtin");
            assert_eq!(normalized.id, id);
        }
    }

    #[test]
    fn hex_parsing_handles_short_and_long_forms() {
        assert_eq!(parse_hex_rgb("#a7f3d0"), Some((0xa7, 0xf3, 0xd0)));
        assert_eq!(parse_hex_rgb("#AbC"), Some((0xaa, 0xbb, 0xcc)));
        assert_eq!(normalize_hex("#FFF").as_deref(), Some("#ffffff"));
        assert_eq!(parse_hex_rgb("red"), None);
        assert_eq!(parse_hex_rgb("#12345"), None);
    }

    #[test]
    fn invalid_color_or_id_is_rejected() {
        let mut bad = ThemePack::builtin_default();
        bad.id = "../escape".into();
        assert!(bad.validate_and_normalize().is_err());

        let mut bad_hex = ThemePack::builtin_default();
        bad_hex.colors.bg = "javascript:alert(1)".into();
        assert!(bad_hex.validate_and_normalize().is_err());
    }

    #[test]
    fn ascii_sanitization_strips_controls_bidi_and_truncates() {
        let dirty = "\x1b[31mRED\x1b[0m\u{202e}spoof\nsecond line\r\n";
        let clean = sanitize_ascii_art(dirty).expect("non-empty");
        assert!(!clean.contains('\x1b'));
        assert!(!clean.contains('\u{202e}'));
        assert_eq!(clean, "[31mRED[0mspoof\nsecond line");
    }
}
