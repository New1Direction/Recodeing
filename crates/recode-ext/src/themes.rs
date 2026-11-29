//! Built-in, user, and project theme pack discovery (`recode-theme@v1`).

use crate::fsutil::{ReadError, read_text};
use crate::jsonc;
use crate::warning::Warning;
use recode_core::paths::{Dirs, project_themes_dir};
use recode_core::theme::{ThemePack, builtin_themes};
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

fn scan_dir(
    dir: &Path,
    source: ThemeSource,
    by_id: &mut BTreeMap<String, DiscoveredTheme>,
    builtin_order: &[String],
    warnings: &mut Vec<Warning>,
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
                warnings.push(Warning::new("theme_unreadable", "theme file is not UTF-8 text").at(&path));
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
                warnings.push(
                    Warning::new("theme_invalid", format!("invalid theme JSON: {err}"))
                        .at(&path),
                );
                continue;
            }
        };
        match parsed.validate_and_normalize() {
            Ok(theme) => {
                let id = theme.id.clone();
                let _ = builtin_order;
                by_id.insert(
                    id,
                    DiscoveredTheme {
                        theme,
                        source,
                        path: Some(path),
                    },
                );
            }
            Err(err) => {
                warnings.push(Warning::new("theme_invalid", err).at(&path));
            }
        }
    }
}

/// Discover built-in, user (`~/.config/recode/themes`), and project (`<root>/.recode/themes`)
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

    scan_dir(
        &dirs.user_themes(),
        ThemeSource::User,
        &mut by_id,
        &builtin_order,
        &mut warnings,
    );
    if let Some(root) = project_root {
        scan_dir(
            &project_themes_dir(root),
            ThemeSource::Project,
            &mut by_id,
            &builtin_order,
            &mut warnings,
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
        assert_eq!(set.themes.len(), 6);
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

        let project_override = sample.replace("\"neon-user\"", "\"amber-crt\"").replace("\"Neon User\"", "\"Project Amber\"");
        fs::write(project_themes_dir(tmp.path()).join("amber.json"), project_override).unwrap();

        let set = discover(&dirs, Some(tmp.path()));
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        assert_eq!(set.themes.len(), 7);
        let custom = set.get("neon-user").expect("neon-user");
        assert_eq!(custom.source, ThemeSource::User);
        assert!(custom.theme.ascii.is_some());

        let overridden = set.get("amber-crt").expect("overridden amber-crt");
        assert_eq!(overridden.source, ThemeSource::Project);
        assert_eq!(overridden.theme.name, "Project Amber");
    }

    #[test]
    fn invalid_and_oversized_files_produce_warnings_not_panics() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        fs::create_dir_all(dirs.user_themes()).unwrap();
        fs::write(dirs.user_themes().join("bad.json"), "{ \"id\": \"bad\", \"name\": \"Bad\", \"colors\": { \"bg\": \"nope\" } }").unwrap();
        fs::write(dirs.user_themes().join("huge.json"), " ".repeat(40_000)).unwrap();

        let set = discover(&dirs, None);
        assert_eq!(set.themes.len(), 6);
        assert_eq!(set.warnings.len(), 2);
        assert!(set.warnings.iter().any(|w| w.code == "theme_invalid"));
        assert!(set.warnings.iter().any(|w| w.code == "theme_too_large"));
    }
}
