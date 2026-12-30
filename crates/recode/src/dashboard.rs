//! Bounded, review-before-send editor input and the offline dashboard demo.

use anyhow::{Context, Result, bail};
use recode_server::EditorSelection;
use recode_tape::checkout::{command_with_git, is_git_there};
use serde::Deserialize;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub const EDITOR_INPUT_MAX_BYTES: u64 = 32 * 1024;
pub const SELECTION_MAX_BYTES: usize = 8 * 1024;
const PATH_MAX_BYTES: usize = 1024;
pub const DEMO_SCRIPT: &str = include_str!("../../../examples/mock-showcase-demo.json");

/// Populate the offline `--demo` workspace with a small multi-file Python service
/// and best-effort initial Git commit so live diffs and `Files` work out of the box.
pub fn seed_demo_project(project: &Path) -> Result<()> {
    let src_dir = project.join("src");
    let tests_dir = project.join("tests");
    std::fs::create_dir_all(&src_dir).context("cannot create demo src directory")?;
    std::fs::create_dir_all(&tests_dir).context("cannot create demo tests directory")?;

    std::fs::write(
        project.join("README.md"),
        "# Mini Service Demo\n\nStarter workspace for the offline Recodeing showcase.\n",
    )
    .context("cannot seed demo README.md")?;

    std::fs::write(
        src_dir.join("cache.py"),
        "class SimpleCache:\n    def __init__(self):\n        self._store = {}\n\n    def get(self, key):\n        return self._store.get(key)\n\n    def set(self, key, value):\n        self._store[key] = value\n",
    )
    .context("cannot seed demo src/cache.py")?;

    std::fs::write(
        src_dir.join("server.py"),
        "from src.cache import SimpleCache\n\ncache = SimpleCache()\n\n\ndef handle_request(path, compute):\n    cached = cache.get(path)\n    if cached is not None:\n        return {\"status\": 200, \"cached\": True, \"body\": cached}\n    body = compute(path)\n    cache.set(path, body)\n    return {\"status\": 200, \"cached\": False, \"body\": body}\n",
    )
    .context("cannot seed demo src/server.py")?;

    std::fs::write(
        tests_dir.join("test_cache.py"),
        "from src.cache import SimpleCache\n\n\ndef test_roundtrip():\n    c = SimpleCache()\n    c.set(\"k\", \"v\")\n    assert c.get(\"k\") == \"v\"\n",
    )
    .context("cannot seed demo tests/test_cache.py")?;

    if !is_git_there() {
        // The demo is a folder like any other then.
        return Ok(());
    }
    // Not `checkout::git`: what Git says of the demo goes to the terminal as it is, and stops nothing.
    let git = if Path::new("/usr/bin/git").exists() {
        "/usr/bin/git"
    } else {
        "git"
    };
    let _ = command_with_git(git)
        .args(["init", "-q"])
        .current_dir(project)
        .status();
    let _ = command_with_git(git)
        .args(["add", "-A"])
        .current_dir(project)
        .status();
    let _ = command_with_git(git)
        .args([
            "-c",
            "user.name=Recodeing Demo",
            "-c",
            "user.email=demo@recodeing.local",
            "commit",
            "-q",
            "-m",
            "Initial demo workspace",
        ])
        .current_dir(project)
        .status();

    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditorInput {
    format: String,
    path: String,
    text: String,
    first_line: u32,
    last_line: u32,
    unsaved: bool,
}

/// Whether `recode desktop` should hand off to the installed native macOS `.app` bundle.
pub fn desktop_should_handoff_to_mac_app(
    is_macos: bool,
    browser_window: bool,
    has_session_overrides: bool,
) -> bool {
    is_macos && !browser_window && !has_session_overrides
}

/// Resolve which directory `recode open` / `recode desktop` hands to `Recodeing.app`.
/// Explicit `--project` always wins; otherwise `$PWD` is used unless `$PWD` is `/` or `$HOME`
/// (or an ancestor of `$HOME`), in which case `Recodeing.app` opens its saved workspace.
pub fn resolve_mac_handoff_project(
    explicit_project: Option<&Path>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> Result<Option<PathBuf>> {
    if let Some(proj) = explicit_project {
        let canonical = proj
            .canonicalize()
            .context("cannot open dashboard project")?;
        if !canonical.is_dir() {
            bail!("the dashboard project must be a directory");
        }
        return Ok(Some(canonical));
    }
    let Some(cur) = cwd else {
        return Ok(None);
    };
    let Ok(canonical) = cur.canonicalize() else {
        return Ok(None);
    };
    if !canonical.is_dir() || canonical.parent().is_none() {
        return Ok(None);
    }
    let canonical_home = home.and_then(|h| h.canonicalize().ok());
    if canonical_home
        .as_deref()
        .is_some_and(|h| h.starts_with(&canonical))
    {
        return Ok(None);
    }
    Ok(Some(canonical))
}

pub fn read_editor_selection(reader: impl Read) -> Result<EditorSelection> {
    let mut bytes = Vec::new();
    reader
        .take(EDITOR_INPUT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("cannot read editor context")?;
    if bytes.len() as u64 > EDITOR_INPUT_MAX_BYTES
        || !bytes.ends_with(b"\n")
        || bytes[..bytes.len() - 1]
            .iter()
            .any(|byte| matches!(*byte, b'\n' | b'\r'))
    {
        bail!("editor context must be one complete, bounded JSON line");
    }
    let text = std::str::from_utf8(&bytes).context("editor context must be UTF-8")?;
    let value = recode_line::parse_unique_json(text)
        .map_err(|_| anyhow::anyhow!("editor context is invalid or has duplicate fields"))?;
    let input: EditorInput = serde_json::from_value(value)
        .map_err(|_| anyhow::anyhow!("editor context has an unsupported shape"))?;
    let path = Path::new(&input.path);
    if input.format != "recode-editor-context@v1"
        || input.path.is_empty()
        || input.path.len() > PATH_MAX_BYTES
        || input.path.contains('\\')
        || input.path.chars().any(char::is_control)
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        || recode_core::paths::sensitive_project_path(path)
        || input.text.is_empty()
        || input.text.len() > SELECTION_MAX_BYTES
        || input.first_line == 0
        || input.last_line < input.first_line
    {
        bail!("editor context has an invalid path, selection, or line range");
    }
    let (path, path_findings) = recode_tape::redact::redact_string(&input.path);
    let (text, text_findings) = recode_tape::redact::redact_string(&input.text);
    if path.len() > PATH_MAX_BYTES
        || text.len() > SELECTION_MAX_BYTES
        || recode_tape::redact::redact_string(&path).0 != path
        || recode_tape::redact::redact_string(&text).0 != text
    {
        bail!("editor context could not be redacted safely");
    }
    Ok(EditorSelection {
        path,
        text,
        first_line: input.first_line,
        last_line: input.last_line,
        unsaved: input.unsaved,
        redacted: !path_findings.is_empty() || !text_findings.is_empty(),
    })
}

pub(crate) fn write_launch_page(dir: &Path, url: &str) -> Result<PathBuf> {
    let is_plain = url
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'/' | b'.' | b'#'));
    if !is_plain {
        bail!("dashboard link contains unexpected characters");
    }
    let page = dir.join("open.html");
    let html = format!(
        "<!doctype html>\n<meta charset=\"utf-8\">\n<title>Recodeing</title>\n\
         <meta http-equiv=\"refresh\" content=\"0;url={url}\">\n\
         <p><a href=\"{url}\">Open Recodeing</a></p>\n"
    );
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&page)
        .context("cannot create the dashboard launch page")?;
    std::io::Write::write_all(&mut file, html.as_bytes())
        .context("cannot write the dashboard launch page")?;
    Ok(page)
}

