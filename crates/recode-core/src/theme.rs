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
    /// Optional animated pixel-art backdrop scene id (`rainy-studio`, `low-orbit`, `sunfield`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
    /// Enable frosted-glass translucent surfaces over an animated backdrop scene.
    #[serde(default)]
    pub glass: bool,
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

/// Validate an optional built-in animated backdrop scene identifier.
pub fn valid_backdrop_id(id: &str) -> Option<&'static str> {
    match id.trim().to_ascii_lowercase().as_str() {
        "rainy-studio" => Some("rainy-studio"),
        "low-orbit" => Some("low-orbit"),
        "sunfield" => Some("sunfield"),
        "moon-keep" => Some("moon-keep"),
        "deep-reef" => Some("deep-reef"),
        "gas-station" => Some("gas-station"),
        "synth-grid" => Some("synth-grid"),
        _ => None,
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
        self.backdrop = self
            .backdrop
            .as_deref()
            .and_then(valid_backdrop_id)
            .map(str::to_owned);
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
            backdrop: None,
            glass: false,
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
            backdrop: None,
            glass: false,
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
            backdrop: None,
            glass: false,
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
            backdrop: None,
            glass: false,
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
            backdrop: Some("synth-grid".into()),
            glass: true,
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
            backdrop: None,
            glass: false,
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
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "rainy-studio".into(),
            name: "Rainy Studio".into(),
            description:
                "Cozy rain-streaked night window with warm amber desk lamp & frosted glass.".into(),
            author: Some("BackdropKit Style".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::CleanSans,
            radius: 12,
            backdrop: Some("rainy-studio".into()),
            glass: true,
            colors: ThemeColors {
                bg: "#101420".into(),
                rail: "#0b0f18".into(),
                panel: "#151c2c".into(),
                card: "#1b2438".into(),
                border: "#2c3954".into(),
                border_soft: "#212b40".into(),
                text: "#eef2ff".into(),
                muted: "#a5b4cf".into(),
                dim: "#6c7c9c".into(),
                accent: "#f59e0b".into(),
                accent_ink: "#1c1102".into(),
                secondary: "#7dd3fc".into(),
                danger: "#fb7185".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Rainy Studio".into()),
                empty_title: Some("Rain on the glass. Ready to focus.".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("☔ ".into()),
                tui_status_badge: Some("RAIN".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "low-orbit".into(),
            name: "Low Orbit".into(),
            description: "Earth curvature & emerald-cyan aurora over twinkling orbital starlight."
                .into(),
            author: Some("BackdropKit Style".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::Geometric,
            radius: 14,
            backdrop: Some("low-orbit".into()),
            glass: true,
            colors: ThemeColors {
                bg: "#090f1a".into(),
                rail: "#060b14".into(),
                panel: "#0e1728".into(),
                card: "#142138".into(),
                border: "#25395b".into(),
                border_soft: "#1b2a45".into(),
                text: "#eaf4ff".into(),
                muted: "#95b2d4".into(),
                dim: "#5e7999".into(),
                accent: "#38bdf8".into(),
                accent_ink: "#051924".into(),
                secondary: "#6ee7b7".into(),
                danger: "#f87171".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Low Orbit".into()),
                empty_title: Some("Telemetry nominal. Chart the build.".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("🛰 ".into()),
                tui_status_badge: Some("ORBIT".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "sunfield".into(),
            name: "Sunfield".into(),
            description: "Clock-reactive meadow sky & swaying pixel sunflowers from dawn to dusk."
                .into(),
            author: Some("BackdropKit Style".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::Editorial,
            radius: 12,
            backdrop: Some("sunfield".into()),
            glass: true,
            colors: ThemeColors {
                bg: "#161411".into(),
                rail: "#110f0c".into(),
                panel: "#1f1b15".into(),
                card: "#28231b".into(),
                border: "#423929".into(),
                border_soft: "#322b20".into(),
                text: "#fbf5e8".into(),
                muted: "#cbbd9f".into(),
                dim: "#8c7f67".into(),
                accent: "#facc15".into(),
                accent_ink: "#1c1502".into(),
                secondary: "#86efac".into(),
                danger: "#fb7185".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Sunfield Sky".into()),
                empty_title: Some("Golden hour on the horizon.".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("☀ ".into()),
                tui_status_badge: Some("SUN".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "moon-keep".into(),
            name: "Moon Keep".into(),
            description:
                "Castle spires & flickering torchlight beneath a luminous pixel full moon.".into(),
            author: Some("BackdropKit Style".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::Editorial,
            radius: 10,
            backdrop: Some("moon-keep".into()),
            glass: true,
            colors: ThemeColors {
                bg: "#11101d".into(),
                rail: "#0c0b16".into(),
                panel: "#18172b".into(),
                card: "#201f38".into(),
                border: "#363459".into(),
                border_soft: "#292845".into(),
                text: "#f1eeff".into(),
                muted: "#b1acd4".into(),
                dim: "#767199".into(),
                accent: "#c4b5fd".into(),
                accent_ink: "#140f2e".into(),
                secondary: "#fde68a".into(),
                danger: "#fca5a5".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Citadel Keep".into()),
                empty_title: Some("Watchtower lit. What shall we forge?".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("☾ ".into()),
                tui_status_badge: Some("MOON".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "deep-reef".into(),
            name: "Deep Reef".into(),
            description:
                "Sunlit ocean caustics, coral silhouettes & rising bubbles over deep teal glass."
                    .into(),
            author: Some("BackdropKit Style".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::CleanSans,
            radius: 14,
            backdrop: Some("deep-reef".into()),
            glass: true,
            colors: ThemeColors {
                bg: "#07181d".into(),
                rail: "#051216".into(),
                panel: "#0b2229".into(),
                card: "#102d36".into(),
                border: "#1c4a57".into(),
                border_soft: "#153842".into(),
                text: "#e6fbfc".into(),
                muted: "#8ec4cc".into(),
                dim: "#568a93".into(),
                accent: "#2dd4bf".into(),
                accent_ink: "#041c19".into(),
                secondary: "#fb923c".into(),
                danger: "#fb7185".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Abyssal Reef".into()),
                empty_title: Some("Calm currents below. Ready to dive.".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("◈ ".into()),
                tui_status_badge: Some("REEF".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "gas-station".into(),
            name: "Gas Station".into(),
            description:
                "Midnight roadside neon canopy whose price sign displays live chat tokens & cost."
                    .into(),
            author: Some("BackdropKit Style".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::StudioMono,
            radius: 8,
            backdrop: Some("gas-station".into()),
            glass: true,
            colors: ThemeColors {
                bg: "#12101a".into(),
                rail: "#0d0b14".into(),
                panel: "#191726".into(),
                card: "#221f33".into(),
                border: "#3b3556".into(),
                border_soft: "#2c2742".into(),
                text: "#f8f4ff".into(),
                muted: "#b9b0d4".into(),
                dim: "#7d749c".into(),
                accent: "#4ade80".into(),
                accent_ink: "#051c0d".into(),
                secondary: "#f472b6".into(),
                danger: "#fb7185".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Route 66 Neon".into()),
                empty_title: Some("Sign lit. Tank full. Ship it.".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("⛽ ".into()),
                tui_status_badge: Some("GAS".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "hermes-ares".into(),
            name: "Hermes Ares".into(),
            description:
                "Hermes-style volcanic obsidian skin with ember bronze accents & ASCII crest."
                    .into(),
            author: Some("Hermes / Community".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::StudioMono,
            radius: 8,
            backdrop: None,
            glass: false,
            colors: ThemeColors {
                bg: "#140d0c".into(),
                rail: "#0e0908".into(),
                panel: "#1c1311".into(),
                card: "#261a17".into(),
                border: "#442b24".into(),
                border_soft: "#33201b".into(),
                text: "#fdf2ea".into(),
                muted: "#cfaea0".into(),
                dim: "#8c6d60".into(),
                accent: "#ff6b35".into(),
                accent_ink: "#1c0902".into(),
                secondary: "#f4a261".into(),
                danger: "#ef4444".into(),
            },
            ascii: Some(AsciiMod {
                art: [
                    "   ╔╦╗╦ ╦╔═╗  ╔═╗╦═╗╔═╗╔═╗",
                    "    ║ ╠═╣║╣   ╠═╣╠╦╝║╣ ╚═╗",
                    "    ╩ ╩ ╩╚═╝  ╩ ╩╩╚═╚═╝╚═╝  // HERMES SKIN",
                ]
                .join("\n"),
                caption: Some("Ares War Room — crisp ember palette active".into()),
            }),
            ui: ThemeUiMod {
                brand_subtitle: Some("Hermes Ares".into()),
                empty_title: Some("Forge hot. Command the swarm.".into()),
                composer_placeholder: None,
                tui_prompt_prefix: Some("Ω ".into()),
                tui_status_badge: Some("ARES".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "nord-frost".into(),
            name: "Nord Frost".into(),
            description: "Clean Arctic slate surfaces with crisp frost cyan & aurora accents."
                .into(),
            author: Some("Claude Code / Nord".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::CleanSans,
            radius: 12,
            backdrop: None,
            glass: false,
            colors: ThemeColors {
                bg: "#1d222c".into(),
                rail: "#171c25".into(),
                panel: "#242a36".into(),
                card: "#2c3342".into(),
                border: "#3e485c".into(),
                border_soft: "#323a4b".into(),
                text: "#eceff4".into(),
                muted: "#aeb9cc".into(),
                dim: "#76839b".into(),
                accent: "#88c0d0".into(),
                accent_ink: "#0b1a20".into(),
                secondary: "#a3be8c".into(),
                danger: "#bf616a".into(),
            },
            ascii: None,
            ui: ThemeUiMod {
                brand_subtitle: Some("Arctic Studio".into()),
                empty_title: None,
                composer_placeholder: None,
                tui_prompt_prefix: None,
                tui_status_badge: Some("NORD".into()),
            },
            prompts: Vec::new(),
        },
        ThemePack {
            schema: Some("recode-theme@v1".into()),
            id: "studio-black".into(),
            name: "Studio Black".into(),
            description: "Near-black studio, quiet greys and one indigo accent.".into(),
            author: Some("Recodeing".into()),
            mode: ThemeMode::Dark,
            font: FontPreset::CleanSans,
            radius: 8,
            backdrop: None,
            glass: false,
            colors: ThemeColors {
                bg: "#08090a".into(),
                rail: "#050506".into(),
                panel: "#0f1011".into(),
                card: "#161719".into(),
                border: "#23252a".into(),
                border_soft: "#1a1b1e".into(),
                text: "#f7f8f8".into(),
                muted: "#8a8f98".into(),
                dim: "#62666d".into(),
                accent: "#828fff".into(),
                accent_ink: "#08090a".into(),
                secondary: "#f2c94c".into(),
                danger: "#eb5757".into(),
            },
            ascii: None,
            ui: ThemeUiMod::default(),
            prompts: Vec::new(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_black_is_a_near_black_builtin_with_one_accent() {
        let theme = builtin_themes()
            .into_iter()
            .find(|t| t.id == "studio-black")
            .expect("listed");
        assert_eq!(theme.name, "Studio Black");
        assert_eq!(theme.mode, ThemeMode::Dark);
        assert_eq!(theme.colors.bg, "#08090a");
        assert_eq!(theme.colors.card, "#161719");
        assert_eq!(theme.colors.dim, "#62666d");
        assert_eq!(theme.colors.accent, "#828fff");
        assert_eq!(theme.ui.tui_status_badge, None);
        assert!(theme.ascii.is_none());
    }

    #[test]
    fn builtin_themes_are_all_valid_and_unique() {
        let builtins = builtin_themes();
        assert_eq!(builtins.len(), 15);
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
