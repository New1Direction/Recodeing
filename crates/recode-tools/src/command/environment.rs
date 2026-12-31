//! The environment a command runs with.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

/// Values every command gets, whatever they are here: they keep tools from paging or prompting.
pub(super) const FIXED: [(&str, &str); 8] = [
    ("RECODE_AGENT", "recode"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_EDITOR", "true"),
    ("EDITOR", "true"),
    ("NO_COLOR", "1"),
    ("TERM", "dumb"),
];

/// Without the network a package manager tries again for up to a minute, and some say nothing meanwhile. With
/// these it stops at the first failure, and the booth's note says why (see `super::booth_hint`).
const NO_RETRIES: [&str; 4] = [
    "npm_config_fetch_retries",
    "PIP_RETRIES",
    "CARGO_NET_RETRY",
    "UV_HTTP_RETRIES",
];

/// Have package managers stop at once, except where the person passes a number of their own.
pub(super) fn stop_retries(env: &mut Vec<(OsString, OsString)>) {
    for name in NO_RETRIES {
        if !super::tool_cache::is_set(env, name) {
            env.push((name.into(), "0".into()));
        }
    }
}

/// Whether the variable `name` makes the loader put code into every program that starts.
pub(super) fn loads_code(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with("DYLD_") || upper == "LD_PRELOAD" || upper == "LD_AUDIT"
}

/// The environment the agent's commands run with: a short allow-list of this process's variables
/// (`PATH`, `HOME`, locale, proxies, build caches), never a key, token, secret or password, and
/// no `RECODE_*` or loader-injection variable; plus fixed values that keep tools from paging or
/// prompting. Other programs Recodeing runs for the person use it too.
pub fn command_environment() -> Vec<(OsString, OsString)> {
    command_environment_with(std::env::vars_os(), false)
}

pub(super) fn command_environment_with(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    fast_build_tools: bool,
) -> Vec<(OsString, OsString)> {
    let mut env = BTreeMap::<OsString, OsString>::new();
    for (key, value) in vars {
        let Some(name) = key.to_str() else {
            continue;
        };
        let upper = name.to_ascii_uppercase();
        let secret = upper.ends_with("_API_KEY")
            || upper.ends_with("_TOKEN")
            || upper.ends_with("_SECRET")
            || upper.contains("PASSWORD");
        let injection = loads_code(name) || upper.starts_with("RECODE_");
        let allowed = matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "USER"
                | "LOGNAME"
                | "SHELL"
                | "LANG"
                | "TZ"
                | "TMPDIR"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "ALL_PROXY"
                | "NO_PROXY"
                | "CARGO_TARGET_DIR"
                | "RUSTC_WRAPPER"
                | "SCCACHE_DIR"
                | "SCCACHE_CACHE_SIZE"
                | "CARGO_BUILD_JOBS"
        ) || upper.starts_with("LC_")
            || upper.starts_with("XDG_");
        if allowed && !secret && !injection {
            env.insert(key, value);
        }
    }
    if fast_build_tools
        && !env.contains_key(std::ffi::OsStr::new("RUSTC_WRAPPER"))
        && let Some(path_val) = env.get(std::ffi::OsStr::new("PATH"))
        && let Some(sccache) = find_executable_in_path(path_val, "sccache")
    {
        env.insert("RUSTC_WRAPPER".into(), sccache.into_os_string());
    }
    // A command with no TMPDIR falls back to /tmp, which the booth does not let it write: git
    // then cannot sign a commit, and many tools cannot start. The booth allows this folder.
    env.entry("TMPDIR".into())
        .or_insert_with(|| std::env::temp_dir().into_os_string());
    for (key, value) in FIXED {
        env.insert(key.into(), value.into());
    }
    env.into_iter().collect()
}

