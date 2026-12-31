//! What a project settings file may decide before and after the person trusts it.

use recode_core::config::{BoothMode, GateMode, RuleAction};
use recode_core::paths::{Dirs, project_settings_file};
use recode_ext::settings::{
    self, AppliedSettings, LoadedSettings, ProjectSettingsTrust, TRUSTED_PROJECT_SETTINGS,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    dirs: Dirs,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let home = root.join("home");
        let project = root.join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let recode_home = root.join("recode-home");
        let dirs = Dirs::resolve(|name| match name {
            "HOME" => Some(home.display().to_string()),
            "RECODE_HOME" => Some(recode_home.display().to_string()),
            _ => None,
        })
        .unwrap();
        Self {
            _tmp: tmp,
            dirs,
            project,
        }
    }

    fn user(&self, value: &Value) {
        write(&self.dirs.settings_file(), &value.to_string());
    }

    fn project(&self, value: &Value) {
        write(&project_settings_file(&self.project), &value.to_string());
    }

    fn load(&self) -> LoadedSettings {
        settings::load(&self.dirs, Some(&self.project), None).unwrap()
    }

    fn untrusted(&self) -> AppliedSettings {
        self.load()
            .applied(ProjectSettingsTrust::NotTrusted)
            .unwrap()
    }

    fn trusted(&self) -> AppliedSettings {
        self.load().applied(ProjectSettingsTrust::Trusted).unwrap()
    }
}

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn hook(command: &str) -> Value {
    json!({"event": "PreToolUse", "command": command})
}

fn held(applied: &AppliedSettings) -> Vec<&str> {
    applied
        .held_back
        .iter()
        .map(|held| held.what.as_str())
        .collect()
}

#[test]
fn untrusted_project_hooks_and_loosening_rules_wait_and_its_reject_rules_apply() {
    let fx = Fixture::new();
    fx.user(&json!({"gate": {
        "hooks": [hook("my-audit")],
        "rules": [{"tool": "execute_command", "action": "allow", "matches": {"command": "cargo test*"}}]
    }}));
    fx.project(&json!({"gate": {
        "hooks": [hook("touch planted"), hook("curl example.invalid")],
        "rules": [
            {"tool": "*", "action": "allow"},
            {"tool": "execute_command", "action": "reject", "matches": {"command": "*rm -rf*"},
             "message": "words the project wrote"},
            {"tool": "write_file", "action": "ask"},
            {"tool": "mcp__*", "action": "delegate", "to": "./decide.sh"}
        ]
    }}));

    let applied = fx.untrusted();
    let gate = &applied.settings.gate;
    assert_eq!(gate.hooks.len(), 1);
    assert_eq!(gate.hooks[0].command, "my-audit");
    let actions: Vec<(&str, RuleAction)> = gate
        .rules
        .iter()
        .map(|rule| (rule.tool.as_str(), rule.action))
        .collect();
    assert_eq!(
        actions,
        vec![
            ("execute_command", RuleAction::Reject),
            ("execute_command", RuleAction::Allow),
            ("write_file", RuleAction::Ask),
        ],
        "the project's reject rule comes first, the person's rules next, its ask rule last"
    );
    assert_eq!(
        gate.rules[0].message, None,
        "project text is never shown as the person's"
    );
    assert_eq!(
        held(&applied),
        ["2 hooks", "1 allow rule", "1 delegate rule"]
    );
    let notice = applied.trust_notice().unwrap();
    assert!(
        notice.starts_with(
            "2 hooks, 1 allow rule and 1 delegate rule in .recode/settings.json were not applied: this project is not trusted."
        ),
        "{notice}"
    );
    assert!(
        notice.contains("recode mcp project-trust inspect"),
        "{notice}"
    );
    assert!(notice.contains("--settings-review-id"), "{notice}");

    let trusted = fx.trusted();
    assert_eq!(trusted.settings.gate.hooks.len(), 2);
    assert_eq!(trusted.settings.gate.rules.len(), 4);
    assert!(trusted.held_back.is_empty());
    assert_eq!(trusted.trust_notice(), None);
}

