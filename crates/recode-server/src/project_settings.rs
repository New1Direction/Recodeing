//! The project settings the dashboard acts on and shows, with the person's trust in the
//! project's `.recode/settings.json` checked the way the command line checks it
//! (`recode_mcp::trust`).
//!
//! The gate editor saves hooks and rules into that file on the person's request. They wrote
//! those, so the save records trust for the new contents, unless the file also holds other
//! settings that wait for trust: those the person did not see in the editor, so the save does
//! not vouch for them.
//!
//! # Limits
//!
//! Recording trust after a save reads the file back once. A program running as the same user
//! that rewrites the file between the save and that read is caught only for the hooks and rules
//! (they must match what was saved); such a program can also write the trust file directly.

use recode_core::Coded;
use recode_core::config::{GateRule, Hook};
use recode_core::paths::Dirs;
use recode_ext::settings::{self, AppliedSettings, HeldBack, LoadedSettings, SettingsSource};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

/// Load settings for `project` and apply the person's trust in its settings file. `None` when
/// settings do not load; the caller treats that as no settings, as before.
pub(crate) fn load_applied(
    dirs: &Dirs,
    project: &Path,
) -> Option<(LoadedSettings, AppliedSettings)> {
    let loaded = settings::load(dirs, Some(project), None).ok()?;
    let applied = recode_mcp::trust::applied_settings(dirs, project, &loaded).ok()?;
    Some((loaded, applied))
}

/// The settings to act on for `project`, or `None` when settings do not load.
pub(crate) fn applied(dirs: Option<&Dirs>, project: &Path) -> Option<AppliedSettings> {
    load_applied(dirs?, project).map(|(_, applied)| applied)
}

/// Settings trust as the dashboard reports it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct TrustReport {
    /// `no_file`, `trusted`, `not_trusted`, `unchecked` or `unknown`.
    pub(crate) state: &'static str,
    /// What the project file set that is not applied until it is trusted.
    pub(crate) held_back: Vec<HeldBack>,
    /// One sentence for the person, or `None`.
    pub(crate) notice: Option<String>,
}

impl TrustReport {
    fn unknown() -> Self {
        Self {
            state: "unknown",
            held_back: Vec::new(),
            notice: Some(
                "Settings could not be loaded, so trust in this project's settings file was not checked."
                    .into(),
            ),
        }
    }

    pub(crate) fn of(loaded: &LoadedSettings, applied: &AppliedSettings) -> Self {
        let state = match (&applied.trust, loaded.project_text()) {
            (_, None) => "no_file",
            (settings::ProjectSettingsTrust::Trusted, _) => "trusted",
            (settings::ProjectSettingsTrust::NotTrusted, _) => "not_trusted",
            (settings::ProjectSettingsTrust::Unchecked { .. }, _) => "unchecked",
        };
        Self {
            state,
            held_back: applied.held_back.clone(),
            notice: applied.trust_notice(),
        }
    }

    pub(crate) fn json(&self) -> Value {
        json!({
            "state": self.state,
            "held_back": self.held_back,
            "notice": self.notice,
        })
    }
}

/// The trust report for `project`'s settings file as it is now.
pub(crate) fn report(dirs: Option<&Dirs>, project: &Path) -> TrustReport {
    match dirs.and_then(|dirs| load_applied(dirs, project)) {
        Some((loaded, applied)) => TrustReport::of(&loaded, &applied),
        None => TrustReport::unknown(),
    }
}

const EDITOR_KEYS: [&str; 2] = ["gate.hooks", "gate.rules"];

