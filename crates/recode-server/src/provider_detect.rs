//! Zero-config local provider and CLI auto-detection (`claude`, `codex`, `opencode`, `git`, `gh`).
//!
//! Performs local binary discovery and session/credential presence checks only — zero secret values
//! are read or returned, and zero background LLM calls are ever issued.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Detection status for a single local coding CLI / provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedLocalProvider {
    pub id: String,
    pub label: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    pub auth_detected: bool,
    pub auth_source: String,
    pub ready: bool,
    pub default_model: String,
    pub available_models: Vec<String>,
}

/// Complete zero-config launch detection report returned to Field and CLI callers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDetectionReport {
    pub providers: Vec<DetectedLocalProvider>,
    pub recommended_provider: String,
    pub recommended_model: String,
    pub git_available: bool,
    pub gh_available: bool,
    pub gh_authenticated: bool,
    pub zero_config_ready: bool,
    pub detected_at_ms: u64,
}

/// Detect installed local CLIs and existing auth/sessions without any user config file.
pub fn detect_local_providers() -> ProviderDetectionReport {
    let home = resolve_home_dir();
    detect_local_providers_with(home.as_deref(), None)
}

/// Deterministic detection entry point supporting custom home/PATH overrides for cold-start tests.
pub fn detect_local_providers_with(
    home: Option<&Path>,
    extra_search_dirs: Option<&[PathBuf]>,
) -> ProviderDetectionReport {
    let search_dirs = build_search_dirs(home, extra_search_dirs);

    let claude = detect_claude(home, &search_dirs);
    let codex = detect_codex(home, &search_dirs);
    let opencode = detect_opencode(home, &search_dirs);

    let git_available = find_binary("git", None, &search_dirs).is_some();
    let gh_bin = find_binary("gh", None, &search_dirs);
    let gh_available = gh_bin.is_some();
    let gh_authenticated = gh_available && detect_gh_auth(home);

    let providers = vec![claude, codex, opencode];

    let picked = providers
        .iter()
        .find(|p| p.ready)
        .or_else(|| providers.iter().find(|p| p.installed))
        .or_else(|| providers.iter().find(|p| p.auth_detected));

    let (recommended_provider, recommended_model, zero_config_ready) = match picked {
        Some(p) => (
            p.id.clone(),
            p.default_model.clone(),
            p.ready || p.installed,
        ),
        None => ("claude".to_string(), "claude-sonnet-4-5".to_string(), false),
    };

    ProviderDetectionReport {
        providers,
        recommended_provider,
        recommended_model,
        git_available,
        gh_available,
        gh_authenticated,
        zero_config_ready,
        detected_at_ms: now_ms(),
    }
}

fn detect_claude(home: Option<&Path>, dirs: &[PathBuf]) -> DetectedLocalProvider {
    let bin = find_binary("claude", Some("RECODE_DETECT_CLAUDE_BIN"), dirs);
    let (auth_detected, auth_source) = if has_nonempty_env("ANTHROPIC_API_KEY") {
        (true, "env:ANTHROPIC_API_KEY".to_string())
    } else if has_nonempty_file(
        home,
        &[
            ".claude/.credentials.json",
            ".claude.json",
            ".claude/settings.json",
        ],
    ) {
        (true, "local-session:~/.claude".to_string())
    } else {
        (false, "not_detected".to_string())
    };
    let installed = bin.is_some();
    DetectedLocalProvider {
        id: "claude".to_string(),
        label: "Claude Code".to_string(),
        installed,
        binary_path: bin.map(|p| redact_home_prefix(&p, home)),
        auth_detected,
        auth_source,
        ready: installed && auth_detected,
        default_model: "claude-sonnet-4-5".to_string(),
        available_models: vec![
            "claude-sonnet-4-5".to_string(),
            "claude-opus-4-1".to_string(),
            "claude-haiku-4-5".to_string(),
        ],
    }
}

fn detect_codex(home: Option<&Path>, dirs: &[PathBuf]) -> DetectedLocalProvider {
    let bin = find_binary("codex", Some("RECODE_DETECT_CODEX_BIN"), dirs);
    let (auth_detected, auth_source) = if has_nonempty_env("OPENAI_API_KEY") {
        (true, "env:OPENAI_API_KEY".to_string())
    } else if has_nonempty_file(home, &[".codex/auth.json", ".codex/config.toml"]) {
        (true, "local-session:~/.codex".to_string())
    } else {
        (false, "not_detected".to_string())
    };
    let installed = bin.is_some();
    DetectedLocalProvider {
        id: "codex".to_string(),
        label: "Codex CLI".to_string(),
        installed,
        binary_path: bin.map(|p| redact_home_prefix(&p, home)),
        auth_detected,
        auth_source,
        ready: installed && auth_detected,
        default_model: "gpt-5.2-codex".to_string(),
        available_models: vec![
            "gpt-5.2-codex".to_string(),
            "gpt-5".to_string(),
            "o4-mini".to_string(),
        ],
    }
}

