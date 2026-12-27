//! The command line of the chat process the dashboard starts: which flags it gets for the
//! provider, the model, the helper mode and the permission level.
//!
//! The dashboard's own launch flags are the base; each choice the person makes in the page
//! replaces its flag. Limits: the chat process is restarted to pick up a change, so a turn in
//! progress is stopped.

use recode_core::work_mode::{Helpers, WorkMode};
use std::ffi::OsString;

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
    let mode = WorkMode::from_name(orchestrator).unwrap_or(WorkMode::Standard);
    // Asking first replaces what the level lets run, not what it refuses. Reads are never asked about.
    let asks_first = mode.asks_first();
    // Until a level is chosen on the page, it is the one that the dashboard was started with.
    let level = gate_mode.or_else(|| {
        let at = base_args.iter().position(|arg| arg == "--gate")?;
        base_args.get(at + 1)?.to_str()
    });
    let no_secret_reads = asks_first && matches!(level, Some("dev" | "full_auto"));
    let no_push = no_push || (asks_first && level == Some("full_auto"));
    let gate_mode = if asks_first { Some("ask") } else { gate_mode };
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
            || (arg == "--gate" && gate_mode.is_some())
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
            || arg == "--no-secret-reads"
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
    if no_secret_reads {
        out.push("--no-secret-reads".into());
    }
    match mode.helpers() {
        Helpers::None => {}
        Helpers::ReadOnly => out.push("--delegate-readonly".into()),
        Helpers::Editing => out.extend(
            [
                "--delegate-readonly",
                "--delegate-edit",
                "--delegate-edit-parallel",
            ]
            .map(OsString::from),
        ),
    }
    // `--max-requests` caps every model call the chat process makes, helpers included, for the life
    // of the chat, not one turn. Without helpers the agent keeps its limit for each turn.
    if let Some(cap) = mode.request_cap() {
        out.extend(["--local-workers", "--max-requests"].map(OsString::from));
        out.push(cap.to_string().into());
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

    fn args_for(mode: &str, gate: Option<&str>) -> Vec<String> {
        strings(&build_live_args(
            &dashboard_base(&[]),
            None,
            None,
            mode,
            None,
            gate,
        ))
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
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

    /// The page says that Plan asks before each change, and there is no level at which it does not.
    #[test]
    fn plan_asks_whatever_level_was_chosen() {
        for chosen in [
            None,
            Some("workspace"),
            Some("dev"),
            Some("free"),
            Some("full_auto"),
        ] {
            let args = args_for("plan", chosen);
            assert_eq!(values(&args, "--gate"), ["ask"], "{chosen:?}");
            assert_eq!(values(&args, "--booth"), ["required"], "{chosen:?}");
            assert!(!args.iter().any(|arg| arg == "--full-auto"), "{chosen:?}");
        }
        assert_eq!(values(&args_for("smart", Some("free")), "--gate"), ["free"]);
    }

    /// `ask` never asks about a read, so without the flag Plan would open `.env` where Dev refuses it.
    #[test]
    fn plan_keeps_what_the_chosen_level_refuses() {
        for (chosen, secret_reads, push) in [
            ("workspace", false, false),
            ("free", false, false),
            ("dev", true, false),
            ("full_auto", true, true),
        ] {
            let args = args_for("plan", Some(chosen));
            let has = |flag: &str| args.iter().any(|arg| arg == flag);
            assert_eq!(has("--no-secret-reads"), secret_reads, "{chosen}: {args:?}");
            assert_eq!(has("--no-push"), push, "{chosen}: {args:?}");
        }
        // Nothing was chosen on the page: it is the level that the dashboard was started with.
        let started_with = ["--gate".into(), "dev".into()];
        let args = strings(&build_live_args(
            &started_with,
            None,
            None,
            "plan",
            None,
            None,
        ));
        assert_eq!(values(&args, "--gate"), ["ask"]);
        assert!(
            args.iter().any(|arg| arg == "--no-secret-reads"),
            "{args:?}"
        );
        let args = strings(&build_live_args(
            &started_with,
            None,
            None,
            "smart",
            None,
            None,
        ));
        assert_eq!(values(&args, "--gate"), ["dev"]);
        // Full access of the page turns the sandbox off, and the setting it was started with does not.
        let free = ["--gate", "free", "--booth", "required"].map(OsString::from);
        let args = strings(&build_live_args(&free, None, None, "smart", None, None));
        assert_eq!(values(&args, "--booth"), ["required"], "{args:?}");
        let dev = args_for("smart", Some("dev"));
        assert!(!dev.iter().any(|arg| arg == "--no-secret-reads"), "{dev:?}");
    }

    #[test]
    fn a_mode_has_the_same_flags_under_each_of_its_names() {
        for (name, other) in [("rush", "fast"), ("deep", "team"), ("Standard", "smart")] {
            assert_eq!(args_for(name, None), args_for(other, None), "{name}");
        }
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
