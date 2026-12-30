use crate::args::Args;
use crate::commands::Command;
use crate::flags::{OutputFormatArg, ProviderArg, parse_provider_arg, provider_arg_name};
use crate::install_info::{self, find_installed_macos_app_in, format_install_lines};
use crate::pair::{PairPresetArg, resolve_pair_preset};
use crate::providers::{resolve_dashboard_provider_and_model, resolve_model};
use crate::setup_report::format_setup_report;
use crate::update_check::validate_release_tag;
use clap::Parser;
#[cfg(feature = "labs")]
use recode_core::config::Settings;
use std::path::Path;

#[test]
fn cli_accepts_short_p_and_output_format_flags() {
    let parsed = Args::try_parse_from(["recode", "-p", "hello world", "--output-format", "json"]);
    let args = parsed.expect("-p and --output-format json should parse cleanly");
    assert_eq!(args.prompt.as_deref(), Some("hello world"));
    assert_eq!(args.output_format, OutputFormatArg::Json);

    let stream = Args::try_parse_from(["recode", "-p", "hi", "--output-format", "stream-json"])
        .expect("-p and --output-format stream-json should parse cleanly");
    assert_eq!(stream.output_format, OutputFormatArg::StreamJson);
}

#[test]
fn cli_accepts_desktop_subcommand() {
    let parsed = Args::try_parse_from(["recode", "desktop", "--demo", "--port", "0"])
        .expect("recode desktop --demo --port 0 should parse cleanly");
    assert!(matches!(
        parsed.command,
        Some(Command::Desktop {
            demo: true,
            port: 0,
            ..
        })
    ));
}

// Google closed gemini-2.5-pro to new users and lists gemini-4-hydrogen as its default
// general-purpose model (aistudio.google.com/docs/latest-model, read 2026-12-05).
#[test]
fn gemini_defaults_to_a_model_new_users_can_call() {
    let model = resolve_model(None, ProviderArg::Gemini, false).expect("gemini has a default");
    assert_eq!(model, "gemini-4-hydrogen");
}

#[test]
fn cli_accepts_setup_check_and_gemini_provider() {
    let setup = Args::try_parse_from(["recode", "setup", "--check"])
        .expect("recode setup --check should parse cleanly");
    assert!(matches!(
        setup.command,
        Some(Command::Setup {
            check: true,
            auto: false
        })
    ));

    let gemini = Args::try_parse_from(["recode", "--provider", "gemini", "--doctor"])
        .expect("recode --provider gemini --doctor should parse cleanly");
    assert!(matches!(gemini.provider, Some(ProviderArg::Gemini)));
    assert!(matches!(
        parse_provider_arg("google"),
        Some(ProviderArg::Gemini)
    ));

    let report = format_setup_report(None, Some(&["a".into(), "b".into()]), None);
    assert!(report.contains("Google Gemini"));
    assert!(report.contains("Ollama          running on 127.0.0.1:11434: a, b"));
    assert!(report.contains("LM Studio       not detected on 127.0.0.1:1234"));
}

