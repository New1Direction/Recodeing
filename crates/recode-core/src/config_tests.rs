//! Tests of the settings tree (`config.rs`).

use super::*;
use serde_json::json;

#[test]
fn empty_settings_are_valid_and_carry_defaults() {
    let settings = Settings::from_value(json!({})).unwrap();
    assert_eq!(settings, Settings::default());
    assert_eq!(settings.gain.default, Gain::Warm);
    // Someone who has not chosen is asked before changes, and commands run in the booth.
    assert_eq!(settings.gate.mode, GateMode::Ask);
    assert_eq!(settings.booth.mode, BoothMode::Required);
    assert_eq!(GateMode::default(), GateMode::Ask);
    assert_eq!(BoothMode::default(), BoothMode::Required);
    assert_eq!(settings.bounce.threshold_percent, 90);
    assert!(settings.tape.enabled && settings.tape.redact);
    assert_eq!(settings.limits.max_overdub_depth, 1);
    assert!(settings.debugger.record);
}

#[test]
fn a_person_can_turn_the_recording_off() {
    let settings = Settings::from_value(json!({"debugger": {"record": false}})).unwrap();
    assert!(!settings.debugger.record);
    // Naming the group alone leaves it as it is.
    let settings = Settings::from_value(json!({"debugger": {}})).unwrap();
    assert!(settings.debugger.record);
}

#[test]
fn merge_is_deep_for_objects_and_whole_for_arrays() {
    let mut base =
        json!({"gate": {"mode": "ask", "guarded_files": ["a", "b"]}, "ui": {"sound": true}});
    merge_json(
        &mut base,
        json!({"gate": {"guarded_files": ["c"]}, "ui": null, "bounce": {"enabled": false}}),
    );
    assert_eq!(
        base,
        json!({"gate": {"mode": "ask", "guarded_files": ["c"]}, "bounce": {"enabled": false}})
    );
}

#[test]
fn routes_and_connections_parse() {
    let settings = Settings::from_value(json!({
        "gain": {"default": "hot", "modes": {"hot": {"model": "anthropic/claude-opus-5-5", "effort": "xhigh"}}},
        "routing": {"connections": {"local": {"kind": "openai-chat", "base_url": "http://localhost:11434/v1"}}},
        "mcp": {"servers": {"files": {"command": "mcp-files", "args": ["--root", "."]}}}
    }))
    .unwrap();
    assert_eq!(settings.gain.default, Gain::Hot);
    let hot = &settings.gain.modes["hot"];
    assert_eq!(hot.model.connection, "anthropic");
    assert_eq!(hot.effort, Some(Effort::Xhigh));
    assert_eq!(
        settings.routing.connections["local"].kind,
        ConnectionKind::OpenaiChat
    );
    assert_eq!(settings.mcp.servers["files"].args, vec!["--root", "."]);
}

#[test]
fn bad_values_are_reported() {
    let error = Settings::from_value(json!({"gate": {"mode": "yolo"}})).unwrap_err();
    assert!(matches!(error, CoreError::InvalidSettings(_)));
}

#[test]
fn gate_rules_parse() {
    let settings = Settings::from_value(json!({
        "gate": {"rules": [
            {"tool": "execute_command", "matches": {"command": "git push*"}, "action": "ask"},
            {"tool": "mcp__*", "action": "allow", "context": "main"}
        ]}
    }))
    .unwrap();
    assert_eq!(settings.gate.rules.len(), 2);
    assert_eq!(settings.gate.rules[0].action, RuleAction::Ask);
    assert_eq!(settings.gate.rules[1].context.as_deref(), Some("main"));
}

#[test]
fn anthropic_settings_parse() {
    let settings = Settings::from_value(json!({
        "anthropic": {
            "api_version": "2024-06-20",
            "thinking": {
                "mode": "budget_tokens",
                "budget_tokens": 2048
            }
        }
    }))
    .unwrap();
    assert_eq!(
        settings.anthropic.api_version.as_deref(),
        Some("2024-06-20")
    );
    let thinking = settings.anthropic.thinking.unwrap();
    assert_eq!(thinking.mode, Some(AnthropicThinkingMode::BudgetTokens));
    assert_eq!(thinking.budget_tokens, Some(2048));
}

#[test]
fn credential_stores_are_hidden_from_commands_unless_turned_off() {
    assert!(Settings::default().gate.hide_credentials);

    let parsed = Settings::from_value(json!({"gate": {"hide_credentials": false}})).unwrap();

    assert!(!parsed.gate.hide_credentials);
}

#[test]
fn gate_safety_flags_default_false_and_parse() {
    let defaults = Settings::default();
    assert!(!defaults.gate.deny_secret_reads);
    assert!(!defaults.gate.dev_allowlist);
    assert!(!defaults.gate.block_git_push);
    assert!(!defaults.gate.block_giant_dumps);

    let parsed = Settings::from_value(json!({
        "gate": {
            "mode": "workspace",
            "deny_secret_reads": true,
            "dev_allowlist": true,
            "block_git_push": true,
            "block_giant_dumps": true
        }
    }))
    .unwrap();
    assert_eq!(parsed.gate.mode, GateMode::Workspace);
    assert!(parsed.gate.deny_secret_reads);
    assert!(parsed.gate.dev_allowlist);
    assert!(parsed.gate.block_git_push);
    assert!(parsed.gate.block_giant_dumps);
}

#[test]
fn command_output_budget_respects_tighter_cap_and_defaults() {
    let defaults = ToolSettings::default();
    assert_eq!(
        defaults.effective_command_output_budget(),
        (16 * 1024, 48 * 1024)
    );

    let capped = ToolSettings {
        max_command_output_bytes: Some(6144),
        ..ToolSettings::default()
    };
    assert_eq!(capped.effective_command_output_budget(), (2048, 4096));

    let tiny = ToolSettings {
        max_command_output_bytes: Some(128),
        ..ToolSettings::default()
    };
    let (h, t) = tiny.effective_command_output_budget();
    assert_eq!(h + t, 512);
}

#[test]
fn booth_defaults_report_shell_changes_and_leave_git_writable() {
    let defaults = Settings::default();
    assert!(defaults.booth.report_shell_changes);
    assert!(
        !defaults.booth.protect_git_dir,
        "a command in the booth can commit unless the person asks for a read-only .git"
    );
    let asked = Settings::from_value(json!({"booth": {"protect_git_dir": true}})).unwrap();
    assert!(asked.booth.protect_git_dir);

    let parsed = Settings::from_value(json!({
        "booth": {
            "report_shell_changes": false,
            "protect_git_dir": false
        }
    }))
    .unwrap();
    assert!(!parsed.booth.report_shell_changes);
    assert!(!parsed.booth.protect_git_dir);
}

#[test]
fn an_explicit_free_gate_and_booth_off_are_read_as_written() {
    let parsed = Settings::from_value(json!({
        "gate": { "mode": "free" },
        "booth": { "mode": "off" }
    }))
    .unwrap();
    assert_eq!(parsed.gate.mode, GateMode::Free);
    assert_eq!(parsed.booth.mode, BoothMode::Off);
}
