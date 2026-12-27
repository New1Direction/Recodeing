use super::*;
use serde_json::json;

fn nothing_chosen() -> Permissions {
    resolve(false, None, None, UserChoice::default()).unwrap()
}

#[test]
fn someone_who_has_not_chosen_works_in_the_project_and_commands_run_in_the_booth() {
    let p = nothing_chosen();
    assert!(matches!(p.gate, GateArg::Workspace));
    assert_eq!(p.gate_from, Source::Default);
    assert!(matches!(p.booth, BoothArg::Required));
    assert_eq!(p.booth_from, Source::Default);
    assert_eq!(
        p.summary(),
        "permission mode: workspace (default); command sandbox: required (default)"
    );
}

#[test]
fn flags_win_over_the_users_settings_and_full_auto_keeps_its_meaning() {
    let user = UserChoice {
        gate: Some(GateMode::Ask),
        booth: Some(BoothMode::Required),
        network: None,
    };
    let p = resolve(false, Some(GateArg::Free), Some(BoothArg::Off), user).unwrap();
    assert!(matches!(p.gate, GateArg::Free));
    assert_eq!(p.gate_from, Source::Flag);
    assert!(matches!(p.booth, BoothArg::Off));
    assert_eq!(p.booth_from, Source::Flag);

    let p = resolve(true, None, None, user).unwrap();
    assert!(matches!(p.gate, GateArg::Free));
    assert!(matches!(p.booth, BoothArg::Required));
    assert_eq!(p.gate_from, Source::FullAuto);
    assert!(p.booth_unavailable_hint().is_none());
}

#[test]
fn the_booth_network_is_off_unless_a_flag_or_the_settings_say_otherwise() {
    let p = nothing_chosen();
    assert_eq!(p.network, BoothNetwork::Deny);
    assert_eq!(p.network_from, Source::Default);

    let user = UserChoice {
        network: Some(BoothNetwork::Allow),
        ..UserChoice::default()
    };
    let from_settings = resolve(false, None, None, user).unwrap();
    assert_eq!(from_settings.network, BoothNetwork::Allow);
    assert!(
        from_settings
            .summary()
            .ends_with("command sandbox: required (default), network allow (your settings)"),
        "{}",
        from_settings.summary()
    );

    let flag = from_settings
        .with_network_flag(Some(BoothNetworkArg::Loopback))
        .unwrap();
    assert_eq!(flag.network, BoothNetwork::Loopback);
    assert_eq!(flag.network_from, Source::Flag);

    let full_auto = resolve(true, None, None, user)
        .unwrap()
        .with_network_flag(Some(BoothNetworkArg::Allow))
        .unwrap();
    assert_eq!(full_auto.network, BoothNetwork::Allow);
}

#[test]
fn booth_writable_entries_are_absolute_folders_that_exist() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("cache")).unwrap();
    let p = nothing_chosen();
    let absolute = home.path().join("cache").display().to_string();
    let listing = |entries: &[&str]| BoothSettings {
        writable: entries.iter().map(|entry| (*entry).to_string()).collect(),
        ..BoothSettings::default()
    };

    let folders = p
        .booth_writable(&listing(&["~/cache", &absolute]), home.path())
        .unwrap();
    assert_eq!(
        folders,
        [home.path().join("cache"), home.path().join("cache")]
    );

    for bad in ["relative/cache", "~/missing", "~someone/cache"] {
        let error = p
            .booth_writable(&listing(&[bad]), home.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("booth_writable_invalid"), "{bad}: {error}");
        assert!(error.contains(bad), "{bad}: {error}");
    }

    let off = resolve(false, None, Some(BoothArg::Off), UserChoice::default()).unwrap();
    assert!(
        off.booth_writable(&listing(&["relative/cache"]), home.path())
            .unwrap()
            .is_empty(),
        "with the booth off the setting is not used, so it is not checked"
    );
}

#[test]
fn a_loopback_network_the_booth_cannot_enforce_stops_the_run() {
    let linux = BoothProbe {
        can_confine: true,
        can_loopback: false,
        detail: "landlock+seccomp".into(),
    };
    let mac = BoothProbe {
        can_confine: true,
        can_loopback: true,
        detail: "seatbelt".into(),
    };
    for booth in [BoothArg::Required, BoothArg::Auto] {
        let p = resolve(false, None, Some(booth), UserChoice::default())
            .unwrap()
            .with_network_flag(Some(BoothNetworkArg::Loopback))
            .unwrap();
        let error = p.network_check(&linux).unwrap_err().to_string();
        assert!(
            error.contains("cannot limit the network to loopback"),
            "{error}"
        );
        assert!(!error.contains("--booth off"), "{error}");
        assert!(p.network_check(&mac).is_ok());
    }
    let allow = nothing_chosen()
        .with_network_flag(Some(BoothNetworkArg::Allow))
        .unwrap();
    assert!(allow.network_check(&linux).is_ok());
    let off = resolve(
        false,
        None,
        Some(BoothArg::Off),
        UserChoice {
            network: Some(BoothNetwork::Loopback),
            ..UserChoice::default()
        },
    )
    .unwrap();
    assert!(
        off.network_check(&linux).is_ok(),
        "no booth, nothing to enforce"
    );
}