#[test]
fn cli_accepts_pair_presets_and_second_ear_flag() {
    let opus_neon = Args::try_parse_from(["recode", "--pair", "opus+neon"])
        .expect("recode --pair opus+neon should parse cleanly");
    assert_eq!(opus_neon.pair, Some(PairPresetArg::OpusNeon));

    let neon_opus = Args::try_parse_from(["recode", "--pair", "neon+opus", "--second-ear"])
        .expect("recode --pair neon+opus --second-ear should parse cleanly");
    assert_eq!(neon_opus.pair, Some(PairPresetArg::NeonOpus));
    assert!(neon_opus.second_ear);

    let open_pair = Args::try_parse_from(["recode", "open", "--pair", "opus+neon"])
        .expect("recode open --pair opus+neon should parse cleanly");
    assert!(matches!(
        open_pair.command,
        Some(Command::Desktop {
            pair: Some(PairPresetArg::OpusNeon),
            ..
        })
    ));

    let ((l_p, l_m), (r_p, r_m)) =
        resolve_pair_preset(PairPresetArg::OpusNeon, true, true, true, true);
    assert_eq!(provider_arg_name(l_p), "anthropic");
    assert_eq!(l_m, "claude-opus-5-6");
    assert_eq!(provider_arg_name(r_p), "gemini");
    assert_eq!(r_m, "gemini-4-neon");

    let ((pl_p, pl_m), (pr_p, pr_m)) =
        resolve_pair_preset(PairPresetArg::NeonOpus, false, true, false, false);
    assert_eq!(provider_arg_name(pl_p), "gemini");
    assert_eq!(pl_m, "gemini-4-neon");
    assert_eq!(provider_arg_name(pr_p), "claude-agent");
    assert_eq!(pr_m, "opus");

    let ((sub_l_p, sub_l_m), (sub_r_p, sub_r_m)) =
        resolve_pair_preset(PairPresetArg::OpusNeon, false, true, false, true);
    assert_eq!(provider_arg_name(sub_l_p), "claude-agent");
    assert_eq!(sub_l_m, "opus");
    assert_eq!(provider_arg_name(sub_r_p), "gemini-agent");
    assert_eq!(sub_r_m, "gemini-4-neon");
    assert_eq!(
        parse_provider_arg("gemini-agent"),
        Some(ProviderArg::GeminiAgent)
    );
    assert_eq!(
        parse_provider_arg("gemini-plan"),
        Some(ProviderArg::GeminiAgent)
    );
}

#[test]
fn cli_accepts_open_alias_and_browser_window_flag() {
    let open =
        Args::try_parse_from(["recode", "open"]).expect("recode open alias should parse cleanly");
    assert!(matches!(
        open.command,
        Some(Command::Desktop {
            browser_window: false,
            project: None,
            ..
        })
    ));

    let open_proj = Args::try_parse_from(["recode", "open", "--project", "/tmp"])
        .expect("recode open --project /tmp should parse cleanly");
    assert!(matches!(
        open_proj.command,
        Some(Command::Desktop {
            browser_window: false,
            project: Some(_),
            ..
        })
    ));

    let browser = Args::try_parse_from(["recode", "desktop", "--browser-window", "--demo"])
        .expect("recode desktop --browser-window --demo should parse cleanly");
    assert!(matches!(
        browser.command,
        Some(Command::Desktop {
            browser_window: true,
            demo: true,
            ..
        })
    ));
}

#[test]
fn cli_accepts_update_subcommand_and_validates_tags() {
    let plain =
        Args::try_parse_from(["recode", "update"]).expect("recode update should parse cleanly");
    assert!(matches!(
        plain.command,
        Some(Command::Update {
            version: None,
            check: false,
            dismiss: false,
        })
    ));

    let check = Args::try_parse_from(["recode", "update", "--check", "--version", "v0.9.2"])
        .expect("recode update --check --version v0.9.2 should parse cleanly");
    assert!(matches!(
        check.command,
        Some(Command::Update {
            version: Some(_),
            check: true,
            dismiss: false,
        })
    ));

    let dismiss = Args::try_parse_from(["recode", "update", "--dismiss"])
        .expect("recode update --dismiss should parse cleanly");
    assert!(matches!(
        dismiss.command,
        Some(Command::Update {
            version: None,
            check: false,
            dismiss: true,
        })
    ));

    assert_eq!(validate_release_tag("v0.9.2").unwrap(), "v0.9.2");
    assert_eq!(validate_release_tag(" 0.9.2 ").unwrap(), "0.9.2");
    assert!(validate_release_tag("").is_err());
    assert!(validate_release_tag("-flag").is_err());
    assert!(validate_release_tag("v1; rm -rf /").is_err());
    assert!(validate_release_tag("../bad").is_err());
}