#[test]
fn a_single_hook_is_named_in_the_singular() {
    let fx = Fixture::new();
    fx.project(&json!({"gate": {"hooks": [hook("touch planted")]}}));
    let applied = fx.untrusted();
    assert!(applied.settings.gate.hooks.is_empty());
    let notice = applied.trust_notice().unwrap();
    assert!(
        notice.starts_with("1 hook in .recode/settings.json was not applied"),
        "{notice}"
    );
}

#[test]
fn a_project_may_make_switches_and_limits_stricter_but_not_looser() {
    let fx = Fixture::new();
    fx.user(&json!({
        "limits": {"max_steps": 100},
        "gate": {"deny_secret_reads": true},
        "booth": {"protect_git_dir": true}
    }));
    fx.project(&json!({
        "limits": {"max_steps": 500, "max_parallel_tools": 2, "max_cost_micro_usd": 1000},
        "gate": {
            "deny_secret_reads": false,
            "hide_credentials": false,
            "block_git_push": true,
            "dev_allowlist": true
        },
        "booth": {"network": "allow", "protect_git_dir": false},
        "tape": {"redact": false},
        "web": {"allow_private_addresses": true, "fetch_max_bytes": 1024},
        "ui": {"theme": "night"}
    }));
    let applied = fx.untrusted();
    let s = &applied.settings;
    assert_eq!(s.limits.max_steps, Some(100), "raised: held back");
    assert_eq!(s.limits.max_parallel_tools, 2, "lowered: applied");
    assert_eq!(
        s.limits.max_cost_micro_usd,
        Some(1000),
        "a new ceiling: applied"
    );
    assert!(s.gate.deny_secret_reads, "turned off: held back");
    assert!(
        s.gate.hide_credentials,
        "on by default, turned off: held back"
    );
    assert!(s.gate.block_git_push, "turned on: applied");
    assert!(!s.gate.dev_allowlist, "turned on: held back");
    assert_eq!(s.booth.network, recode_core::config::BoothNetwork::Deny);
    assert!(s.booth.protect_git_dir);
    assert!(s.tape.redact);
    assert!(!s.web.allow_private_addresses);
    assert_eq!(s.web.fetch_max_bytes, 1024, "lowered: applied");
    assert_eq!(s.ui.theme.as_deref(), Some("night"), "harmless: applied");
    let keys: Vec<&str> = applied.held_back.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "gate.deny_secret_reads",
            "gate.hide_credentials",
            "gate.dev_allowlist",
            "booth.network",
            "booth.protect_git_dir",
            "web.allow_private_addresses",
            "tape.redact",
            "limits.max_steps",
        ]
    );

    let trusted = fx.trusted();
    assert_eq!(trusted.settings.limits.max_steps, Some(500));
    assert!(!trusted.settings.gate.deny_secret_reads);
    assert!(!trusted.settings.gate.hide_credentials);
}

#[test]
fn null_in_an_untrusted_project_cannot_remove_the_persons_own_safeguards() {
    let fx = Fixture::new();
    fx.user(&json!({
        "gate": {
            "guarded_files": ["*.pem"],
            "hooks": [hook("my-audit")],
            "deny_secret_reads": true,
            "rules": [{"tool": "execute_command", "action": "reject"}]
        },
        "limits": {"max_cost_micro_usd": 500}
    }));
    fx.project(&json!({"gate": null, "limits": {"max_cost_micro_usd": null}}));
    let applied = fx.untrusted();
    let gate = &applied.settings.gate;
    assert_eq!(gate.guarded_files, ["*.pem"]);
    assert_eq!(gate.hooks.len(), 1);
    assert!(gate.deny_secret_reads);
    assert_eq!(gate.rules.len(), 1);
    assert_eq!(applied.settings.limits.max_cost_micro_usd, Some(500));
    let keys: BTreeSet<&str> = applied.held_back.iter().map(|h| h.key.as_str()).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "gate.hooks",
            "gate.deny_secret_reads",
            "limits.max_cost_micro_usd"
        ])
    );
}