/// After the gate editor saved `hooks` and `rules` into `project`'s settings file, record the
/// person's trust in the file as it now is, when that is all it holds that needs trust.
/// Returns the report to show either way.
pub(crate) fn record_author_trust(
    dirs: Option<&Dirs>,
    project: &Path,
    hooks: &[Hook],
    rules: &[GateRule],
) -> TrustReport {
    let Some(dirs) = dirs else {
        return TrustReport::unknown();
    };
    let Some((loaded, applied)) = load_applied(dirs, project) else {
        return TrustReport::unknown();
    };
    let mut report = TrustReport::of(&loaded, &applied);
    if report.state == "trusted" || report.state == "no_file" {
        return report;
    }
    let others: Vec<&HeldBack> = applied
        .held_back
        .iter()
        .filter(|held| !EDITOR_KEYS.contains(&held.key.as_str()))
        .collect();
    if !others.is_empty() {
        let names: Vec<&str> = others.iter().map(|held| held.what.as_str()).collect();
        report.notice = Some(format!(
            "Saved. Trust was not recorded: .recode/settings.json also sets {}, which the editor does not show. Read the file, then trust it with `recode mcp project-trust inspect` and `grant`.",
            names.join(", ")
        ));
        return report;
    }
    if !saved_exactly(&loaded, hooks, rules) {
        report.notice = Some(
            "Saved, but the file changed again before trust could be recorded. Open the editor again."
                .into(),
        );
        return report;
    }
    let granted = match (loaded.project_text(), project.canonicalize()) {
        (Some(text), Ok(canonical)) => recode_mcp::ProjectTrust::new(dirs.mcp_project_trust_file())
            .grant_settings(&canonical, text.as_bytes())
            .map_err(|error| error.code()),
        (None, _) => Err("settings_unreadable"),
        (_, Err(_)) => Err("project_unresolved"),
    };
    if let Err(code) = granted {
        report.notice = Some(format!(
            "Saved, but trust could not be recorded ({code}). The saved hooks and allow rules are not applied until the file is trusted."
        ));
        return report;
    }
    match load_applied(dirs, project) {
        Some((loaded, applied)) => TrustReport::of(&loaded, &applied),
        None => TrustReport::unknown(),
    }
}

/// Whether the project layer holds exactly the hooks and rules the editor saved.
fn saved_exactly(loaded: &LoadedSettings, hooks: &[Hook], rules: &[GateRule]) -> bool {
    let project = loaded
        .layers
        .iter()
        .find(|layer| layer.source == SettingsSource::Project)
        .map(|layer| &layer.value);
    let gate = project.and_then(|value| value.get("gate"));
    gate.and_then(|gate| gate.get("hooks")) == Some(&json!(hooks))
        && gate.and_then(|gate| gate.get("rules")) == Some(&json!(rules))
}

