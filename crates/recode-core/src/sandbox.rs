//! Declarative sandbox environment presets (`recode-sandbox@v1`).
//!
//! Pure preset schema, built-in presets, and validation live here; file discovery lives in
//! `recode-ext::sandboxes` and execution lives in `recode-tools::sandbox`.

use crate::theme::{sanitize_inline, valid_theme_id};
use serde::{Deserialize, Serialize};

const MAX_SETUP_COMMANDS: usize = 8;

/// Base Linux environment inside the sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxDistro {
    #[default]
    Alpine,
    Debian,
    None,
}

impl SandboxDistro {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alpine => "alpine",
            Self::Debian => "debian",
            Self::None => "none",
        }
    }
}

/// How the host project folder is exposed inside the sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MountMode {
    /// Stage an isolated, sanitized copy of the workspace at `/work` (never modifies host files).
    #[default]
    Copy,
    /// Start an empty sandbox with no project files mounted.
    None,
}

impl MountMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::None => "none",
        }
    }
}

const fn default_mem_mb() -> u32 {
    256
}

/// One instant-sandbox environment preset (`recode-sandbox@v1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPreset {
    #[serde(default, rename = "$schema", skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub distro: SandboxDistro,
    #[serde(default = "default_mem_mb")]
    pub mem_mb: u32,
    #[serde(default)]
    pub network: bool,
    #[serde(default)]
    pub mount: MountMode,
    #[serde(default)]
    pub setup_commands: Vec<String>,
}

impl SandboxPreset {
    /// Validate id/name and clamp numeric bounds and setup commands.
    pub fn validate_and_normalize(mut self) -> Result<Self, String> {
        let id = self.id.trim().to_ascii_lowercase();
        if !valid_theme_id(&id) {
            return Err("invalid sandbox `id`: must match ^[a-z0-9][a-z0-9_-]{0,47}$".into());
        }
        let name = sanitize_inline(self.name.trim(), 48);
        if name.is_empty() {
            return Err("sandbox `name` must not be empty".into());
        }
        self.id = id;
        self.name = name;
        self.description = sanitize_inline(self.description.trim(), 140);
        self.mem_mb = self.mem_mb.clamp(48, 2048);
        self.setup_commands = self
            .setup_commands
            .into_iter()
            .filter_map(|cmd| {
                let clean = sanitize_inline(cmd.trim(), 256);
                if clean.is_empty() {
                    None
                } else {
                    Some(clean)
                }
            })
            .take(MAX_SETUP_COMMANDS)
            .collect();
        Ok(self)
    }

    /// Default built-in preset (`quick`: fast Alpine workspace).
    pub fn builtin_default() -> Self {
        Self {
            schema: Some("recode-sandbox@v1".into()),
            id: "quick".into(),
            name: "Quick Sandbox".into(),
            description: "Fast, clean Linux workspace. Great for scripts, Python, and quick tests.".into(),
            distro: SandboxDistro::Alpine,
            mem_mb: 256,
            network: false,
            mount: MountMode::Copy,
            setup_commands: Vec::new(),
        }
    }
}

/// Curated, zero-jargon sandbox presets available out of the box.
pub fn builtin_sandboxes() -> Vec<SandboxPreset> {
    vec![
        SandboxPreset::builtin_default(),
        SandboxPreset {
            schema: Some("recode-sandbox@v1".into()),
            id: "full".into(),
            name: "Full Dev Box".into(),
            description: "Full Debian environment with apt packages for bigger tests.".into(),
            distro: SandboxDistro::Debian,
            mem_mb: 512,
            network: false,
            mount: MountMode::Copy,
            setup_commands: Vec::new(),
        },
        SandboxPreset {
            schema: Some("recode-sandbox@v1".into()),
            id: "minimal".into(),
            name: "Instant Shell".into(),
            description: "Starts immediately with zero downloads for quick shell checks.".into(),
            distro: SandboxDistro::None,
            mem_mb: 128,
            network: false,
            mount: MountMode::Copy,
            setup_commands: Vec::new(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_sandboxes_are_valid_unique_and_offline_by_default() {
        let builtins = builtin_sandboxes();
        assert_eq!(builtins.len(), 3);
        let mut seen = std::collections::HashSet::new();
        for preset in builtins {
            let id = preset.id.clone();
            assert!(seen.insert(id.clone()), "duplicate sandbox id {id}");
            assert!(!preset.network, "builtin sandbox {id} must default offline");
            let norm = preset.validate_and_normalize().expect("valid builtin");
            assert_eq!(norm.id, id);
        }
    }

    #[test]
    fn invalid_ids_are_rejected_and_bounds_clamped() {
        let mut bad = SandboxPreset::builtin_default();
        bad.id = "../bad".into();
        assert!(bad.validate_and_normalize().is_err());

        let mut huge = SandboxPreset::builtin_default();
        huge.mem_mb = 999_999;
        huge.setup_commands = (0..20).map(|i| format!("echo step {i}\x1b[31m")).collect();
        let norm = huge.validate_and_normalize().unwrap();
        assert_eq!(norm.mem_mb, 2048);
        assert_eq!(norm.setup_commands.len(), MAX_SETUP_COMMANDS);
        assert!(norm.setup_commands.iter().all(|c| !c.contains('\x1b')));
    }
}
