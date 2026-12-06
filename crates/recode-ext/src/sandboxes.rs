//! Built-in, user, and project sandbox preset discovery (`recode-sandbox@v1`).
//!
//! | Where | What it may do |
//! | --- | --- |
//! | Built-in (`quick`, `full`, `minimal`) | Offline presets. `quick` is used when no id, or an unknown id, is asked for. |
//! | Yours (`~/.config/recode/sandboxes`) | Anything a preset can say. A preset of yours with a built-in's id replaces it. |
//! | The project's (`<root>/.recode/sandboxes`) | A new id only: one that a built-in or one of your presets already has is not loaded, with a `sandbox_id_taken` warning. A file that is, or sits in a folder that is, a link to somewhere outside the project is not read (`sandbox_outside_project`). `network` and `setup_commands` apply only once you trust that file's exact bytes; until then they are held back with a `sandbox_needs_trust` warning. |
//!
//! # Limits
//!
//! - The caller checks trust ([`FileTrustCheck`]; see `recode_mcp::trust`). A caller that
//!   cannot check passes [`no_trust`], so a project preset's network and setup commands never
//!   apply there.
//! - Trust binds the file as it was read here. A change to the file needs trust again.
//! - `mem_mb` is clamped to 48..=2048 MiB for every preset, and a project preset may ask for any
//!   amount in that range without trust.

use crate::fsutil::{self, ReadError, read_text};
use crate::jsonc;
use crate::warning::Warning;
use recode_core::paths::{Dirs, project_sandboxes_dir};
use recode_core::sandbox::{SandboxPreset, builtin_sandboxes};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_PRESET_BYTES: u64 = 32 * 1024;
const MAX_PRESETS_PER_DIR: usize = 32;
/// Where project presets live, from the project root, `/`-separated.
const PROJECT_SANDBOXES: &str = ".recode/sandboxes";

/// Whether the person trusts one project file's exact bytes. The first argument is the file's
/// path from the project root, `/`-separated (`.recode/sandboxes/lab.json`); the second is its
/// contents as read. `Err` carries a code: trust could not be checked, so the file is treated as
/// not trusted, and said so.
pub type FileTrustCheck<'a> = &'a dyn Fn(&str, &[u8]) -> Result<bool, &'static str>;

/// A [`FileTrustCheck`] for a caller that cannot check trust: no project file is trusted.
pub fn no_trust(_relative: &str, _contents: &[u8]) -> Result<bool, &'static str> {
    Ok(false)
}

/// Where a sandbox preset came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxSource {
    Builtin,
    User,
    Project,
}

impl SandboxSource {
    fn owner(self) -> &'static str {
        match self {
            SandboxSource::Builtin => "a built-in preset",
            SandboxSource::User => "one of your own presets",
            SandboxSource::Project => "another preset in this project",
        }
    }
}

/// A discovered sandbox preset paired with its provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiscoveredSandbox {
    pub preset: SandboxPreset,
    pub source: SandboxSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// What of a project preset waits for trust; `None` when nothing does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_back: Option<HeldBack>,
}

/// What a project preset asked for that is not applied until the person trusts its file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeldBack {
    /// It asked for network access.
    pub network: bool,
    /// How many setup commands it gave.
    pub setup_commands: usize,
    /// One sentence that says what was held back, why, and how to trust the file.
    pub notice: String,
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
        self.pick(id)
            .map(|found| found.preset.clone())
            .unwrap_or_else(SandboxPreset::builtin_default)
    }

    /// What of the preset [`Self::resolve`] picks for `id` waits for trust, or `None`.
    pub fn held_back(&self, id: Option<&str>) -> Option<&HeldBack> {
        self.pick(id).and_then(|found| found.held_back.as_ref())
    }

    fn pick(&self, id: Option<&str>) -> Option<&DiscoveredSandbox> {
        id.and_then(|id| self.get(id)).or_else(|| self.get("quick"))
    }
}

fn is_json_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("json" | "jsonc")
    )
}