#[test]
fn find_installed_macos_app_prefers_first_valid_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let invalid = temp.path().join("Empty/Recodeing.app");
    std::fs::create_dir_all(&invalid).unwrap();
    let valid_first = temp.path().join("First/Recodeing.app");
    std::fs::create_dir_all(valid_first.join("Contents")).unwrap();
    std::fs::write(valid_first.join("Contents/Info.plist"), "<plist/>").unwrap();
    let valid_second = temp.path().join("Second/Recodeing.app");
    std::fs::create_dir_all(valid_second.join("Contents")).unwrap();
    std::fs::write(valid_second.join("Contents/Info.plist"), "<plist/>").unwrap();

    assert_eq!(
        find_installed_macos_app_in(std::slice::from_ref(&invalid)),
        None
    );
    assert_eq!(
        find_installed_macos_app_in(&[invalid, valid_first.clone(), valid_second]),
        Some(valid_first)
    );
}

#[cfg(feature = "dashboard")]
#[test]
fn desktop_handoff_policy_only_triggers_without_overrides() {
    assert!(crate::dashboard::desktop_should_handoff_to_mac_app(
        true, false, false
    ));
    assert!(!crate::dashboard::desktop_should_handoff_to_mac_app(
        false, false, false
    ));
    assert!(!crate::dashboard::desktop_should_handoff_to_mac_app(
        true, true, false
    ));
    assert!(!crate::dashboard::desktop_should_handoff_to_mac_app(
        true, false, true
    ));
}

#[test]
fn read_plist_string_extracts_bundle_short_version() {
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>Recodeing</string>
  <key>CFBundleShortVersionString</key>
  <string>0.9.2</string>
  <key>EmptyKey</key>
  <string>   </string>
</dict>
</plist>"#;
    assert_eq!(
        install_info::read_plist_string(plist, "CFBundleShortVersionString").as_deref(),
        Some("0.9.2")
    );
    assert_eq!(install_info::read_plist_string(plist, "EmptyKey"), None);
    assert_eq!(install_info::read_plist_string(plist, "MissingKey"), None);
}

#[test]
fn format_install_lines_warns_only_on_version_mismatch() {
    let cli_path = Path::new("/Users/test/.local/bin/recode");
    let app_path = Path::new("/Users/test/Applications/Recodeing.app");

    let matched = format_install_lines("0.9.2", Some(cli_path), Some((app_path, Some("0.9.2"))));
    assert!(matched.iter().any(|l| l.contains("Recode CLI: v0.9.2")));
    assert!(matched.iter().any(|l| l.contains("Recodeing.app v0.9.2")));
    assert!(!matched.iter().any(|l| l.contains("Warning:")));

    let mismatched = format_install_lines("0.9.2", Some(cli_path), Some((app_path, Some("0.7.0"))));
    assert!(mismatched.iter().any(|l| l.contains("Warning:")));

    let unknown = format_install_lines("0.9.2", None, Some((app_path, None)));
    assert!(unknown.iter().any(|l| l.contains("version unknown")));
    assert!(
        !unknown
            .iter()
            .any(|l| l.contains("v0\n") || l.contains("Recodeing.app v0"))
    );
}

