//! The command line of the chat process the dashboard starts: which flags it gets for the
//! provider, the model, the helper mode and the permission level.
//!
//! The dashboard's own launch flags are the base; each choice the person makes in the page
//! replaces its flag. Limits: the chat process is restarted to pick up a change, so a turn in
//! progress is stopped.

use std::ffi::OsString;

/// `--max-requests` caps every model call the chat process makes, helpers included, for the
/// life of the chat, not one turn. Helper modes need a shared cap; size it for a whole chat.
const PLAN_CHAT_REQUEST_CAP: u32 = 60;
const DEEP_CHAT_REQUEST_CAP: u32 = 120;

#[cfg(test)]
pub(crate) fn build_live_args(
    base_args: &[OsString],
    provider: Option<&str>,
    model: Option<&str>,
    orchestrator: &str,
    resume_take_id: Option<&str>,
    gate_mode: Option<&str>,
) -> Vec<OsString> {
    build_live_args_with_flags(
        base_args,
        provider,
        model,
        orchestrator,
        resume_take_id,
        gate_mode,
        false,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_live_args_with_flags(
    base_args: &[OsString],
    provider: Option<&str>,
    model: Option<&str>,
    orchestrator: &str,
    resume_take_id: Option<&str>,
    gate_mode: Option<&str>,
    ultraspeed: bool,
    no_push: bool,
    unplugged: bool,
) -> Vec<OsString> {
    let is_full_auto = gate_mode == Some("full_auto");
    // Full Access means what the page says: no questions and no sandbox. The gate alone would
    // leave the chat's commands confined with the network off, whatever level was chosen.
    let is_full_access = gate_mode == Some("free");
    // The dashboard starts without the sandbox in Full Access only, so a safer level brings it back.
    let sandbox_returns = gate_mode.is_some()
        && !is_full_auto
        && !is_full_access
        && base_args
            .windows(2)
            .any(|pair| pair[0] == "--booth" && pair[1] == "off");
    let mut out = Vec::with_capacity(base_args.len() + 18);
    let mut i = 0;
    while i < base_args.len() {
        let arg = &base_args[i];
        if (arg == "--provider"
            || arg == "--model"
            || arg == "--resume"
            || arg == "--max-requests"
            || (gate_mode.is_some() && arg == "--gate")
            || ((is_full_auto || is_full_access || sandbox_returns) && arg == "--booth")
            // The command line refuses a booth network setting when the booth is off.
            || (is_full_access && arg == "--booth-network"))
            && i + 1 < base_args.len()
        {
            i += 2;
            continue;
        }
        if arg == "--delegate-readonly"
            || arg == "--delegate-edit"
            || arg == "--delegate-edit-parallel"
            || arg == "--local-workers"
            || arg == "--full-auto"
            || arg == "--ultraspeed"
            || arg == "--no-push"
            || arg == "--unplugged"
        {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    if let Some(p) = provider {
        out.push("--provider".into());
        out.push(p.into());
    }
    if let Some(m) = model {
        out.push("--model".into());
        out.push(m.into());
    }
    if is_full_auto {
        out.push("--full-auto".into());
    } else if let Some(gate) = gate_mode {
        out.push("--gate".into());
        out.push(gate.into());
    }
    if is_full_access {
        out.push("--booth".into());
        out.push("off".into());
    } else if sandbox_returns {
        out.push("--booth".into());
        out.push("required".into());
    }
    if ultraspeed {
        out.push("--ultraspeed".into());
    }
    if unplugged {
        out.push("--unplugged".into());
    }
    if no_push && !is_full_auto {
        out.push("--no-push".into());
    }
    match orchestrator {
        // Rush, like Smart, keeps the agent's per-turn limit and no whole-chat cap.
        "rush" => {}
        "plan" => {
            out.push("--delegate-readonly".into());
            out.push("--local-workers".into());
            out.push("--max-requests".into());
            out.push(PLAN_CHAT_REQUEST_CAP.to_string().into());
        }
        "deep" | "team" | "auto" => {
            out.push("--delegate-readonly".into());
            out.push("--delegate-edit".into());
            out.push("--delegate-edit-parallel".into());
            out.push("--local-workers".into());
            out.push("--max-requests".into());
            out.push(DEEP_CHAT_REQUEST_CAP.to_string().into());
        }
        _ => {}
    }
    if let Some(take_id) = resume_take_id {
        out.push("--resume".into());
        out.push(take_id.into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `recode dashboard` starts its chat process with.
    fn dashboard_base(extra: &[&str]) -> Vec<OsString> {
        ["--gate", "workspace", "--booth", "required", "--live-input"]
            .iter()
            .chain(extra)
            .map(OsString::from)
            .collect()
    }

    fn flags(base: &[OsString], gate: &str) -> Vec<String> {
        build_live_args_with_flags(
            base,
            Some("anthropic"),
            Some("m"),
            "fast",
            None,
            Some(gate),
            false,
            false,
            false,
        )
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
    }

    #[test]
    fn a_safer_level_brings_the_sandbox_back() {
        let base = ["--gate", "free", "--booth", "off", "--live-input"].map(OsString::from);
        for gate in ["ask", "dev", "workspace"] {
            let args = flags(&base, gate);
            assert_eq!(values(&args, "--booth"), ["required"], "{gate}");
            assert_eq!(values(&args, "--gate"), [gate]);
        }
        assert_eq!(values(&flags(&base, "free"), "--booth"), ["off"]);
        // With no choice on the page, both are what the dashboard started with.
        let args =
            build_live_args_with_flags(&base, None, None, "fast", None, None, false, false, false);
        let args: Vec<_> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            (values(&args, "--gate"), values(&args, "--booth")),
            (vec!["free"], vec!["off"])
        );
    }

    /// Every value given for `flag`.
    fn values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
            .collect()
    }

    #[test]
    fn full_access_turns_the_sandbox_off() {
        let args = flags(&dashboard_base(&[]), "free");

        assert_eq!(values(&args, "--gate"), ["free"]);
        assert_eq!(values(&args, "--booth"), ["off"]);
    }

    #[test]
    fn every_other_level_keeps_the_sandbox_the_dashboard_started_with() {
        for gate in ["ask", "dev", "workspace"] {
            let args = flags(&dashboard_base(&[]), gate);

            assert_eq!(values(&args, "--booth"), ["required"], "{gate}");
        }
    }

    #[test]
    fn full_access_drops_the_sandbox_network_flag_the_command_line_would_refuse() {
        let base = dashboard_base(&["--booth-network", "loopback"]);

        assert!(values(&flags(&base, "free"), "--booth-network").is_empty());
        assert_eq!(
            values(&flags(&base, "workspace"), "--booth-network"),
            ["loopback"]
        );
    }
}