fn detect_opencode(home: Option<&Path>, dirs: &[PathBuf]) -> DetectedLocalProvider {
    let bin = find_binary("opencode", Some("RECODE_DETECT_OPENCODE_BIN"), dirs);
    let (auth_detected, auth_source) = if has_nonempty_file(
        home,
        &[
            ".local/share/opencode/auth.json",
            ".config/opencode/opencode.json",
            ".opencode/auth.json",
        ],
    ) {
        (true, "local-session:~/.local/share/opencode".to_string())
    } else if has_nonempty_env("ANTHROPIC_API_KEY")
        || has_nonempty_env("OPENAI_API_KEY")
        || has_nonempty_env("GEMINI_API_KEY")
    {
        (true, "env:provider-api-key".to_string())
    } else {
        (false, "not_detected".to_string())
    };
    let installed = bin.is_some();
    DetectedLocalProvider {
        id: "opencode".to_string(),
        label: "OpenCode".to_string(),
        installed,
        binary_path: bin.map(|p| redact_home_prefix(&p, home)),
        auth_detected,
        auth_source,
        ready: installed && auth_detected,
        default_model: "opencode/default".to_string(),
        available_models: vec![
            "opencode/default".to_string(),
            "anthropic/claude-sonnet-4-5".to_string(),
            "openai/gpt-5".to_string(),
        ],
    }
}

fn detect_gh_auth(home: Option<&Path>) -> bool {
    has_nonempty_env("GH_TOKEN")
        || has_nonempty_env("GITHUB_TOKEN")
        || has_nonempty_file(home, &[".config/gh/hosts.yml"])
}

fn resolve_home_dir() -> Option<PathBuf> {
    std::env::var_os("RECODE_DETECT_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn build_search_dirs(home: Option<&Path>, extra: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(extra_dirs) = extra {
        dirs.extend(extra_dirs.iter().cloned());
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    if let Some(h) = home {
        for rel in [
            ".local/bin",
            ".bun/bin",
            ".cargo/bin",
            ".opencode/bin",
            ".npm-global/bin",
        ] {
            let p = h.join(rel);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    for sys in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        let p = PathBuf::from(sys);
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs
}

fn find_binary(name: &str, env_override: Option<&str>, dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(var) = env_override
        && let Some(raw) = std::env::var_os(var)
    {
        let p = PathBuf::from(raw);
        if is_executable_file(&p) {
            return Some(p);
        }
    }
    for dir in dirs {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn has_nonempty_env(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

fn has_nonempty_file(home: Option<&Path>, rels: &[&str]) -> bool {
    let Some(h) = home else {
        return false;
    };
    rels.iter().any(|rel| {
        std::fs::metadata(h.join(rel))
            .map(|m| m.is_file() && m.len() > 2)
            .unwrap_or(false)
    })
}

fn redact_home_prefix(path: &Path, home: Option<&Path>) -> String {
    if let Some(h) = home
        && let Ok(rel) = path.strip_prefix(h)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_fake_bin(dir: &Path, name: &str) {
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\necho ok\n").expect("write fake bin");
        let mut perms = std::fs::metadata(&p).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).expect("chmod");
    }

    #[test]
    fn cold_start_detects_claude_codex_opencode_and_local_sessions() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path();
        let bin_dir = home.join(".local/bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        make_fake_bin(&bin_dir, "claude");
        make_fake_bin(&bin_dir, "codex");
        make_fake_bin(&bin_dir, "opencode");

        std::fs::create_dir_all(home.join(".claude")).expect("mkdir .claude");
        std::fs::write(home.join(".claude/.credentials.json"), "{\"ok\":true}")
            .expect("write claude creds");
        std::fs::create_dir_all(home.join(".codex")).expect("mkdir .codex");
        std::fs::write(home.join(".codex/auth.json"), "{\"token\":\"present\"}")
            .expect("write codex creds");
        std::fs::create_dir_all(home.join(".local/share/opencode")).expect("mkdir opencode");
        std::fs::write(
            home.join(".local/share/opencode/auth.json"),
            "{\"ok\":true}",
        )
        .expect("write opencode creds");

        let report = detect_local_providers_with(Some(home), Some(&[bin_dir]));
        assert!(report.zero_config_ready);
        assert_eq!(report.providers.len(), 3);
        for id in ["claude", "codex", "opencode"] {
            let p = report
                .providers
                .iter()
                .find(|x| x.id == id)
                .expect("provider present");
            assert!(p.installed, "{id} should be detected as installed");
            assert!(p.auth_detected, "{id} should detect local session");
            assert!(p.ready, "{id} should be ready");
            assert!(
                p.binary_path.as_deref().unwrap_or("").starts_with("~/"),
                "binary path should redact home dir"
            );
        }
    }
}