#[test]
fn the_screen_names_the_booth_network_only_when_it_is_open() {
    assert_eq!(nothing_chosen().shown_network(), None);

    let allow = nothing_chosen()
        .with_network_flag(Some(BoothNetworkArg::Allow))
        .unwrap();
    assert_eq!(allow.shown_network(), Some("allow"));

    let loopback = nothing_chosen()
        .with_network_flag(Some(BoothNetworkArg::Loopback))
        .unwrap();
    assert_eq!(loopback.shown_network(), Some("loopback"));

    // Settings may open the network while the booth is off; nothing is confined, so say nothing.
    let user = UserChoice {
        network: Some(BoothNetwork::Allow),
        ..UserChoice::default()
    };
    let off = resolve(false, None, Some(BoothArg::Off), user).unwrap();
    assert_eq!(off.shown_network(), None);
}

#[test]
fn booth_network_with_the_booth_off_is_refused() {
    let off = resolve(false, None, Some(BoothArg::Off), UserChoice::default()).unwrap();
    let error = off
        .with_network_flag(Some(BoothNetworkArg::Deny))
        .unwrap_err()
        .to_string();
    assert!(error.contains("the booth is off (flag)"), "{error}");
    assert!(off.with_network_flag(None).is_ok());
    assert!(
        !off.summary().contains("network"),
        "an unconfined run names no booth network: {}",
        off.summary()
    );
}

#[test]
fn the_users_own_settings_are_honoured() {
    let user = UserChoice {
        gate: Some(GateMode::Free),
        booth: Some(BoothMode::Off),
        network: None,
    };
    let p = resolve(false, None, None, user).unwrap();
    assert!(matches!(p.gate, GateArg::Free));
    assert_eq!(p.gate_from, Source::Settings);
    assert!(matches!(p.booth, BoothArg::Off));
    assert_eq!(p.booth_from, Source::Settings);
    assert_eq!(
        p.summary(),
        "permission mode: free (your settings); command sandbox: off (your settings)"
    );
    // A chosen mode is never treated as the default.
    assert!(p.cannot_ask_notice(false).is_none());
    assert!(p.unasked_watch(false, false).is_none());
}

#[test]
fn bypass_in_settings_is_refused_rather_than_removing_the_floor() {
    let user = UserChoice {
        gate: Some(GateMode::Bypass),
        booth: None,
        network: None,
    };
    let error = resolve(false, None, None, user).unwrap_err().to_string();
    assert!(error.contains("gate_mode_unsupported"), "{error}");
    assert!(error.contains("bypass"), "{error}");
    // A flag still decides without reading the setting.
    assert!(resolve(false, Some(GateArg::Ask), None, user).is_ok());
}

#[test]
fn a_run_that_cannot_ask_is_told_which_flag_lets_it_act() {
    // The default edits the project without asking, so there is nothing to warn about.
    let p = nothing_chosen();
    assert!(p.cannot_ask_notice(false).is_none());
    assert!(p.unasked_watch(false, false).is_some());
    assert!(p.unasked_watch(true, false).is_none());

    let explicit = resolve(false, Some(GateArg::Ask), None, UserChoice::default()).unwrap();
    assert!(explicit.cannot_ask_notice(false).is_none());
    assert!(explicit.unasked_watch(false, false).is_none());
    assert!(explicit.unasked_watch(false, true).is_some());
    assert!(explicit.unasked_watch(true, true).is_none());
}

#[test]
fn refusals_end_the_run_with_a_coded_error_naming_the_flags() {
    let watch = nothing_chosen().unasked_watch(false, false).unwrap();
    assert_eq!(watch.failure(), None);
    watch.observe(&ToolOutput::ok("fine"));
    watch.observe(&ToolOutput::error("other").with_data(json!({
        "_recode_gate_denial_v1": {"code": "guarded_file", "message": "no", "by": "x"}
    })));
    assert_eq!(
        watch.failure(),
        None,
        "only refusals for want of asking count"
    );
    watch.observe(&ToolOutput::error("refused").with_data(json!({
        "_recode_gate_denial_v1": {"code": "approval_unavailable", "message": "m", "by": "x"}
    })));
    let one = watch.failure().unwrap();
    assert!(
        one.starts_with("1 action needed approval, and this run cannot ask, so it did not run"),
        "{one}"
    );
    watch.observe_code(APPROVAL_UNAVAILABLE);
    let failure = watch.failure().unwrap();
    assert!(
        failure.starts_with("2 actions needed approval"),
        "{failure}"
    );
    assert!(failure.contains("(approval_unavailable)"), "{failure}");
    assert!(
        failure.contains("permission mode is workspace"),
        "{failure}"
    );
    assert!(failure.contains("--gate free"), "{failure}");
    assert!(!failure.contains("--gate workspace"), "{failure}");
}

