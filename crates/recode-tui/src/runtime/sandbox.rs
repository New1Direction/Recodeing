//! The `/sandbox` command: start, reset, run in and stop the browser sandbox.

use super::*;
use crate::state::SandboxCommand;
use recode_core::paths::Dirs;

pub(super) async fn handle_sandbox_action(
    state: &mut AppState,
    guard: &mut TerminalGuard,
    active_sandbox: &mut Option<Arc<SandboxHandle>>,
    active_preset: &mut Option<SandboxPreset>,
    cmd: SandboxCommand,
) -> io::Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match cmd {
        SandboxCommand::Status => {
            if let Some(sb) = active_sandbox.as_ref().filter(|s| s.info().running) {
                let info = sb.info();
                state.push_notice(
                    &format!(
                        "Sandbox running: {} ({:?}, net={}, {} project files copied to /work). Use /sb <cmd> or /sandbox stop.",
                        info.preset_name, info.distro, info.network, info.staged_files
                    ),
                    false,
                );
            } else {
                let (_, hint) = recode_tools::sandbox::node_runtime_status();
                state.push_notice(
                    &format!(
                        "Sandbox is off. Start with `/sandbox start` (presets: quick, full, minimal) or `/sb <cmd>`. {hint}"
                    ),
                    false,
                );
            }
            guard.terminal.draw(|frame| draw(frame, state))?;
        }
        SandboxCommand::Stop => {
            if let Some(sb) = active_sandbox.take() {
                let _ = tokio::task::spawn_blocking(move || sb.stop()).await;
                state.push_notice("Sandbox stopped.", false);
            } else {
                state.push_notice("Sandbox is already off.", false);
            }
            *active_preset = None;
            guard.terminal.draw(|frame| draw(frame, state))?;
        }
        SandboxCommand::Start { preset, network } => {
            start_or_reset_sandbox(
                state,
                guard,
                active_sandbox,
                active_preset,
                &cwd,
                preset,
                Some(network),
            )
            .await?;
        }
        SandboxCommand::Reset => {
            let preset_id = active_preset.as_ref().map(|p| p.id.clone());
            let net = active_preset.as_ref().map(|p| p.network);
            start_or_reset_sandbox(
                state,
                guard,
                active_sandbox,
                active_preset,
                &cwd,
                preset_id,
                net,
            )
            .await?;
        }
        SandboxCommand::Run(line) => {
            if active_sandbox.as_ref().is_none_or(|s| !s.info().running) {
                let started = start_or_reset_sandbox(
                    state,
                    guard,
                    active_sandbox,
                    active_preset,
                    &cwd,
                    None,
                    Some(false),
                )
                .await?;
                if !started {
                    return Ok(());
                }
            }
            let Some(sb) = active_sandbox.clone() else {
                return Ok(());
            };
            state.push_notice(&format!("sandbox$ {line}"), false);
            guard.terminal.draw(|frame| draw(frame, state))?;
            let res =
                tokio::task::spawn_blocking(move || sb.exec(&line, Some("/work"), 60_000)).await;
            match res {
                Ok(Ok(out)) => {
                    if !out.stdout.trim().is_empty() {
                        state.push_notice(out.stdout.trim_end(), false);
                    }
                    if !out.stderr.trim().is_empty() {
                        state.push_notice(out.stderr.trim_end(), out.exit_code != 0);
                    }
                    if out.exit_code != 0 {
                        state.push_notice(&format!("Sandbox exit code: {}", out.exit_code), true);
                    }
                }
                Ok(Err(err)) => state.push_notice(&format!("Sandbox error: {err}"), true),
                Err(_) => state.push_notice("Sandbox task interrupted.", true),
            }
            guard.terminal.draw(|frame| draw(frame, state))?;
        }
    }
    Ok(())
}

async fn start_or_reset_sandbox(
    state: &mut AppState,
    guard: &mut TerminalGuard,
    active_sandbox: &mut Option<Arc<SandboxHandle>>,
    active_preset: &mut Option<SandboxPreset>,
    cwd: &std::path::Path,
    preset_id: Option<String>,
    network: Option<bool>,
) -> io::Result<bool> {
    if let Some(old) = active_sandbox.take() {
        let _ = tokio::task::spawn_blocking(move || old.stop()).await;
    }
    state.push_notice(
        "Starting Instant Sandbox (staging clean workspace copy)...",
        false,
    );
    guard.terminal.draw(|frame| draw(frame, state))?;

    let root = cwd.to_path_buf();
    let res = tokio::task::spawn_blocking(
        move || -> Result<(Arc<SandboxHandle>, SandboxPreset, Option<String>), String> {
            let (mut preset, held_back) = if let Ok(dirs) = Dirs::from_env() {
                // A project preset's network and setup commands apply only once trusted.
                let set = recode_mcp::trust::sandboxes(&dirs, &root);
                let held_back = set
                    .held_back(preset_id.as_deref())
                    .map(|held| held.notice.clone());
                (set.resolve(preset_id.as_deref()), held_back)
            } else {
                let preset = recode_core::sandbox::builtin_sandboxes()
                    .into_iter()
                    .find(|p| Some(p.id.as_str()) == preset_id.as_deref())
                    .unwrap_or_else(SandboxPreset::builtin_default);
                (preset, None)
            };
            if let Some(net) = network {
                preset.network = net;
            }
            let handle = SandboxHandle::start(&root, &preset)?;
            Ok((Arc::new(handle), preset, held_back))
        },
    )
    .await;

    match res {
        Ok(Ok((handle, preset, held_back))) => {
            let info = handle.info();
            *active_sandbox = Some(handle);
            *active_preset = Some(preset);
            if let Some(held_back) = held_back {
                state.push_notice(&held_back, true);
            }
            state.push_notice(
                &format!(
                    "Sandbox ready: {} ({}ms, {} files at /work). Run commands with `/sb <cmd>`.",
                    info.preset_name, info.boot_ms, info.staged_files
                ),
                false,
            );
            guard.terminal.draw(|frame| draw(frame, state))?;
            Ok(true)
        }
        Ok(Err(err)) => {
            state.push_notice(&format!("Sandbox unavailable: {err}"), true);
            guard.terminal.draw(|frame| draw(frame, state))?;
            Ok(false)
        }
        Err(_) => {
            state.push_notice("Sandbox startup interrupted.", true);
            guard.terminal.draw(|frame| draw(frame, state))?;
            Ok(false)
        }
    }
}