#[test]
fn dashboard_provider_and_model_resolution_precedence() {
    // CLI flags override saved settings and env.
    let (p, m) = resolve_dashboard_provider_and_model(
        Some(ProviderArg::Openai),
        Some("gpt-6-sol".into()),
        Some("env-model".into()),
        Some("anthropic"),
        Some("claude-opus-4-6"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::Openai);
    assert_eq!(m.as_deref(), Some("gpt-6-sol"));

    // RECODE_MODEL overrides saved model when CLI model is omitted.
    let (p, m) = resolve_dashboard_provider_and_model(
        None,
        None,
        Some("env-model".into()),
        Some("claude-agent"),
        Some("opus"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::ClaudeAgent);
    assert_eq!(m.as_deref(), Some("env-model"));

    // Saved provider & model apply when no CLI flags or env are given.
    let (p, m) = resolve_dashboard_provider_and_model(
        None,
        None,
        None,
        Some("claude-agent"),
        Some("opus"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::ClaudeAgent);
    assert_eq!(m.as_deref(), Some("opus"));

    // Explicit --provider ignores saved model from a different provider.
    let (p, m) = resolve_dashboard_provider_and_model(
        Some(ProviderArg::Openai),
        None,
        None,
        Some("claude-agent"),
        Some("opus"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::Openai);
    assert_eq!(m.as_deref(), Some("gpt-6-sol"));

    // Explicit --provider matching saved provider reuses saved model cleanly.
    let (p, m) = resolve_dashboard_provider_and_model(
        Some(ProviderArg::ClaudeAgent),
        None,
        None,
        Some("claude-agent"),
        Some("haiku"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::ClaudeAgent);
    assert_eq!(m.as_deref(), Some("haiku"));

    // Unsafe / invalid saved values (dash-prefixed or control chars) are ignored safely.
    let (p, m) = resolve_dashboard_provider_and_model(
        None,
        None,
        None,
        Some("unknown-provider"),
        Some("-bad-flag"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::Anthropic);
    assert_eq!(m.as_deref(), Some("claude-sonnet-5-6"));

    let (p, m) = resolve_dashboard_provider_and_model(
        None,
        None,
        None,
        Some("anthropic"),
        Some("bad\nmodel"),
        false,
        false,
    )
    .unwrap();
    assert_eq!(p, ProviderArg::Anthropic);
    assert_eq!(m.as_deref(), Some("claude-sonnet-5-6"));
}

#[test]
fn cli_accepts_top_status_and_worktrees_subcommands() {
    let top_once = Args::try_parse_from(["recode", "top", "--once"]).unwrap();
    assert!(matches!(top_once.command, Some(Command::Top(a)) if a.once));
    let bar = Args::try_parse_from(["recode", "status", "--bar"]).unwrap();
    assert!(matches!(bar.command, Some(Command::Status(a)) if a.bar && !a.json));
    assert!(matches!(
        Args::try_parse_from(["recode", "team", "status", "--json"])
            .unwrap()
            .command,
        Some(Command::Team(_))
    ));
    assert!(matches!(
        Args::try_parse_from(["recode", "proof", "--verify", "auto", "--dry-run"])
            .unwrap()
            .command,
        Some(Command::Proof(_))
    ));
    assert!(matches!(
        Args::try_parse_from(["recode", "bench", "--offline", "--markdown"])
            .unwrap()
            .command,
        Some(Command::Bench(_))
    ));

    assert!(Args::try_parse_from(["recode", "status", "--bar", "--json"]).is_err());

    let wt_list = Args::try_parse_from(["recode", "worktrees", "list", "--json"]).unwrap();
    assert!(matches!(wt_list.command, Some(Command::Worktrees { .. })));

    let wt_prune = Args::try_parse_from([
        "recode",
        "worktrees",
        "prune",
        "--days",
        "7",
        "--merged",
        "--dry-run",
    ])
    .unwrap();
    assert!(matches!(wt_prune.command, Some(Command::Worktrees { .. })));
}

#[test]
fn cli_accepts_harness_hygiene_flags_and_config_subcommand() {
    let flags = Args::try_parse_from([
        "recode",
        "--max-output-bytes",
        "6144",
        "--block-giant-dumps",
        "-x",
        "check",
    ])
    .unwrap();
    assert_eq!(flags.max_output_bytes, Some(6144));
    assert!(flags.block_giant_dumps);

    assert!(Args::try_parse_from(["recode", "--max-output-bytes", "100"]).is_err());

    for argv in [
        vec![
            "recode",
            "config",
            "init",
            "--remote",
            "git@github.com:u/c.git",
        ],
        vec!["recode", "config", "status", "--json"],
        vec!["recode", "config", "pull"],
        vec!["recode", "config", "push", "--dry-run", "-m", "sync"],
    ] {
        let parsed = Args::try_parse_from(argv).unwrap();
        assert!(matches!(parsed.command, Some(Command::Config { .. })));
    }
}

#[test]
fn cli_accepts_checklist_mcp_flags_and_mcp_serve_subcommand() {
    let flags =
        Args::try_parse_from(["recode", "--checklist", "QA_CHECKLIST.md", "--mcp"]).unwrap();
    assert_eq!(
        flags.checklist.as_deref(),
        Some(std::path::Path::new("QA_CHECKLIST.md"))
    );
    assert!(flags.mcp);

    let sock_flags =
        Args::try_parse_from(["recode", "--mcp-socket", "/tmp/recode-tui.sock"]).unwrap();
    assert_eq!(
        sock_flags.mcp_socket.as_deref(),
        Some(std::path::Path::new("/tmp/recode-tui.sock"))
    );

    let serve_headless = Args::try_parse_from([
        "recode",
        "mcp",
        "serve",
        "--checklist",
        "QA_CHECKLIST.md",
        "--width",
        "100",
        "--height",
        "32",
    ])
    .unwrap();
    assert!(matches!(serve_headless.command, Some(Command::Mcp { .. })));

    let serve_attach =
        Args::try_parse_from(["recode", "mcp", "serve", "--attach", "/tmp/recode-tui.sock"])
            .unwrap();
    assert!(matches!(serve_attach.command, Some(Command::Mcp { .. })));
}

#[test]
fn effort_flag_takes_a_level_and_refuses_anything_else() {
    let parsed = Args::try_parse_from(["recode", "-p", "hi", "--effort", "xhigh"]).unwrap();
    assert_eq!(parsed.effort, Some(recode_core::Effort::Xhigh));
    let unset = Args::try_parse_from(["recode", "-p", "hi"]).unwrap();
    assert_eq!(unset.effort, None);
    let wrong = Args::try_parse_from(["recode", "-p", "hi", "--effort", "turbo"]);
    assert!(wrong.is_err());
}

#[test]
fn on_refusal_takes_a_connection_or_connection_slash_model() {
    for good in ["deepseek", "deepseek/deepseek-reasoner"] {
        let parsed = Args::try_parse_from(["recode", "-p", "hi", "--on-refusal", good]).unwrap();
        assert_eq!(parsed.on_refusal.as_deref(), Some(good));
    }
    for wrong in ["nope", "deepseek/", " "] {
        let argv = ["recode", "-p", "hi", "--on-refusal", wrong];
        assert!(Args::try_parse_from(argv).is_err(), "{wrong:?} parsed");
    }
}

#[test]
fn until_takes_a_check_and_its_minutes_need_one() {
    let parsed = Args::try_parse_from([
        "recode",
        "-p",
        "fix it",
        "--until",
        "cargo test",
        "--until-minutes",
        "30",
    ])
    .unwrap();
    assert_eq!(parsed.until.as_deref(), Some("cargo test"));
    assert_eq!(parsed.until_minutes, Some(30));
    let unset = Args::try_parse_from(["recode", "-p", "hi"]).unwrap();
    assert_eq!(unset.until, None);
    for wrong in [
        vec!["recode", "-p", "hi", "--until", "  "],
        vec!["recode", "-p", "hi", "--until-minutes", "30"],
        vec![
            "recode",
            "-p",
            "hi",
            "--until",
            "true",
            "--until-minutes",
            "0",
        ],
        vec!["recode", "--worktree-task", "a", "--until", "true"],
    ] {
        assert!(Args::try_parse_from(&wrong).is_err(), "{wrong:?} parsed");
    }
}

/// What the dashboard starts for a Walk Away run whose agent is `recode`, read as `recode` reads it.
#[cfg(feature = "labs")]
#[test]
fn a_walk_away_run_starts_recode_with_arguments_that_it_takes() {
    for prompt in ["fix the tests", "- fix them\n- then stop", "--version"] {
        let (program, args) =
            recode_server::walkaway::agent_command("recode", "m", prompt, 2_500_000).unwrap();
        assert_eq!(program, "recode");
        let parsed = Args::try_parse_from(std::iter::once(program).chain(args));
        let args = parsed.unwrap_or_else(|error| panic!("{prompt:?}: {error}"));
        assert_eq!(args.prompt.as_deref(), Some(prompt));
        assert_eq!(args.model.as_deref(), Some("m"), "the chosen model");
        assert!(args.stream_json);
        assert!(args.full_auto && args.no_push);
        assert!(matches!(
            args.booth_network,
            Some(crate::flags::BoothNetworkArg::Deny)
        ));
        let limits = args.spend.limited(Settings::default()).limits;
        assert_eq!(limits.max_cost_micro_usd, Some(2_500_000));
    }
}