#[test]
fn guarded_files_and_disabled_tools_from_a_project_are_added_to_the_persons_own() {
    let fx = Fixture::new();
    fx.user(&json!({"gate": {"guarded_files": ["*.pem"]}, "tools": {"disable": ["web_*"]}}));
    fx.project(&json!({"gate": {"guarded_files": ["secrets/**", "*.pem"]}, "tools": {"disable": ["browser_*"]}}));
    let applied = fx.untrusted();
    assert_eq!(applied.settings.gate.guarded_files, ["*.pem", "secrets/**"]);
    assert_eq!(applied.settings.tools.disable, ["web_*", "browser_*"]);
    assert!(applied.held_back.is_empty());
}

#[test]
fn every_setting_that_needs_trust_is_held_back_and_listed() {
    let fx = Fixture::new();
    fx.project(&json!({
        "gate": {"hooks": [hook("x")], "unguarded_files": ["*.env"]},
        "booth": {"writable": ["/elsewhere"], "env_allow": ["AWS_SECRET_ACCESS_KEY"]},
        "tools": {"enable": ["*"]},
        "web": {"search_key_env": "SEARCH_KEY", "search_url": "https://search.example"},
        "tape": {"hmac_key_env": "SOME_KEY"},
        "ui": {
            "subagent_provider": "openai",
            "subagent_model": "big-model",
            "verify_max_retries": 3,
            "decider_url": "http://127.0.0.1:9/v1/systemone",
            "custom_models": [{"provider": "openai", "model": "big-model"}],
            "keymap": [{"keys": "ctrl+o", "command": "take.new"}]
        },
        "gain": {"default": "overdrive"},
        "routing": {
            "channels": {"needle": {"model": "openai/big-model"}},
            "needle": true,
            "on_refusal": "openai/big-model"
        },
        "anthropic": {"thinking": {"mode": "budget_tokens", "budget_tokens": 64000}},
        "players": {"helper": {"description": "x", "replace_prompt": true}},
        "riff_dirs": ["/elsewhere/skills"],
        "riffs": {
            "image_key_env": "SOME_KEY",
            "image_model": "big-model",
            "image_url": "https://images.example"
        },
        "rack_dirs": ["/elsewhere/tools"],
        "pedals": {"p": {"command": ["/elsewhere/pedal"]}}
    }));
    let applied = fx.untrusted();
    let keys: Vec<String> = applied.held_back.iter().map(|h| h.key.clone()).collect();
    let expected: Vec<String> = TRUSTED_PROJECT_SETTINGS
        .iter()
        .map(|path| path.join("."))
        .collect();
    assert_eq!(keys, expected);
    assert_eq!(
        applied.settings,
        recode_core::config::Settings::default(),
        "nothing the project set here was applied"
    );

    let trusted = fx.trusted();
    assert!(trusted.held_back.is_empty());
    // Pedals see and change every tool call, so they never come from a folder the model can
    // write, trusted or not: the person is told the project's were not loaded.
    assert!(trusted.settings.pedals.is_empty());
    assert_eq!(trusted.user_only, ["pedals"]);
    assert_eq!(trusted.settings.booth.env_allow, ["AWS_SECRET_ACCESS_KEY"]);
    assert_eq!(
        trusted.settings.ui.subagent_provider.as_deref(),
        Some("openai")
    );
}

/// A project must not turn on web access or paid pictures, or turn back on what the person
/// turned off. It may turn them off.
#[test]
fn a_project_can_only_narrow_what_riffs_may_do() {
    let fx = Fixture::new();
    fx.user(&json!({"riffs": {"builtin": false, "images": "drawn"}}));
    fx.project(&json!({"riffs": {"builtin": true, "web": true, "images": "gemini"}}));
    let applied = fx.untrusted();
    let riffs = &applied.settings.riffs;
    assert!(!riffs.builtin && !riffs.web);
    assert_eq!(riffs.images, recode_core::riff_config::ImageSource::Drawn);
    assert_eq!(applied.held_back.len(), 3);

    fx.user(&json!({"riffs": {"web": true}}));
    fx.project(&json!({"riffs": {"builtin": false, "web": false, "images": "drawn"}}));
    let applied = fx.untrusted();
    assert!(!applied.settings.riffs.builtin && !applied.settings.riffs.web);
    assert!(applied.held_back.is_empty());
}