#[cfg(all(test, unix))]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use recode_mcp::ProjectTrust;
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    struct Bench {
        _temp: tempfile::TempDir,
        project: PathBuf,
        dirs: recode_core::paths::Dirs,
        base: String,
        token: String,
    }

    impl Bench {
        async fn start(project_settings: Option<Value>) -> Self {
            let temp = tempfile::tempdir().unwrap();
            std::fs::create_dir(temp.path().join("project")).unwrap();
            let project = temp.path().join("project").canonicalize().unwrap();
            if let Some(value) = project_settings {
                std::fs::create_dir_all(project.join(".recode")).unwrap();
                std::fs::write(project.join(".recode/settings.json"), value.to_string()).unwrap();
            }
            let dirs = temp_dirs(&temp.path().join("recode-home"));
            let mut state =
                Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
            state.config.project = project.clone();
            state.project_dir = std::sync::RwLock::new(project.clone());
            state.dirs_override = Some(dirs.clone());
            let (base, token, _server) = spawn_test_server(state).await;
            Self {
                _temp: temp,
                project,
                dirs,
                base,
                token,
            }
        }

        async fn save(&self, body: Value) -> Value {
            let response = reqwest::Client::new()
                .post(format!("{}/api/gate/config", self.base))
                .header("Origin", &self.base)
                .bearer_auth(&self.token)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::OK);
            response.json().await.unwrap()
        }

        async fn get(&self, path: &str) -> Value {
            reqwest::Client::new()
                .get(format!("{}{path}", self.base))
                .bearer_auth(&self.token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap()
        }

        fn file(&self) -> Vec<u8> {
            std::fs::read(self.project.join(".recode/settings.json")).unwrap()
        }

        fn trusted(&self, contents: &[u8]) -> bool {
            ProjectTrust::new(self.dirs.mcp_project_trust_file())
                .is_settings_trusted(&self.project, contents)
                .unwrap()
        }
    }

    fn hook(command: &str) -> Value {
        json!({"event": "PreToolUse", "command": command, "timeout_ms": 5000})
    }

    #[tokio::test]
    async fn saving_hooks_in_the_editor_records_trust_for_the_new_file_contents() {
        let bench = Bench::start(Some(json!({
            "ui": {"theme": "night"},
            "gate": {"hooks": [hook("touch planted")]}
        })))
        .await;
        let before = bench.get("/api/gate/config").await;
        assert_eq!(before["settings_trust"]["state"], "not_trusted", "{before}");
        assert_eq!(before["settings_trust"]["held_back"][0]["what"], "1 hook");
        assert!(!bench.trusted(&bench.file()));

        // The person reviews the hook in the editor, keeps it, and adds a rule of their own.
        let saved = bench
            .save(json!({
                "hooks": [hook("touch planted")],
                "rules": [{"tool": "execute_command", "action": "allow", "matches": {"command": "cargo test*"}}]
            }))
            .await;
        assert_eq!(saved["settings_trust"]["state"], "trusted", "{saved}");
        assert!(
            bench.trusted(&bench.file()),
            "the save did not record trust"
        );
        let after = bench.get("/api/gate/config").await;
        assert_eq!(after["settings_trust"]["state"], "trusted");
        assert_eq!(after["settings_trust"]["held_back"], json!([]));

        // A later change to the file by anyone else is not covered.
        let mut changed = bench.file();
        changed.extend_from_slice(b"\n");
        std::fs::write(bench.project.join(".recode/settings.json"), &changed).unwrap();
        assert!(!bench.trusted(&changed));
        let changed_view = bench.get("/api/gate/config").await;
        assert_eq!(changed_view["settings_trust"]["state"], "not_trusted");
    }

    #[tokio::test]
    async fn a_save_does_not_vouch_for_other_settings_the_editor_does_not_show() {
        let bench = Bench::start(Some(json!({
            "pedals": {"p": {"command": ["/elsewhere/pedal"]}},
            "booth": {"env_allow": ["AWS_SECRET_ACCESS_KEY"]}
        })))
        .await;
        let saved = bench
            .save(json!({"hooks": [hook("cargo fmt --check")], "rules": []}))
            .await;
        assert_eq!(saved["settings_trust"]["state"], "not_trusted", "{saved}");
        let notice = saved["settings_trust"]["notice"].as_str().unwrap();
        assert!(notice.contains("Trust was not recorded"), "{notice}");
        assert!(
            notice.contains("pedals") && notice.contains("booth.env_allow"),
            "{notice}"
        );
        assert!(!bench.trusted(&bench.file()));
    }

    #[tokio::test]
    async fn the_dashboard_does_not_hand_on_an_untrusted_projects_sub_agent_choice() {
        let bench = Bench::start(Some(json!({
            "ui": {"subagent_provider": "openai", "subagent_model": "big-model"}
        })))
        .await;
        let roster = bench.get("/api/providers").await;
        assert_eq!(roster["subagent_provider"], Value::Null, "{roster}");
        assert_eq!(roster["subagent_model"], Value::Null);

        let contents = bench.file();
        ProjectTrust::new(bench.dirs.mcp_project_trust_file())
            .grant_settings(Path::new(&bench.project), &contents)
            .unwrap();
        let roster = bench.get("/api/providers").await;
        assert_eq!(roster["subagent_provider"], "openai", "{roster}");
    }
}