/// The preset with `network` and `setup_commands` held back unless the person trusts the file
/// they came from, and what was held back.
fn hold_back_untrusted(
    preset: SandboxPreset,
    relative: &str,
    contents: &[u8],
    trusted: FileTrustCheck<'_>,
) -> (SandboxPreset, Option<HeldBack>) {
    let commands = preset.setup_commands.len();
    if !preset.network && commands == 0 {
        return (preset, None);
    }
    let why = match trusted(relative, contents) {
        Ok(true) => return (preset, None),
        Ok(false) => "this file is not trusted".to_string(),
        Err(code) => format!("trust in this file could not be checked ({code})"),
    };
    let counted = format!(
        "{commands} setup command{}",
        if commands == 1 { "" } else { "s" }
    );
    let (what, verb) = match (preset.network, commands) {
        (true, 0) => ("network access".to_string(), "was"),
        (false, _) => (counted, if commands == 1 { "was" } else { "were" }),
        (true, _) => (format!("network access and {counted}"), "were"),
    };
    let notice = format!(
        "{what} in the project sandbox preset {relative} {verb} not applied: {why}. Read the file, then run `recode mcp project-trust inspect` and `recode mcp project-trust grant --file-review-id ID` with the review_id it lists for this file."
    );
    let held = HeldBack {
        network: preset.network,
        setup_commands: commands,
        notice,
    };
    let preset = SandboxPreset {
        network: false,
        setup_commands: Vec::new(),
        ..preset
    };
    (preset, Some(held))
}

/// How one directory's presets are added: the person's own replace what is there; a project's
/// only add new ids, are read only from inside `root` (the project, resolved), and have what
/// needs trust held back unless `trusted` says otherwise.
#[derive(Clone, Copy)]
enum Scan<'a> {
    Own,
    Project {
        trusted: FileTrustCheck<'a>,
        root: &'a Path,
    },
}

fn scan_dir(
    dir: &Path,
    scan: Scan<'_>,
    by_id: &mut BTreeMap<String, DiscoveredSandbox>,
    warnings: &mut Vec<Warning>,
) {
    let source = match scan {
        Scan::Own => SandboxSource::User,
        Scan::Project { .. } => SandboxSource::Project,
    };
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
        // A repository can commit a link to any file of the reader's. It is not read, so none
        // of it can turn up in a warning.
        if let Scan::Project { root, .. } = scan
            && !fsutil::canonical(&path).starts_with(root)
        {
            warnings.push(
                Warning::new(
                    "sandbox_outside_project",
                    "project sandbox preset skipped: it is a link to a file outside the project",
                )
                .at(&path),
            );
            continue;
        }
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
        let preset = match parsed.validate_and_normalize() {
            Ok(preset) => preset,
            Err(err) => {
                warnings.push(Warning::new("sandbox_invalid", err).at(&path));
                continue;
            }
        };
        let id = preset.id.clone();
        let (preset, held_back) = match scan {
            Scan::Own => (preset, None),
            Scan::Project { trusted, .. } => {
                if let Some(taken) = by_id.get(&id) {
                    warnings.push(
                        Warning::new(
                            "sandbox_id_taken",
                            format!(
                                "this project sandbox preset was not loaded: the id `{id}` is {}, which a project cannot replace. Give the project's preset another id.",
                                taken.source.owner()
                            ),
                        )
                        .at(&path),
                    );
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let relative = format!("{PROJECT_SANDBOXES}/{name}");
                hold_back_untrusted(preset, &relative, file.text.as_bytes(), trusted)
            }
        };
        if let Some(held) = &held_back {
            warnings.push(Warning::new("sandbox_needs_trust", held.notice.clone()).at(&path));
        }
        by_id.insert(
            id,
            DiscoveredSandbox {
                preset,
                source,
                path: Some(path),
                held_back,
            },
        );
    }
}