fn find_executable_in_path(path_var: &std::ffi::OsStr, binary: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(binary);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        if meta.permissions().mode() & 0o111 == 0 {
            continue;
        }
        return Some(candidate);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_managers_stop_at_once_unless_the_person_says_how_often() {
        let mut env = vec![
            ("PATH".into(), "/bin".into()),
            ("PIP_RETRIES".into(), "3".into()),
            // npm reads its variables in any case.
            ("NPM_CONFIG_FETCH_RETRIES".into(), "2".into()),
        ];

        stop_retries(&mut env);

        let env: Vec<_> = env
            .iter()
            .map(|(name, value)| format!("{}={}", name.display(), value.display()))
            .collect();
        assert_eq!(
            env,
            [
                "PATH=/bin",
                "PIP_RETRIES=3",
                "NPM_CONFIG_FETCH_RETRIES=2",
                "CARGO_NET_RETRY=0",
                "UV_HTTP_RETRIES=0",
            ]
        );
    }

    #[test]
    fn a_command_is_given_a_temp_folder_when_the_environment_names_none() {
        let named =
            command_environment_with(vec![("TMPDIR".into(), "/var/folders/x/T".into())], false);
        let unnamed = command_environment_with(vec![("PATH".into(), "/bin".into())], false);
        let temp = |env: &[(OsString, OsString)]| {
            env.iter()
                .find(|(key, _)| key == "TMPDIR")
                .map(|(_, value)| value.clone())
        };

        assert_eq!(temp(&named), Some("/var/folders/x/T".into()));
        assert_eq!(
            temp(&unnamed),
            Some(std::env::temp_dir().into_os_string()),
            "the folder the booth lets a command write, not /tmp"
        );
    }

    #[test]
    fn command_environment_passes_only_allowed_nonsecret_values() {
        let env = command_environment_with(
            vec![
                ("PATH".into(), "/bin".into()),
                ("XDG_CACHE_HOME".into(), "/tmp/cache".into()),
                ("CARGO_TARGET_DIR".into(), "/tmp/cargo-target".into()),
                ("SCCACHE_DIR".into(), "/tmp/sccache".into()),
                ("XDG_API_KEY".into(), "secret".into()),
                ("ANTHROPIC_API_KEY".into(), "secret".into()),
                ("AWS_SECRET_ACCESS_KEY".into(), "secret".into()),
                ("LD_PRELOAD".into(), "bad".into()),
                ("RECODE_SECRET".into(), "bad".into()),
            ],
            false,
        );
        let names: Vec<_> = env.iter().map(|(key, _)| key.to_string_lossy()).collect();
        assert!(names.contains(&"PATH".into()));
        assert!(names.contains(&"XDG_CACHE_HOME".into()));
        assert!(names.contains(&"CARGO_TARGET_DIR".into()));
        assert!(names.contains(&"SCCACHE_DIR".into()));
        assert!(names.contains(&"RECODE_AGENT".into()));
        assert!(!names.contains(&"XDG_API_KEY".into()));
        assert!(!names.contains(&"ANTHROPIC_API_KEY".into()));
        assert!(!names.contains(&"AWS_SECRET_ACCESS_KEY".into()));
        assert!(!names.contains(&"LD_PRELOAD".into()));
        assert!(!names.contains(&"RECODE_SECRET".into()));
    }

    #[cfg(unix)]
    #[test]
    fn fast_build_tools_injects_sccache_without_overwriting_existing_wrapper() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fake_sccache = dir.path().join("sccache");
        std::fs::write(&fake_sccache, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_sccache, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = command_environment_with(
            vec![("PATH".into(), dir.path().as_os_str().to_os_string())],
            true,
        );
        let wrapper = env
            .iter()
            .find(|(k, _)| k == "RUSTC_WRAPPER")
            .map(|(_, v)| v.to_string_lossy().into_owned());
        assert_eq!(wrapper.as_deref(), fake_sccache.to_str());

        let preserved = command_environment_with(
            vec![
                ("PATH".into(), dir.path().as_os_str().to_os_string()),
                ("RUSTC_WRAPPER".into(), "/custom/wrapper".into()),
            ],
            true,
        );
        let kept = preserved
            .iter()
            .find(|(k, _)| k == "RUSTC_WRAPPER")
            .map(|(_, v)| v.to_string_lossy().into_owned());
        assert_eq!(kept.as_deref(), Some("/custom/wrapper"));
    }
}
