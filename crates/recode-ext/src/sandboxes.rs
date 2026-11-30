//! Built-in, user, and project sandbox preset discovery (`recode-sandbox@v1`).

use crate::fsutil::{ReadError, read_text};
use crate::jsonc;
use crate::warning::Warning;
use recode_core::paths::{Dirs, project_sandboxes_dir};
use recode_core::sandbox::{SandboxPreset, builtin_sandboxes};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_PRESET_BYTES: u64 = 32 * 1024;
const MAX_PRESETS_PER_DIR: usize = 32;

/// Where a sandbox preset came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxSource {
    Builtin,
    User,
    Project,
}

/// A discovered sandbox preset paired with its provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiscoveredSandbox {
    pub preset: SandboxPreset,
    pub source: SandboxSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// All available sandbox presets and any non-fatal warnings encountered while scanning disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxSet {
    pub presets: Vec<DiscoveredSandbox>,
    pub warnings: Vec<Warning>,
}

impl SandboxSet {
    /// Look up a discovered sandbox preset by id (case-insensitive).
    pub fn get(&self, id: &str) -> Option<&DiscoveredSandbox> {
        let needle = id.trim().to_ascii_lowercase();
        self.presets.iter().find(|item| item.preset.id == needle)
    }

    /// Resolve a sandbox id, falling back to `quick` when absent or unknown.
    pub fn resolve(&self, id: Option<&str>) -> SandboxPreset {
        if let Some(id) = id
            && let Some(found) = self.get(id)
        {
            return found.preset.clone();
        }
        self.get("quick")
            .map(|found| found.preset.clone())
            .unwrap_or_else(SandboxPreset::builtin_default)
    }
}

fn is_json_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("json" | "jsonc")
    )
}

fn scan_dir(
    dir: &Path,
    source: SandboxSource,
    by_id: &mut BTreeMap<String, DiscoveredSandbox>,
    warnings: &mut Vec<Warning>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            warnings.push(
                Warning::new(
                    "sandbox_dir_unreadable",
                    format!("could not read sandboxes directory: {err}"),
                )
                .at(dir),
            );
            return;
        }
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_json_file(&path) {
            paths.push(path);
        }
    }
    paths.sort();

    for path in paths.into_iter().take(MAX_PRESETS_PER_DIR) {
        let file = match read_text(&path, MAX_PRESET_BYTES) {
            Ok(file) => file,
            Err(ReadError::NotText) => {
                warnings.push(
                    Warning::new("sandbox_unreadable", "sandbox file is not UTF-8 text").at(&path),
                );
                continue;
            }
            Err(ReadError::Io(err)) => {
                warnings.push(
                    Warning::new(
                        "sandbox_unreadable",
                        format!("could not read sandbox: {err}"),
                    )
                    .at(&path),
                );
                continue;
            }
        };
        if file.truncated {
            warnings.push(
                Warning::new(
                    "sandbox_too_large",
                    format!(
                        "sandbox preset exceeds {} KiB limit",
                        MAX_PRESET_BYTES / 1024
                    ),
                )
                .at(&path),
            );
            continue;
        }
        let parsed = match jsonc::parse_as::<SandboxPreset>(&file.text) {
            Ok(preset) => preset,
            Err(err) => {
                warnings.push(
                    Warning::new("sandbox_invalid", format!("invalid sandbox JSON: {err}"))
                        .at(&path),
                );
                continue;
            }
        };
        match parsed.validate_and_normalize() {
            Ok(preset) => {
                let id = preset.id.clone();
                by_id.insert(
                    id,
                    DiscoveredSandbox {
                        preset,
                        source,
                        path: Some(path),
                    },
                );
            }
            Err(err) => {
                warnings.push(Warning::new("sandbox_invalid", err).at(&path));
            }
        }
    }
}

/// Discover built-in, user (`~/.config/recode/sandboxes`), and project
/// (`<root>/.recode/sandboxes`) presets.
pub fn discover(dirs: &Dirs, project_root: Option<&Path>) -> SandboxSet {
    let mut warnings = Vec::new();
    let mut by_id: BTreeMap<String, DiscoveredSandbox> = BTreeMap::new();
    let mut builtin_order = Vec::new();

    for builtin in builtin_sandboxes() {
        let id = builtin.id.clone();
        builtin_order.push(id.clone());
        by_id.insert(
            id,
            DiscoveredSandbox {
                preset: builtin,
                source: SandboxSource::Builtin,
                path: None,
            },
        );
    }

    scan_dir(
        &dirs.user_sandboxes(),
        SandboxSource::User,
        &mut by_id,
        &mut warnings,
    );
    if let Some(root) = project_root {
        scan_dir(
            &project_sandboxes_dir(root),
            SandboxSource::Project,
            &mut by_id,
            &mut warnings,
        );
    }

    let mut presets = Vec::with_capacity(by_id.len());
    for id in &builtin_order {
        if let Some(item) = by_id.remove(id) {
            presets.push(item);
        }
    }
    presets.extend(by_id.into_values());

    SandboxSet { presets, warnings }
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
    fn loads_jsonc_user_preset_and_project_override() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        fs::create_dir_all(dirs.user_sandboxes()).unwrap();
        fs::create_dir_all(project_sandboxes_dir(tmp.path())).unwrap();

        let py = r#"{
            // Python lab
            "id": "python-lab",
            "name": "Python Lab",
            "distro": "alpine",
            "mem_mb": 256,
            "setup_commands": ["apk add --no-cache python3"]
        }"#;
        fs::write(dirs.user_sandboxes().join("python.jsonc"), py).unwrap();

        let override_quick = r#"{"id": "quick", "name": "Custom Quick", "mem_mb": 384}"#;
        fs::write(
            project_sandboxes_dir(tmp.path()).join("quick.json"),
            override_quick,
        )
        .unwrap();

        let set = discover(&dirs, Some(tmp.path()));
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        assert_eq!(set.presets.len(), 4);
        assert_eq!(set.get("python-lab").unwrap().source, SandboxSource::User);
        assert_eq!(set.get("quick").unwrap().source, SandboxSource::Project);
        assert_eq!(set.resolve(None).name, "Custom Quick");
    }
}
