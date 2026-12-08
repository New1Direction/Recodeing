//! Built-in, user, and project theme pack discovery (`recode-theme@v1`).

use crate::fsutil::{ReadError, read_text};
use crate::jsonc;
use crate::warning::Warning;
use recode_core::paths::{Dirs, project_themes_dir};
use recode_core::theme::{
    ThemeColors, ThemeMode, ThemePack, ThemeUiMod, builtin_themes, normalize_hex, parse_hex_rgb,
};
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_THEME_BYTES: u64 = 32 * 1024;
const MAX_THEMES_PER_DIR: usize = 64;

/// Where a theme pack came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSource {
    Builtin,
    User,
    Project,
}

/// A discovered theme pack paired with its provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiscoveredTheme {
    pub theme: ThemePack,
    pub source: ThemeSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// All available themes and any non-fatal warnings encountered while scanning disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ThemeSet {
    pub themes: Vec<DiscoveredTheme>,
    pub warnings: Vec<Warning>,
}

impl ThemeSet {
    /// Look up a discovered theme by id (case-insensitive).
    pub fn get(&self, id: &str) -> Option<&DiscoveredTheme> {
        let needle = id.trim().to_ascii_lowercase();
        self.themes.iter().find(|item| item.theme.id == needle)
    }

    /// Resolve a theme id, falling back to the built-in default (`prism`) when absent or unknown.
    pub fn resolve(&self, id: Option<&str>) -> ThemePack {
        if let Some(id) = id
            && let Some(found) = self.get(id)
        {
            return found.theme.clone();
        }
        self.get("prism")
            .map(|found| found.theme.clone())
            .unwrap_or_else(ThemePack::builtin_default)
    }
}

fn is_theme_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("json" | "jsonc")
    )
}

#[derive(Deserialize)]
struct ClaudeCodeThemeFile {
    name: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    overrides: Option<BTreeMap<String, String>>,
    #[serde(default)]
    colors: Option<serde_json::Value>,
    #[serde(default)]
    id: Option<String>,
}

fn slugify_claude_id(path: &Path, name: &str) -> String {
    let raw = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let mut slug = String::from("claude-");
    let mut prev_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && slug.len() > 7 {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 46 {
            break;
        }
    }
    let clean = slug.trim_end_matches('-');
    if clean.len() <= 7 {
        "claude-custom".to_string()
    } else {
        clean.to_string()
    }
}

fn parse_claude_code_theme(path: &Path, text: &str) -> Option<ThemePack> {
    let raw: ClaudeCodeThemeFile = jsonc::parse_as(text).ok()?;
    // If a file declares explicit Recode theme fields (`id` or `colors`), validate strictly as ThemePack.
    if raw.colors.is_some() || raw.id.is_some() {
        return None;
    }
    let overrides = raw.overrides?;
    let is_light = raw
        .base
        .as_deref()
        .is_some_and(|b| b.trim().eq_ignore_ascii_case("light"));
    let base_pack = if is_light {
        builtin_themes()
            .into_iter()
            .find(|t| t.id == "paper-light")
            .unwrap_or_else(ThemePack::builtin_default)
    } else {
        ThemePack::builtin_default()
    };

    let pick_hex = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(val) = overrides.get(*k)
                && let Some(hex) = normalize_hex(val)
            {
                return Some(hex);
            }
        }
        None
    };

    let mut colors: ThemeColors = base_pack.colors;
    if let Some(hex) = pick_hex(&["background", "bg", "surface"]) {
        colors.bg = hex;
    }
    if let Some(hex) = pick_hex(&["rail", "sidebar"]) {
        colors.rail = hex;
    }
    if let Some(hex) = pick_hex(&["panel"]) {
        colors.panel = hex;
    }
    if let Some(hex) = pick_hex(&["card"]) {
        colors.card = hex;
    }
    if let Some(hex) = pick_hex(&["text", "foreground"]) {
        colors.text = hex;
    }
    if let Some(hex) = pick_hex(&["muted", "secondaryText"]) {
        colors.muted = hex;
    }
    if let Some(hex) = pick_hex(&["claude", "accent", "primary"]) {
        colors.accent = hex;
    }
    if let Some(hex) = pick_hex(&["success", "secondary", "diffAdded"]) {
        colors.secondary = hex;
    }
    if let Some(hex) = pick_hex(&["error", "danger", "diffRemoved"]) {
        colors.danger = hex;
    }

    let id = slugify_claude_id(path, &raw.name);
    let pack = ThemePack {
        schema: Some("claude-code-theme@v1".into()),
        id,
        name: raw.name,
        description: "Imported Claude Code theme override.".into(),
        author: Some("Claude Code Theme".into()),
        mode: if is_light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        },
        font: base_pack.font,
        radius: 12,
        backdrop: None,
        glass: false,
        colors,
        ascii: None,
        ui: ThemeUiMod {
            brand_subtitle: Some("Claude Theme".into()),
            ..ThemeUiMod::default()
        },
        prompts: Vec::new(),
    };
    pack.validate_and_normalize().ok()
}