pub(crate) fn open_desktop_window(
    url: &str,
    work_dir: &Path,
    project: &Path,
) -> Result<tempfile::TempDir> {
    let launch_dir = recode_gate::work_folder(work_dir, "recode-open-")
        .context("cannot create a private directory for the dashboard launch page")?;
    let launch_real = launch_dir
        .path()
        .canonicalize()
        .unwrap_or_else(|_| launch_dir.path().to_path_buf());
    let page = write_launch_page(&launch_real, url)?;
    let page_url = url::Url::from_file_path(&page)
        .map_err(|()| anyhow::anyhow!("cannot form a file URL for the dashboard launch page"))?;
    let app_flag = format!("--app={page_url}");
    let app_candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
            PathBuf::from("/Applications/Arc.app/Contents/MacOS/Arc"),
        ]
    } else if cfg!(target_os = "linux") {
        [
            "google-chrome",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ]
        .into_iter()
        .filter_map(|name| recode_tools::installed_program(name, project))
        .collect()
    } else {
        Vec::new()
    };
    let safe_path = recode_tools::safe_path_env(Some(project))
        .unwrap_or_else(|| std::ffi::OsString::from("/usr/bin:/bin"));
    for bin in &app_candidates {
        let mut cmd = std::process::Command::new(bin);
        cmd.arg(&app_flag)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if cfg!(target_os = "linux") {
            cmd.env("PATH", &safe_path);
        }
        if let Ok(child) = cmd.spawn() {
            drop(child);
            return Ok(launch_dir);
        }
    }
    let opener: Option<PathBuf> = if cfg!(target_os = "macos") {
        Some(PathBuf::from("/usr/bin/open"))
    } else {
        recode_tools::installed_program("xdg-open", project)
    };
    if let Some(opener) = opener {
        let mut cmd = std::process::Command::new(opener);
        cmd.arg(&page)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if cfg!(target_os = "linux") {
            cmd.env("PATH", &safe_path);
        }
        let _ = cmd.spawn();
    }
    Ok(launch_dir)
}