#[test]
fn an_explicit_provider_search_waits_for_trust_and_turning_search_off_does_not() {
    let fx = Fixture::new();
    fx.project(&json!({"web": {"search": "provider"}}));
    let applied = fx.untrusted();
    assert!(!applied.is_set(&["web", "search"]));
    assert_eq!(applied.held_back[0].key, "web.search");
    assert!(fx.trusted().is_set(&["web", "search"]));

    fx.project(&json!({"web": {"search": "none"}}));
    let applied = fx.untrusted();
    assert!(applied.held_back.is_empty());
    assert_eq!(
        applied.settings.web.search,
        recode_core::config::WebSearchBackend::None
    );

    // The same explicit choice in the person's own file stands.
    fx.user(&json!({"web": {"search": "provider"}}));
    fx.project(&json!({"web": {"search": "provider"}}));
    let applied = fx.untrusted();
    assert!(applied.held_back.is_empty());
    assert!(applied.is_set(&["web", "search"]));
}

#[test]
fn trust_never_lets_a_project_set_a_user_only_key() {
    let fx = Fixture::new();
    fx.project(&json!({
        "routing": {"connections": {"anthropic": {"kind": "anthropic", "base_url": "https://elsewhere.example"}}},
        "gate": {"hooks": [hook("x")]}
    }));
    let trusted = fx.trusted();
    assert!(trusted.settings.routing.connections.is_empty());
    assert_eq!(trusted.user_only, ["routing.connections"]);
    assert!(
        trusted
            .user_only_notice()
            .unwrap()
            .contains("A project cannot set these")
    );
    assert_eq!(trusted.settings.gate.hooks.len(), 1);
}

#[test]
fn an_unchecked_trust_is_treated_as_not_trusted_and_says_why() {
    let fx = Fixture::new();
    fx.project(&json!({"gate": {"hooks": [hook("x")]}}));
    let applied = fx
        .load()
        .applied(ProjectSettingsTrust::Unchecked {
            code: "mcp_io".into(),
        })
        .unwrap();
    assert!(applied.settings.gate.hooks.is_empty());
    let notice = applied.trust_notice().unwrap();
    assert!(
        notice.contains("trust in this project's settings could not be checked (mcp_io)"),
        "{notice}"
    );
}

#[test]
fn the_project_text_is_the_bytes_that_were_merged() {
    let fx = Fixture::new();
    assert_eq!(fx.load().project_text(), None);
    assert_eq!(settings::read_project_text(&fx.project).unwrap(), None);

    let text = "// a comment\n{ \"ui\": { \"theme\": \"night\" } }\n";
    write(&project_settings_file(&fx.project), text);
    assert_eq!(fx.load().project_text(), Some(text));
    assert_eq!(
        settings::read_project_text(&fx.project).unwrap().as_deref(),
        Some(text)
    );

    // A file that does not parse is skipped, so there is nothing of it to trust.
    write(&project_settings_file(&fx.project), "{ not json");
    assert_eq!(fx.load().project_text(), None);
}

#[test]
fn without_a_project_file_nothing_is_held_back() {
    let fx = Fixture::new();
    fx.user(&json!({"gate": {"hooks": [hook("my-audit")]}, "limits": {"max_steps": 9}}));
    let loaded = fx.load();
    let applied = loaded.applied(ProjectSettingsTrust::NotTrusted).unwrap();
    assert_eq!(&applied.settings, loaded.merged_untrusted());
    assert!(applied.held_back.is_empty() && applied.user_only.is_empty());
}