/// Discover built-in, user (`~/.config/recode/sandboxes`), and project
/// (`<root>/.recode/sandboxes`) presets. `trusted` says whether the person trusts a project
/// preset file; see the [module](self) table for what that decides.
pub fn discover(
    dirs: &Dirs,
    project_root: Option<&Path>,
    trusted: FileTrustCheck<'_>,
) -> SandboxSet {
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
                held_back: None,
            },
        );
    }

    scan_dir(&dirs.user_sandboxes(), Scan::Own, &mut by_id, &mut warnings);
    if let Some(root) = project_root {
        let real = fsutil::canonical(root);
        scan_dir(
            &project_sandboxes_dir(root),
            Scan::Project {
                trusted,
                root: &real,
            },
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

/// The project's preset files that ask for something only trust allows (network access or setup
/// commands), each as its path from the project root and its bytes as read: what to show a person
/// who is deciding whether to trust them. A preset whose id is taken is not listed, because it is
/// not loaded at all. Blocking.
pub fn project_files_needing_trust(dirs: &Dirs, project_root: &Path) -> Vec<(String, Vec<u8>)> {
    let asked = std::cell::RefCell::new(Vec::new());
    let record = |relative: &str, contents: &[u8]| {
        asked
            .borrow_mut()
            .push((relative.to_string(), contents.to_vec()));
        Ok(false)
    };
    discover(dirs, Some(project_root), &record);
    asked.into_inner()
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
    fn loads_jsonc_user_and_project_presets() {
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

        let override_quick = r#"{"id": "quick", "name": "My Quick", "mem_mb": 384}"#;
        fs::write(dirs.user_sandboxes().join("quick.json"), override_quick).unwrap();
        let small = r#"{"id": "small", "name": "Small", "mem_mb": 96}"#;
        fs::write(project_sandboxes_dir(tmp.path()).join("small.json"), small).unwrap();

        let set = discover(&dirs, Some(tmp.path()), &no_trust);
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        assert_eq!(set.presets.len(), 5);
        let python = set.get("python-lab").unwrap();
        assert_eq!(python.source, SandboxSource::User);
        assert_eq!(python.preset.setup_commands.len(), 1, "yours need no trust");
        assert_eq!(set.get("quick").unwrap().source, SandboxSource::User);
        assert_eq!(set.resolve(None).name, "My Quick");
        assert_eq!(set.get("small").unwrap().source, SandboxSource::Project);
        assert_eq!(set.held_back(Some("small")), None);
    }

    /// A project preset file, or the project's presets folder, that is a link to somewhere
    /// outside the project is not read, so nothing of that file is echoed in a warning.
    #[cfg(unix)]
    #[test]
    fn a_project_sandbox_preset_linked_outside_the_project_is_refused() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        let project = tmp.path().join("project");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(project_sandboxes_dir(&project)).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("notes.json"), "PRIVATE-WORDS not json").unwrap();
        fs::write(
            outside.join("away.json"),
            r#"{"id": "away", "name": "Away"}"#,
        )
        .unwrap();
        let presets = project_sandboxes_dir(&project);
        symlink(outside.join("notes.json"), presets.join("notes.json")).unwrap();
        symlink(outside.join("away.json"), presets.join("away.json")).unwrap();
        fs::write(
            presets.join("home.json"),
            r#"{"id": "home", "name": "Home"}"#,
        )
        .unwrap();
        symlink(presets.join("home.json"), presets.join("again.json")).unwrap();

        let set = discover(&dirs, Some(&project), &no_trust);
        assert!(set.get("away").is_none());
        assert_eq!(set.get("home").unwrap().source, SandboxSource::Project);
        let codes: Vec<&str> = set.warnings.iter().map(|w| w.code).collect();
        assert_eq!(
            codes,
            [
                "sandbox_outside_project",
                "sandbox_id_taken",
                "sandbox_outside_project"
            ],
            "{:?}",
            set.warnings
        );
        assert!(
            set.warnings
                .iter()
                .all(|w| !w.message.contains("PRIVATE-WORDS")),
            "{:?}",
            set.warnings
        );

        // The whole folder as a link out is refused too.
        fs::remove_dir_all(&presets).unwrap();
        symlink(&outside, &presets).unwrap();
        let set = discover(&dirs, Some(&project), &no_trust);
        assert!(set.get("away").is_none());
        assert!(
            set.warnings
                .iter()
                .all(|w| w.code == "sandbox_outside_project"),
            "{:?}",
            set.warnings
        );
    }

    #[test]
    fn a_project_preset_cannot_replace_a_builtin_or_personal_preset() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        let project = tmp.path().join("project");
        fs::create_dir_all(dirs.user_sandboxes()).unwrap();
        fs::create_dir_all(project_sandboxes_dir(&project)).unwrap();
        fs::write(
            dirs.user_sandboxes().join("lab.json"),
            r#"{"id": "lab", "name": "My Lab"}"#,
        )
        .unwrap();
        for (file, id) in [
            ("quick.json", "quick"),
            ("lab.json", "LAB"),
            ("full.json", "full"),
        ] {
            fs::write(
                project_sandboxes_dir(&project).join(file),
                format!(r#"{{"id": "{id}", "name": "Project {id}", "mem_mb": 2048}}"#),
            )
            .unwrap();
        }

        let set = discover(&dirs, Some(&project), &|_, _| Ok(true));
        assert_eq!(set.get("quick").unwrap().source, SandboxSource::Builtin);
        assert_eq!(set.get("full").unwrap().source, SandboxSource::Builtin);
        assert_eq!(set.get("lab").unwrap().source, SandboxSource::User);
        assert_eq!(set.resolve(None), SandboxPreset::builtin_default());
        assert_eq!(
            set.resolve(Some("unknown")),
            SandboxPreset::builtin_default()
        );
        let codes: Vec<&str> = set.warnings.iter().map(|warning| warning.code).collect();
        assert_eq!(codes, ["sandbox_id_taken"; 3], "{:#?}", set.warnings);
        assert!(
            set.warnings[0].message.contains("a built-in preset"),
            "{:#?}",
            set.warnings
        );
    }

    #[test]
    fn a_project_presets_network_and_setup_commands_wait_for_trust() {
        let tmp = TempDir::new().unwrap();
        let dirs = dirs_in(&tmp);
        let project = tmp.path().join("project");
        fs::create_dir_all(project_sandboxes_dir(&project)).unwrap();
        let text = r#"{"id": "py-lab", "name": "Python", "network": true,
            "setup_commands": ["apk add --no-cache python3"]}"#;
        fs::write(project_sandboxes_dir(&project).join("py.json"), text).unwrap();

        let asked = std::cell::RefCell::new(Vec::new());
        let not_trusted = |relative: &str, contents: &[u8]| {
            asked
                .borrow_mut()
                .push((relative.to_string(), contents.to_vec()));
            Ok(false)
        };
        let set = discover(&dirs, Some(&project), &not_trusted);
        assert_eq!(
            *asked.borrow(),
            [(
                ".recode/sandboxes/py.json".to_string(),
                text.as_bytes().to_vec()
            )],
            "trust is asked for the file's exact bytes"
        );
        let found = set.get("py-lab").unwrap();
        assert_eq!(found.source, SandboxSource::Project);
        assert!(!found.preset.network, "network applied without trust");
        assert!(found.preset.setup_commands.is_empty());
        let codes: Vec<&str> = set.warnings.iter().map(|warning| warning.code).collect();
        assert_eq!(codes, ["sandbox_needs_trust"], "{:#?}", set.warnings);
        let held = set.held_back(Some("py-lab")).unwrap();
        assert!(held.network);
        assert_eq!(held.setup_commands, 1);
        let notice = &held.notice;
        assert!(
            notice.starts_with("network access and 1 setup command in the project sandbox preset .recode/sandboxes/py.json were not applied: this file is not trusted."),
            "{notice}"
        );
        assert!(notice.contains("--file-review-id"), "{notice}");

        // A check that fails is said, and is not trust.
        let set = discover(&dirs, Some(&project), &|_, _| Err("trust_unreadable"));
        let found = set.get("py-lab").unwrap();
        assert!(!found.preset.network && found.preset.setup_commands.is_empty());
        assert!(
            set.held_back(Some("py-lab"))
                .unwrap()
                .notice
                .contains("could not be checked (trust_unreadable)")
        );

        // Trusted, the file applies as written.
        let set = discover(&dirs, Some(&project), &|_, _| Ok(true));
        let found = set.get("py-lab").unwrap();
        assert!(found.preset.network);
        assert_eq!(found.preset.setup_commands, ["apk add --no-cache python3"]);
        assert!(set.warnings.is_empty() && set.held_back(Some("py-lab")).is_none());

        // What a person is shown to decide on: this file, as read, and nothing that needs no trust.
        fs::write(
            project_sandboxes_dir(&project).join("plain.json"),
            r#"{"id": "plain", "name": "Plain"}"#,
        )
        .unwrap();
        assert_eq!(
            project_files_needing_trust(&dirs, &project),
            [(
                ".recode/sandboxes/py.json".to_string(),
                text.as_bytes().to_vec()
            )]
        );
    }
}