/// What `recode capabilities` says about the dashboard.
pub(crate) fn capabilities() -> serde_json::Value {
    serde_json::json!({
        "command": "recode dashboard",
        "event_format": "recode-dashboard@v2",
        "loopback_only": true,
        "single_session": true,
        "private_link_required": true,
        "gate": "workspace",
        "command_sandbox": "required",
        "startup_details_before_first_prompt": true,
        "provider_verified_at_startup": false,
        "offline_demo_flag": "--demo",
        "editor_context_flag": "--editor-context-stdin",
        "editor_context_format": "recode-editor-context@v1",
        "editor_context_max_input_bytes": EDITOR_INPUT_MAX_BYTES,
        "editor_selection_max_bytes": SELECTION_MAX_BYTES,
        "editor_selection_automatically_sent": false,
        "work_receipt_complete_audit": false,
        "browser_unload_warning_guaranteed": false,
        "saves_conversation": false,
        "local_swarm_supported": false,
        "imorb_goals_supported": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(path: &str, text: &str) -> Vec<u8> {
        format!(
            "{}\n",
            json!({"format":"recode-editor-context@v1", "path":path, "text":text,
            "first_line":1, "last_line":2, "unsaved":true})
        )
        .into_bytes()
    }

    #[test]
    fn selection_is_bounded_and_redacted_before_display() {
        let secret = format!("{}{}", "AKIA", "1111111111111111");
        let selection =
            read_editor_selection(input("src/app.rs", &format!("key={secret}\n")).as_slice())
                .unwrap();
        assert!(selection.redacted);
        assert!(!selection.text.contains(&secret));
        assert!(selection.unsaved);
        assert_eq!(selection.path, "src/app.rs");
        assert!(
            read_editor_selection(
                input("src/app.rs", &"x".repeat(SELECTION_MAX_BYTES + 1)).as_slice()
            )
            .is_err()
        );
    }

    #[test]
    fn resolve_mac_handoff_project_uses_cwd_for_real_repos_and_skips_home_or_root() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_home = tmp.path().join("home");
        let repo = fake_home.join("my-repo");
        std::fs::create_dir_all(&repo).unwrap();
        let canonical_repo = repo.canonicalize().unwrap();

        // `cd ~/my-repo && recode open` opens `~/my-repo`
        assert_eq!(
            resolve_mac_handoff_project(None, Some(&repo), Some(&fake_home)).unwrap(),
            Some(canonical_repo.clone())
        );
        // Explicit `--project` wins even when cwd is $HOME
        assert_eq!(
            resolve_mac_handoff_project(Some(&repo), Some(&fake_home), Some(&fake_home)).unwrap(),
            Some(canonical_repo)
        );
        // Running `recode open` from bare `$HOME` or `/` returns `None` so Recodeing.app opens its saved project
        assert_eq!(
            resolve_mac_handoff_project(None, Some(&fake_home), Some(&fake_home)).unwrap(),
            None
        );
        assert_eq!(
            resolve_mac_handoff_project(None, Some(Path::new("/")), Some(&fake_home)).unwrap(),
            None
        );
    }

    #[test]
    fn invalid_or_sensitive_paths_and_ambiguous_json_are_rejected() {
        for path in ["../outside", "/absolute", "a/../b", ".env", "a\\b", ""] {
            assert!(
                read_editor_selection(input(path, "x").as_slice()).is_err(),
                "accepted {path}"
            );
        }
        let duplicate = b"{\"format\":\"recode-editor-context@v1\",\"path\":\"a\",\"path\":\"b\",\"text\":\"x\",\"first_line\":1,\"last_line\":1,\"unsaved\":false}\n";
        assert!(read_editor_selection(duplicate.as_slice()).is_err());
        assert!(read_editor_selection(b"{}".as_slice()).is_err());
        let mut multiline = input("a", "x");
        multiline.insert(1, b'\n');
        assert!(read_editor_selection(multiline.as_slice()).is_err());
        let mut extra_line = input("a", "x");
        extra_line.push(b'\n');
        assert!(read_editor_selection(extra_line.as_slice()).is_err());
    }

    #[test]
    fn demo_seed_files_match_showcase_script_edits() {
        let dir = tempfile::tempdir().unwrap();
        seed_demo_project(dir.path()).unwrap();
        let script: serde_json::Value = serde_json::from_str(DEMO_SCRIPT).unwrap();
        let steps = script["steps"].as_array().unwrap();
        assert!(steps.len() >= 3);
        let edits = steps[1]["tool_calls"][0]["input"]["edits"]
            .as_array()
            .unwrap();
        assert_eq!(edits.len(), 3);
        for edit in edits {
            let rel = edit["path"].as_str().unwrap();
            let old_text = edit["old_text"].as_str().unwrap();
            let content = std::fs::read_to_string(dir.path().join(rel)).unwrap();
            assert!(
                content.contains(old_text),
                "seeded {rel} missing expected snippet"
            );
        }
    }

    #[test]
    fn launch_page_carries_the_link_and_is_private_to_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let url = "http://127.0.0.1:4321/#0123abcd";
        let page = super::write_launch_page(dir.path(), url).unwrap();
        let html = std::fs::read_to_string(&page).unwrap();
        assert!(html.contains("content=\"0;url=http://127.0.0.1:4321/#0123abcd\""));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&page).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn launch_page_refuses_a_link_that_could_break_out_of_the_markup() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::write_launch_page(dir.path(), "http://127.0.0.1:1/#\"><script>").is_err());
    }
}