fn scan_dir(
    dir: &Path,
    source: ThemeSource,
    by_id: &mut BTreeMap<String, DiscoveredTheme>,
    builtin_order: &[String],
    warnings: &mut Vec<Warning>,
    overwrite_existing: bool,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            warnings.push(
                Warning::new(
                    "theme_dir_unreadable",
                    format!("could not read themes directory: {err}"),
                )
                .at(dir),
            );
            return;
        }
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_theme_file(&path) {
            paths.push(path);
        }
    }
    paths.sort();

    for path in paths.into_iter().take(MAX_THEMES_PER_DIR) {
        let file = match read_text(&path, MAX_THEME_BYTES) {
            Ok(file) => file,
            Err(ReadError::NotText) => {
                warnings.push(
                    Warning::new("theme_unreadable", "theme file is not UTF-8 text").at(&path),
                );
                continue;
            }
            Err(ReadError::Io(err)) => {
                warnings.push(
                    Warning::new("theme_unreadable", format!("could not read theme: {err}"))
                        .at(&path),
                );
                continue;
            }
        };
        if file.truncated {
            warnings.push(
                Warning::new(
                    "theme_too_large",
                    format!("theme exceeds {} KiB limit", MAX_THEME_BYTES / 1024),
                )
                .at(&path),
            );
            continue;
        }
        let parsed = match jsonc::parse_as::<ThemePack>(&file.text) {
            Ok(pack) => pack,
            Err(err) => {
                if let Some(claude_theme) = parse_claude_code_theme(&path, &file.text) {
                    let id = claude_theme.id.clone();
                    if overwrite_existing || !by_id.contains_key(&id) {
                        by_id.insert(
                            id,
                            DiscoveredTheme {
                                theme: claude_theme,
                                source,
                                path: Some(path),
                            },
                        );
                    }
                    continue;
                }
                warnings.push(
                    Warning::new("theme_invalid", format!("invalid theme JSON: {err}")).at(&path),
                );
                continue;
            }
        };
        match parsed.validate_and_normalize() {
            Ok(theme) => {
                let id = theme.id.clone();
                let _ = builtin_order;
                if overwrite_existing || !by_id.contains_key(&id) {
                    by_id.insert(
                        id,
                        DiscoveredTheme {
                            theme,
                            source,
                            path: Some(path),
                        },
                    );
                }
            }
            Err(err) => {
                warnings.push(Warning::new("theme_invalid", err).at(&path));
            }
        }
    }
}

fn mix_hex(a: &str, b: &str, weight_b: f32) -> String {
    let (ar, ag, ab) = parse_hex_rgb(a).unwrap_or((16, 18, 24));
    let (br, bg, bb) = parse_hex_rgb(b).unwrap_or((230, 235, 240));
    let t = weight_b.clamp(0.0, 1.0);
    let blend = |x: u8, y: u8| -> u8 {
        ((f32::from(x) * (1.0 - t) + f32::from(y) * t).round()).clamp(0.0, 255.0) as u8
    };
    format!(
        "#{:02x}{:02x}{:02x}",
        blend(ar, br),
        blend(ag, bg),
        blend(ab, bb)
    )
}

