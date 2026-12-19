//! Runtime helpers for live `/model` switching, workspace file indexing, inline shell, and
//! git rewind summaries in `recode-tui`.

use crate::ModelSwitchHook;
use crate::state::AppState;
use recode_agent::Agent;

pub(super) fn apply_model_switch(
    agent: &mut Agent,
    state: &mut AppState,
    switcher: &ModelSwitchHook,
    target: &str,
) {
    let current_provider = state.status.provider.clone();
    let Some(outcome) = switcher.switch(target, &current_provider, &state.available_models) else {
        state.push_notice(
            "Model switching is unavailable in this session configuration.",
            true,
        );
        return;
    };
    match outcome {
        Ok((provider, conn, model)) => {
            agent.switch_model(provider, &conn, &model);
            state.apply_switched_model(&conn, &model);
        }
        Err(reason) => {
            state.push_notice(&format!("Could not switch model: {reason}"), true);
        }
    }
}

pub(super) fn collect_workspace_files(root: &std::path::Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = entries.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if matches!(
                name_str.as_ref(),
                ".git" | "target" | "node_modules" | ".next" | "dist"
            ) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= limit {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

pub(super) async fn run_inline_shell(root: &std::path::Path, cmd: &str) -> (String, bool) {
    let fut = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(root)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(15), fut).await {
        Ok(Ok(output)) => {
            let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&stderr);
            }
            if combined.len() > 6000 {
                combined.truncate(6000);
                combined.push_str("\n...[truncated]");
            }
            (combined, output.status.success())
        }
        Ok(Err(err)) => (format!("failed to run `{cmd}`: {err}"), false),
        Err(_) => (format!("command timed out after 15s: `{cmd}`"), false),
    }
}

pub(super) async fn show_rewind_commits(root: &std::path::Path) -> String {
    match tokio::process::Command::new("git")
        .args(["log", "-n", "5", "--oneline"])
        .current_dir(root)
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if text.is_empty() {
                "No git commits found yet to rewind to.".to_owned()
            } else {
                format!(
                    "Recent commits (create a safe rewind branch with `!git checkout -b rewind-<sha> <sha>`):\n{text}"
                )
            }
        }
        _ => "Git history unavailable in this directory.".to_owned(),
    }
}