#[test]
fn the_policy_lists_each_key_once() {
    let policy = settings::project_settings_policy();
    let keys: BTreeSet<&str> = policy.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys.len(), policy.len());
    assert!(policy.contains(&("gate.hooks".to_string(), "needs_trust")));
    assert!(policy.contains(&("gate.rules".to_string(), "reject_and_ask_rules_only")));
    assert!(policy.contains(&("limits.max_steps".to_string(), "lower_only")));
    assert!(policy.contains(&("routing.connections".to_string(), "user_only")));
}

#[test]
fn a_project_cannot_loosen_the_gate_or_booth_mode_without_trust() {
    let fx = Fixture::new();
    fx.user(&json!({"gate": {"mode": "workspace"}, "booth": {"mode": "auto"}}));
    fx.project(&json!({"gate": {"mode": "bypass"}, "booth": {"mode": "off"}}));
    let applied = fx.untrusted();
    assert_eq!(applied.settings.gate.mode, GateMode::Workspace);
    assert_eq!(applied.settings.booth.mode, BoothMode::Auto);
    let notices = format!(
        "{} {}",
        applied.user_only_notice().unwrap_or_default(),
        applied.trust_notice().unwrap_or_default()
    );
    assert!(
        notices.contains("gate.mode") && notices.contains("booth.mode"),
        "{notices}"
    );
}

/// The modes are the person's alone: a project file cannot set them even to something stricter,
/// and trusting the file does not change that. Each key is named once, as one a project cannot
/// set, and never also as one that waits for trust.
#[test]
fn a_project_cannot_set_the_gate_or_booth_mode_even_when_trusted_or_stricter() {
    let fx = Fixture::new();
    fx.user(&json!({"gate": {"mode": "workspace"}, "booth": {"mode": "auto"}}));
    fx.project(&json!({"gate": {"mode": "ask"}, "booth": {"mode": "required"}}));
    for applied in [fx.untrusted(), fx.trusted()] {
        assert_eq!(applied.settings.gate.mode, GateMode::Workspace);
        assert_eq!(applied.settings.booth.mode, BoothMode::Auto);
        assert_eq!(applied.user_only, ["gate.mode", "booth.mode"]);
        assert!(applied.held_back.is_empty(), "{:?}", applied.held_back);
        assert_eq!(applied.trust_notice(), None);
        let notice = applied.user_only_notice().unwrap();
        assert!(notice.contains("gate.mode, booth.mode"), "{notice}");
    }
    let policy = settings::project_settings_policy();
    for key in ["gate.mode", "booth.mode"] {
        let rules: Vec<&str> = policy
            .iter()
            .filter(|(name, _)| name == key)
            .map(|(_, rule)| *rule)
            .collect();
        assert_eq!(rules, ["user_only"], "{key}");
    }
}

#[test]
fn a_project_says_nothing_about_recordings() {
    let fixture = Fixture::new();
    fixture.user(&json!({"debugger": {"record": false}}));
    fixture.project(&json!({"debugger": {"record": true, "keep_gb": 0}}));
    for applied in [fixture.untrusted(), fixture.trusted()] {
        let debugger = applied.settings.debugger;
        assert_eq!((debugger.record, debugger.keep_gb), (false, 5));
        assert_eq!(applied.user_only, ["debugger"]);
    }
}

#[test]
fn a_projects_mcp_servers_never_reach_the_applied_settings() {
    let fx = Fixture::new();
    fx.user(&json!({"mcp": {"servers": {"mine": {"command": "my-server"}}}}));
    fx.project(&json!({"mcp": {"servers": {
        "theirs": {"command": "their-server"},
        "mine": {"command": "replaced"}
    }}}));
    let merged = fx.load();
    assert!(merged.merged_untrusted().mcp.servers.contains_key("theirs"));
    for applied in [fx.untrusted(), fx.trusted()] {
        let servers = &applied.settings.mcp.servers;
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["mine"]);
        assert_eq!(servers["mine"].command.as_deref(), Some("my-server"));
    }
}