fn luminance(hex: &str) -> f32 {
    let (r, g, b) = parse_hex_rgb(hex).unwrap_or((16, 18, 24));
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    for (idx, ch) in line.char_indices() {
        match (quote, ch) {
            (None, '"' | '\'') => quote = Some(ch),
            (Some(q), c) if q == c => quote = None,
            (None, '#') => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn parse_omarchy_colors_toml(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        let Some((key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let val = raw_val
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .trim();
        if let Some(hex) = normalize_hex(val) {
            map.insert(key, hex);
        }
    }
    map
}

fn discover_omarchy_theme_in(
    theme_dir: &Path,
    warnings: &mut Vec<Warning>,
) -> Option<DiscoveredTheme> {
    let colors_path = theme_dir.join("colors.toml");
    let file = match read_text(&colors_path, MAX_THEME_BYTES) {
        Ok(file) => file,
        Err(ReadError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(ReadError::NotText) => {
            warnings.push(
                Warning::new("theme_unreadable", "Omarchy colors.toml is not UTF-8 text")
                    .at(&colors_path),
            );
            return None;
        }
        Err(ReadError::Io(err)) => {
            warnings.push(
                Warning::new(
                    "theme_unreadable",
                    format!("could not read Omarchy colors.toml: {err}"),
                )
                .at(&colors_path),
            );
            return None;
        }
    };
    if file.truncated {
        warnings.push(
            Warning::new(
                "theme_too_large",
                format!(
                    "Omarchy colors.toml exceeds {} KiB limit",
                    MAX_THEME_BYTES / 1024
                ),
            )
            .at(&colors_path),
        );
        return None;
    }

    let table = parse_omarchy_colors_toml(&file.text);
    let bg = table
        .get("background")
        .or_else(|| table.get("color0"))
        .cloned()?;
    let fg = table
        .get("foreground")
        .or_else(|| table.get("color7"))
        .cloned()?;

    let is_light = luminance(&bg) > 128.0;
    let accent = table
        .get("accent")
        .or_else(|| table.get("color4"))
        .or_else(|| table.get("color6"))
        .cloned()
        .unwrap_or_else(|| {
            if is_light {
                "#0f766e".into()
            } else {
                "#5eead4".into()
            }
        });
    let accent_ink = if luminance(&accent) > 140.0 {
        "#091017".to_string()
    } else {
        "#f8fafc".to_string()
    };
    let secondary = table
        .get("color5")
        .or_else(|| table.get("color2"))
        .cloned()
        .unwrap_or_else(|| accent.clone());
    let danger = table.get("color1").cloned().unwrap_or_else(|| {
        if is_light {
            "#dc2626".into()
        } else {
            "#f87171".into()
        }
    });

    let pack = ThemePack {
        schema: Some("omarchy-theme@v1".into()),
        id: "omarchy".into(),
        name: "Omarchy (System)".into(),
        description: "Synced from Omarchy current theme (colors.toml).".into(),
        author: Some("Omarchy".into()),
        mode: if is_light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        },
        font: Default::default(),
        radius: 12,
        backdrop: None,
        glass: false,
        colors: ThemeColors {
            bg: bg.clone(),
            rail: mix_hex(&bg, &fg, if is_light { 0.04 } else { 0.02 }),
            panel: mix_hex(&bg, &fg, 0.05),
            card: mix_hex(&bg, &fg, 0.09),
            border: mix_hex(&bg, &fg, 0.22),
            border_soft: mix_hex(&bg, &fg, 0.13),
            text: fg.clone(),
            muted: mix_hex(&fg, &bg, 0.30),
            dim: mix_hex(&fg, &bg, 0.50),
            accent,
            accent_ink,
            secondary,
            danger,
        },
        ascii: None,
        ui: ThemeUiMod {
            brand_subtitle: Some("Omarchy".into()),
            ..ThemeUiMod::default()
        },
        prompts: Vec::new(),
    };

    match pack.validate_and_normalize() {
        Ok(theme) => Some(DiscoveredTheme {
            theme,
            source: ThemeSource::User,
            path: Some(colors_path),
        }),
        Err(err) => {
            warnings.push(Warning::new("theme_invalid", err).at(&colors_path));
            None
        }
    }
}

fn discover_omarchy_theme(dirs: &Dirs, warnings: &mut Vec<Warning>) -> Option<DiscoveredTheme> {
    let dir = match std::env::var_os("OMARCHY_THEME_DIR") {
        Some(raw) if !raw.is_empty() => PathBuf::from(raw),
        _ => dirs
            .home
            .join(".config")
            .join("omarchy")
            .join("current")
            .join("theme"),
    };
    discover_omarchy_theme_in(&dir, warnings)
}

/// Discover built-in, Omarchy system (`~/.config/omarchy/current/theme`), Claude Code
/// (`~/.claude/themes`), user (`~/.config/recode/themes`), and project (`<root>/.recode/themes`)
/// themes without touching the network or failing on malformed files.
pub fn discover(dirs: &Dirs, project_root: Option<&Path>) -> ThemeSet {
    let mut warnings = Vec::new();
    let mut by_id: BTreeMap<String, DiscoveredTheme> = BTreeMap::new();
    let mut builtin_order = Vec::new();

    for builtin in builtin_themes() {
        let id = builtin.id.clone();
        builtin_order.push(id.clone());
        by_id.insert(
            id,
            DiscoveredTheme {
                theme: builtin,
                source: ThemeSource::Builtin,
                path: None,
            },
        );
    }

    if let Some(omarchy) = discover_omarchy_theme(dirs, &mut warnings) {
        by_id.insert(omarchy.theme.id.clone(), omarchy);
    }

    let claude_themes_dir = dirs.home.join(".claude").join("themes");
    scan_dir(
        &claude_themes_dir,
        ThemeSource::User,
        &mut by_id,
        &builtin_order,
        &mut warnings,
        false,
    );

    scan_dir(
        &dirs.user_themes(),
        ThemeSource::User,
        &mut by_id,
        &builtin_order,
        &mut warnings,
        true,
    );
    if let Some(root) = project_root {
        scan_dir(
            &project_themes_dir(root),
            ThemeSource::Project,
            &mut by_id,
            &builtin_order,
            &mut warnings,
            true,
        );
    }

    let mut themes = Vec::with_capacity(by_id.len());
    for id in &builtin_order {
        if let Some(item) = by_id.remove(id) {
            themes.push(item);
        }
    }
    themes.extend(by_id.into_values());

    ThemeSet { themes, warnings }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn dirs_in(tmp: &TempDir) -> Dirs {
        Dirs {
            home: tmp.path().to_path_buf(),
            config: tmp.path().join("config"),
            data: tmp.path().join("data"),
            cache: tmp.path().join("cache"),
        }
    }

    #[test]
    fn missing_directories_yield_builtins_with_no_warnings() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        let set = discover(&dirs, Some(tmp.path()));
        assert!(set.warnings.is_empty());
        assert_eq!(set.themes.len(), 15);
        assert_eq!(set.resolve(None).id, "prism");
    }

    #[test]
    fn loads_jsonc_user_theme_and_project_override() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        fs::create_dir_all(dirs.user_themes()).unwrap();
        fs::create_dir_all(project_themes_dir(tmp.path())).unwrap();

        let sample = r##"{
            // JSONC comment supported
            "id": "neon-user",
            "name": "Neon User",
            "colors": {
                "bg": "#090a0f", "rail": "#06070a", "panel": "#10121b", "card": "#161926",
                "border": "#262b40", "border_soft": "#1b1f30", "text": "#f1f5f9",
                "muted": "#94a3b8", "dim": "#64748b", "accent": "#22d3ee",
                "accent_ink": "#04161a", "secondary": "#f472b6", "danger": "#fb7185",
            },
            "ascii": { "art": "  /\\\\\n /  \\\\\n" }
        }"##;
        fs::write(dirs.user_themes().join("neon.jsonc"), sample).unwrap();

        let project_override = sample
            .replace("\"neon-user\"", "\"amber-crt\"")
            .replace("\"Neon User\"", "\"Project Amber\"");
        fs::write(
            project_themes_dir(tmp.path()).join("amber.json"),
            project_override,
        )
        .unwrap();

        let set = discover(&dirs, Some(tmp.path()));
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        assert_eq!(set.themes.len(), 16);
        let custom = set.get("neon-user").expect("neon-user");
        assert_eq!(custom.source, ThemeSource::User);
        assert!(custom.theme.ascii.is_some());

        let overridden = set.get("amber-crt").expect("overridden amber-crt");
        assert_eq!(overridden.source, ThemeSource::Project);
        assert_eq!(overridden.theme.name, "Project Amber");
    }

    #[test]
    fn discovers_claude_code_json_theme_overrides() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        let claude_themes = dirs.home.join(".claude").join("themes");
        fs::create_dir_all(&claude_themes).unwrap();
        fs::write(
            claude_themes.join("sunset.json"),
            r##"{
              "name": "Sunset",
              "base": "dark",
              "overrides": {
                "claude": "#ff8c42",
                "error": "#ff5f5f",
                "success": "#7bd88f"
              }
            }"##,
        )
        .unwrap();

        let set = discover(&dirs, None);
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        let sunset = set.get("claude-sunset").expect("claude-sunset");
        assert_eq!(sunset.theme.name, "Sunset");
        assert_eq!(sunset.theme.colors.accent, "#ff8c42");
        assert_eq!(sunset.theme.colors.danger, "#ff5f5f");
        assert_eq!(sunset.theme.colors.secondary, "#7bd88f");
    }

    #[test]
    fn invalid_and_oversized_files_produce_warnings_not_panics() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        fs::create_dir_all(dirs.user_themes()).unwrap();
        fs::write(
            dirs.user_themes().join("bad.json"),
            "{ \"id\": \"bad\", \"name\": \"Bad\", \"colors\": { \"bg\": \"nope\" } }",
        )
        .unwrap();
        fs::write(dirs.user_themes().join("huge.json"), " ".repeat(40_000)).unwrap();

        let set = discover(&dirs, None);
        assert_eq!(set.themes.len(), 15);
        assert_eq!(set.warnings.len(), 2);
        assert!(set.warnings.iter().any(|w| w.code == "theme_invalid"));
        assert!(set.warnings.iter().any(|w| w.code == "theme_too_large"));
    }

    #[test]
    fn discovers_omarchy_dark_and_light_colors_toml() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        let omarchy_dir = dirs.home.join(".config/omarchy/current/theme");
        fs::create_dir_all(&omarchy_dir).unwrap();
        fs::write(
            omarchy_dir.join("colors.toml"),
            r##"
# Active Omarchy palette
accent = "#6fb8e3" # accent blue
foreground = "#d6e2ee"
background = "#1b2d40"
color0 = "#1b2d40"
color1 = "#e06c75"
color5 = "#c678dd"
"##,
        )
        .unwrap();

        let set = discover(&dirs, None);
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        let omarchy = set.get("omarchy").expect("omarchy theme");
        assert_eq!(omarchy.theme.name, "Omarchy (System)");
        assert_eq!(omarchy.theme.mode, ThemeMode::Dark);
        assert_eq!(omarchy.theme.colors.bg, "#1b2d40");
        assert_eq!(omarchy.theme.colors.text, "#d6e2ee");
        assert_eq!(omarchy.theme.colors.accent, "#6fb8e3");
        assert_eq!(omarchy.theme.colors.danger, "#e06c75");
        assert_eq!(omarchy.theme.colors.secondary, "#c678dd");

        // Light palette switches polarity automatically.
        let light_dir = tmp.path().join("omarchy-light");
        fs::create_dir_all(&light_dir).unwrap();
        fs::write(
            light_dir.join("colors.toml"),
            "background = \"#fafafa\"\nforeground = \"#18181b\"\ncolor4 = \"#0f766e\"\n",
        )
        .unwrap();
        let mut warnings = Vec::new();
        let light = discover_omarchy_theme_in(&light_dir, &mut warnings).expect("light theme");
        assert!(warnings.is_empty());
        assert_eq!(light.theme.mode, ThemeMode::Light);
        assert_eq!(light.theme.colors.accent, "#0f766e");

        // Malformed colors return None without panicking.
        let bad_dir = tmp.path().join("omarchy-bad");
        fs::create_dir_all(&bad_dir).unwrap();
        fs::write(bad_dir.join("colors.toml"), "background = \"not-hex\"\n").unwrap();
        assert!(discover_omarchy_theme_in(&bad_dir, &mut warnings).is_none());
    }
}