#[test]
fn a_swarm_with_no_chosen_mode_edits_the_workspace() {
    // The default no longer asks before edits inside the project, so a swarm can work.
    assert!(nothing_chosen().require_choice_for("A swarm run").is_ok());
    let chosen = resolve(false, Some(GateArg::Ask), None, UserChoice::default()).unwrap();
    assert!(chosen.require_choice_for("A swarm run").is_ok());
}

#[test]
fn a_default_booth_that_cannot_start_says_what_failed_and_which_flag_runs_without_it() {
    let p = nothing_chosen();
    let broken = BoothProbe {
        can_confine: false,
        can_loopback: false,
        detail: "none: Landlock unavailable (Function not implemented), seccomp no".into(),
    };
    let notice = p.booth_notice(&broken, false).unwrap();
    assert!(notice.contains("Landlock unavailable"), "{notice}");
    assert!(notice.contains("--booth off"), "{notice}");
    let working = BoothProbe {
        can_confine: true,
        can_loopback: true,
        detail: "seatbelt".into(),
    };
    assert!(p.booth_notice(&working, false).is_none());
    assert!(p.booth_unavailable_hint().unwrap().contains("--booth off"));

    // A booth someone chose behaves as before: no hint to turn it off.
    let chosen = resolve(false, None, Some(BoothArg::Required), UserChoice::default()).unwrap();
    assert!(chosen.booth_notice(&broken, false).is_none());
    let notice = chosen.booth_notice(&broken, true).unwrap();
    assert!(notice.contains("Full Access"), "{notice}");
    assert!(chosen.booth_unavailable_hint().is_none());
}

#[test]
fn selected_mcp_servers_start_under_the_default_booth_but_not_a_required_one() {
    let p = nothing_chosen();
    assert!(p.mcp_check(false).unwrap().is_none());
    let notice = p.mcp_check(true).unwrap().unwrap();
    assert!(notice.contains("not confined"), "{notice}");

    let flag = resolve(false, None, Some(BoothArg::Required), UserChoice::default()).unwrap();
    assert!(flag.mcp_check(true).is_err());
    let settings = resolve(
        false,
        None,
        None,
        UserChoice {
            gate: None,
            booth: Some(BoothMode::Required),
            network: None,
        },
    )
    .unwrap();
    let error = settings.mcp_check(true).unwrap_err().to_string();
    assert!(error.contains("--booth off"), "{error}");
    let off = resolve(false, None, Some(BoothArg::Off), UserChoice::default()).unwrap();
    assert!(off.mcp_check(true).unwrap().is_none());
}

fn blocked(blocks: Blocks, base: &GateSettings, gate: GateArg) -> (bool, bool, bool) {
    let gate = blocks.add_to(base, gate);
    (
        gate.deny_secret_reads,
        gate.block_git_push,
        gate.block_giant_dumps,
    )
}

/// The dashboard asks for the stricter reads of `dev` in a mode that asks first.
#[test]
fn reads_of_credential_files_can_be_refused_in_every_mode() {
    let flag = Blocks {
        no_secret_reads: true,
        ..Blocks::default()
    };
    let base = GateSettings::default();
    for gate in [
        GateArg::Free,
        GateArg::Workspace,
        GateArg::Dev,
        GateArg::Ask,
    ] {
        assert!(flag.add_to(&base, gate).deny_secret_reads, "{gate:?}");
        assert_eq!(flag.add_to(&base, gate).mode, mode_of(gate));
    }
    assert!(
        !Blocks::default()
            .add_to(&base, GateArg::Ask)
            .deny_secret_reads
    );
    assert!(flag.any() && !Blocks::default().any());
    assert_eq!(flag.summary(), "; no-secret-reads");
}

#[test]
fn a_flag_adds_a_block_and_takes_none_away() {
    let strict = GateSettings {
        deny_secret_reads: true,
        block_git_push: true,
        block_giant_dumps: true,
        ..GateSettings::default()
    };
    let none = Blocks::default();
    assert_eq!(blocked(none, &strict, GateArg::Free), (true, true, true));
    let full_auto = Blocks {
        full_auto: true,
        ..none
    };
    let open = GateSettings {
        deny_secret_reads: false,
        block_git_push: false,
        block_giant_dumps: false,
        ..GateSettings::default()
    };
    assert_eq!(blocked(none, &open, GateArg::Free), (false, false, false));
    assert_eq!(blocked(none, &open, GateArg::Dev), (true, false, false));
    assert_eq!(
        blocked(full_auto, &open, GateArg::Free),
        (true, true, false)
    );
}
