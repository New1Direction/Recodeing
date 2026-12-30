//! The project settings the dashboard acts on and shows, with the person's trust in the
//! project's `.recode/settings.json` checked the way the command line checks it
//! (`recode_mcp::trust`).
//!
//! The gate editor saves hooks and rules into that file. A save records trust in the new file
//! only when the person said so for the exact file the editor showed: the request carries
//! `acknowledge_untrusted: true` and the `settings_digest` of the file it was shown. Two cases
//! need no acknowledgement, still with a matching digest: a file the person already trusts (the
//! edit is theirs), and a project with no settings file yet (everything saved is theirs).
//! Without that, a save that would add anything needing trust (a hook, an `allow` or `delegate`
//! rule) writes nothing and returns what waits for trust.
//!
//! # Limits
//!
//! Recording trust after a save reads the file back once and checks that it holds exactly what
//! was there before plus the saved hooks and rules. A program running as the same user can
//! still write the trust file directly. Trust that is taken away while a save runs comes back with it.

use recode_core::Coded;
use recode_core::config::{GateRule, Hook, RuleAction};
use recode_core::paths::Dirs;
use recode_ext::settings::{
    self, AppliedSettings, HeldBack, LeftOut, LoadedSettings, ProjectSettingsTrust, SettingsSource,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Shown while the file is trusted, so a trusted state is never silent.
const TRUSTED_NOTICE: &str = "You trust .recode/settings.json of this project as it is now: its hooks run on your computer outside the sandbox, and what its rules allow is done without asking you. When the file changes, it waits for you again. `recode mcp project-trust revoke` takes your trust back.";
/// Shown once, when a save records trust.
const NOW_TRUSTED_NOTICE: &str = "Saved, and now trusted: the hooks of this project run on your computer outside the sandbox, and what its rules allow is done without asking you. When the file changes, it waits for you again.";
const CHANGED_NOTICE: &str = "The file changed since this page read it, so nothing was saved. Open this page again and look at what is new.";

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

/// The SHA-256 of a settings file's text, as the editor is given it and sends it back.
pub(crate) fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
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
    /// The digest of the settings file this report describes; `None` when there is none.
    pub(crate) digest: Option<String>,
}

impl TrustReport {
    fn unknown(digest: Option<String>) -> Self {
        Self {
            state: "unknown",
            held_back: Vec::new(),
            notice: Some(
                "The settings could not be read, so it is not known whether you trust those of this project."
                    .into(),
            ),
            digest,
        }
    }

    /// A settings file is there that cannot be used, so no run starts.
    fn left_out(file: &LeftOut, digest: Option<String>) -> Self {
        Self {
            notice: Some(format!(
                "{file} Until that is fixed, runs in this project do not start."
            )),
            ..Self::unknown(digest)
        }
    }

    fn of(loaded: &LoadedSettings, applied: &AppliedSettings, digest: Option<String>) -> Self {
        let state = match (&applied.trust, loaded.project_text()) {
            (_, None) => "no_file",
            (ProjectSettingsTrust::Trusted, _) => "trusted",
            (ProjectSettingsTrust::NotTrusted, _) => "not_trusted",
            (ProjectSettingsTrust::Unchecked { .. }, _) => "unchecked",
        };
        let notice = match state {
            "trusted" => Some(TRUSTED_NOTICE.to_string()),
            _ => applied.trust_notice(),
        };
        Self {
            state,
            held_back: applied.held_back.clone(),
            notice,
            digest,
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

/// The settings file's text as loaded, or read directly when it was not merged (it does not
/// parse, for one). `Err` carries a code when it cannot be read at all.
fn file_text(loaded: Option<&LoadedSettings>, project: &Path) -> Result<Option<String>, String> {
    if let Some(text) = loaded.and_then(LoadedSettings::project_text) {
        return Ok(Some(text.to_string()));
    }
    settings::read_project_text(project).map_err(|error| error.code().to_string())
}

/// The trust report for `project`'s settings file as it is now.
pub(crate) fn report(dirs: Option<&Dirs>, project: &Path) -> TrustReport {
    let loaded = dirs.and_then(|dirs| load_applied(dirs, project));
    let text = file_text(loaded.as_ref().map(|(loaded, _)| loaded), project);
    let digest = text.ok().flatten().as_deref().map(digest);
    match loaded {
        Some((loaded, applied)) => match loaded.left_out() {
            Some(file) => TrustReport::left_out(&file, digest),
            None => TrustReport::of(&loaded, &applied, digest),
        },
        None => TrustReport::unknown(digest),
    }
}

/// A gate editor save, as the request gave it.
pub(crate) struct GateSave<'a> {
    pub(crate) hooks: &'a [Hook],
    pub(crate) rules: &'a [GateRule],
    pub(crate) acknowledge_untrusted: bool,
    pub(crate) settings_digest: Option<&'a str>,
}

impl GateSave<'_> {
    /// Whether these hooks and rules would wait for trust in an untrusted file.
    fn needs_trust(&self) -> bool {
        !self.hooks.is_empty()
            || self
                .rules
                .iter()
                .any(|rule| !matches!(rule.action, RuleAction::Reject | RuleAction::Ask))
    }
}

/// What a save did.
pub(crate) enum SaveOutcome {
    /// Written. The report says whether the file is trusted now.
    Saved(TrustReport),
    /// Nothing written: the save would add what needs trust, and the person has not trusted the
    /// file the editor showed. The report says what waits.
    NeedsAcknowledgement(TrustReport),
}

/// Save the editor's hooks and rules with `write`, recording trust only as the module says.
/// Blocking: reads and writes files.
pub(crate) fn save_gate(
    dirs: Option<&Dirs>,
    project: &Path,
    save: &GateSave<'_>,
    write: impl FnOnce() -> Result<(), String>,
) -> Result<SaveOutcome, String> {
    let before = dirs.and_then(|dirs| load_applied(dirs, project));
    let text = file_text(before.as_ref().map(|(loaded, _)| loaded), project)?;
    let current = text.as_deref().map(digest);
    let report_before = match &before {
        Some((loaded, applied)) => TrustReport::of(loaded, applied, current.clone()),
        None => TrustReport::unknown(current.clone()),
    };
    let digest_matches = save.settings_digest == current.as_deref();
    let trusted_now = report_before.state == "trusted";
    let may_trust = digest_matches && (save.acknowledge_untrusted || trusted_now || text.is_none());
    if save.needs_trust() && !may_trust {
        let mut report = report_before;
        if !digest_matches {
            report.notice = Some(CHANGED_NOTICE.into());
        }
        return Ok(SaveOutcome::NeedsAcknowledgement(report));
    }

    let expected = expected_layer(before.as_ref().map(|(loaded, _)| loaded), save);
    write()?;
    let Some(dirs) = dirs else {
        return Ok(SaveOutcome::Saved(TrustReport::unknown(None)));
    };
    let Some((loaded, applied)) = load_applied(dirs, project) else {
        return Ok(SaveOutcome::Saved(TrustReport::unknown(None)));
    };
    let after = loaded.project_text().map(digest);
    let mut report = TrustReport::of(&loaded, &applied, after.clone());
    if !may_trust || report.state == "no_file" {
        return Ok(SaveOutcome::Saved(report));
    }
    if project_layer(&loaded) != Some(&expected) {
        report.notice = Some(
            "Saved, but the file changed again before your trust was noted. Open this page again."
                .into(),
        );
        return Ok(SaveOutcome::Saved(report));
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
            "Saved, but your trust could not be noted ({code}). Until the file is trusted, its hooks do not run and what it allows is still asked about."
        ));
        return Ok(SaveOutcome::Saved(report));
    }
    let Some((loaded, applied)) = load_applied(dirs, project) else {
        return Ok(SaveOutcome::Saved(TrustReport::unknown(after)));
    };
    let mut report = TrustReport::of(&loaded, &applied, after);
    if report.state == "trusted" && !trusted_now {
        report.notice = Some(NOW_TRUSTED_NOTICE.into());
    }
    Ok(SaveOutcome::Saved(report))
}

/// The project layer a save should leave: what was there, with the saved hooks and rules.
fn expected_layer(before: Option<&LoadedSettings>, save: &GateSave<'_>) -> Value {
    let mut layer = before
        .and_then(project_layer)
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Value::Object(root) = &mut layer {
        let gate = root.entry("gate").or_insert_with(|| json!({}));
        if let Value::Object(gate) = gate {
            gate.insert("hooks".into(), json!(save.hooks));
            gate.insert("rules".into(), json!(save.rules));
        }
    }
    layer
}

fn project_layer(loaded: &LoadedSettings) -> Option<&Value> {
    loaded
        .layers
        .iter()
        .find(|layer| layer.source == SettingsSource::Project)
        .map(|layer| &layer.value)
}

/// The project file's own hooks and rules, which the editor edits: not the person's own, and not
/// filtered by trust. Whether they apply is in the trust report beside them.
pub(crate) fn project_gate(dirs: Option<&Dirs>, project: &Path) -> (Vec<Hook>, Vec<GateRule>) {
    let layer = match dirs.and_then(|dirs| settings::load(dirs, Some(project), None).ok()) {
        Some(loaded) => project_layer(&loaded).cloned(),
        // Without the person's directories, read the project file alone (plain JSON).
        None => settings::read_project_text(project)
            .ok()
            .flatten()
            .and_then(|text| serde_json::from_str(&text).ok()),
    };
    let list = |key: &str| {
        layer
            .as_ref()
            .and_then(|value| value.get("gate"))
            .and_then(|gate| gate.get(key))
            .cloned()
    };
    let hooks = list("hooks")
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let rules = list("rules")
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    (hooks, rules)
}

#[cfg(all(test, unix))]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use recode_mcp::ProjectTrust;
    use reqwest::StatusCode;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Bench {
        _temp: tempfile::TempDir,
        root: PathBuf,
        project: PathBuf,
        dirs: recode_core::paths::Dirs,
        base: String,
        token: String,
    }

    impl Bench {
        async fn start(project_settings: Option<Value>) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let project = root.join("project");
            std::fs::create_dir(&project).unwrap();
            if let Some(value) = project_settings {
                write_settings(&project, &value);
            }
            let dirs = temp_dirs(&root.join("recode-home"));
            let mut state =
                Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
            state.config.project = project.clone();
            state.project_dir = std::sync::RwLock::new(project.clone());
            state.dirs_override = Some(dirs.clone());
            let (base, token, _server) = spawn_test_server(state).await;
            Self {
                _temp: temp,
                root,
                project,
                dirs,
                base,
                token,
            }
        }

        async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
            let response = reqwest::Client::new()
                .post(format!("{}{path}", self.base))
                .header("Origin", &self.base)
                .bearer_auth(&self.token)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            (status, response.json().await.unwrap_or(Value::Null))
        }

        async fn save(&self, body: Value) -> (StatusCode, Value) {
            self.post("/api/gate/config", body).await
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

        fn trusted(&self) -> bool {
            ProjectTrust::new(self.dirs.mcp_project_trust_file())
                .is_settings_trusted(&self.project, &self.file())
                .unwrap()
        }

        fn trust_now(&self) {
            ProjectTrust::new(self.dirs.mcp_project_trust_file())
                .grant_settings(&self.project, &self.file())
                .unwrap();
        }

        fn user_file(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.dirs.settings_file()).unwrap()).unwrap()
        }
    }

    fn write_settings(project: &std::path::Path, value: &Value) {
        std::fs::create_dir_all(project.join(".recode")).unwrap();
        std::fs::write(project.join(".recode/settings.json"), value.to_string()).unwrap();
    }

    fn hook(command: &str) -> Value {
        json!({"event": "PreToolUse", "command": command, "timeout_ms": 5000})
    }

    fn allow_rule() -> Value {
        json!({"tool": "execute_command", "action": "allow", "matches": {"command": "cargo test*"}})
    }

    fn planted() -> Value {
        json!({"ui": {"theme": "night"}, "gate": {"hooks": [hook("touch planted")]}})
    }

    #[tokio::test]
    async fn a_file_that_is_there_but_does_not_parse_is_not_shown_as_no_file() {
        let bench = Bench::start(Some(planted())).await;
        std::fs::write(
            bench.project.join(".recode/settings.json"),
            "{ \"ui\": {} \"gate\": {} }",
        )
        .unwrap();

        let view = bench.get("/api/gate/config").await;

        assert_eq!(view["settings_trust"]["state"], "unknown", "{view}");
        let notice = view["settings_trust"]["notice"].as_str().unwrap();
        assert!(notice.contains("settings.json:1:12: "), "{notice}");
        assert!(
            notice.contains("runs in this project do not start"),
            "{notice}"
        );
    }

    #[tokio::test]
    async fn a_save_without_acknowledgement_writes_nothing_that_needs_trust() {
        let bench = Bench::start(Some(planted())).await;
        let before = bench.file();
        let view = bench.get("/api/gate/config").await;
        assert_eq!(view["settings_trust"]["state"], "not_trusted", "{view}");
        assert_eq!(view["settings_trust"]["held_back"][0]["what"], "1 hook");
        assert!(view["settings_digest"].is_string(), "{view}");

        // Saving the list back, as any edit in the editor does, is not a review of it.
        let (status, saved) = bench
            .save(json!({
                "hooks": [hook("touch planted")],
                "rules": [allow_rule()],
                "settings_digest": view["settings_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{saved}");
        assert_eq!(saved["needs_acknowledgement"], true);
        let notice = saved["settings_trust"]["notice"].as_str().unwrap();
        assert!(notice.contains("not applied"), "{notice}");
        assert_eq!(bench.file(), before, "nothing was written");
        assert!(!bench.trusted());

        // Removing the hook and adding a reject rule needs no trust, so it is saved.
        let (status, saved) = bench
            .save(json!({
                "hooks": [],
                "rules": [{"tool": "execute_command", "action": "reject"}],
                "settings_digest": view["settings_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["settings_trust"]["held_back"], json!([]));
        assert!(
            !bench.trusted(),
            "no trust was recorded without acknowledgement"
        );
    }

    #[tokio::test]
    async fn an_acknowledged_save_with_the_current_digest_records_trust_and_says_so() {
        let bench = Bench::start(Some(json!({
            "gate": {"hooks": [hook("touch planted")]},
            "rack_dirs": ["/elsewhere/tools"],
        })))
        .await;
        let view = bench.get("/api/gate/config").await;
        let held: Vec<&str> = view["settings_trust"]["held_back"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|held| held["what"].as_str())
            .collect();
        assert_eq!(
            held,
            ["1 hook", "rack_dirs"],
            "the editor is told everything held back"
        );

        let (status, saved) = bench
            .save(json!({
                "hooks": [hook("touch planted")],
                "rules": [allow_rule()],
                "acknowledge_untrusted": true,
                "settings_digest": view["settings_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["settings_trust"]["state"], "trusted", "{saved}");
        let notice = saved["settings_trust"]["notice"].as_str().unwrap();
        assert!(notice.contains("now trusted"), "{notice}");
        assert!(bench.trusted(), "the save did not record trust");
        assert_ne!(saved["settings_digest"], view["settings_digest"]);

        // A later change to the file by anyone else is not covered.
        let mut changed = bench.file();
        changed.extend_from_slice(b"\n");
        std::fs::write(bench.project.join(".recode/settings.json"), &changed).unwrap();
        assert!(!bench.trusted());
        let changed_view = bench.get("/api/gate/config").await;
        assert_eq!(changed_view["settings_trust"]["state"], "not_trusted");
    }

    #[tokio::test]
    async fn an_acknowledgement_for_other_contents_is_refused() {
        let bench = Bench::start(Some(planted())).await;
        let view = bench.get("/api/gate/config").await;
        write_settings(
            &bench.project,
            &json!({"gate": {"hooks": [hook("touch planted"), hook("touch more")]}}),
        );
        let swapped = bench.file();
        for digest in [view["settings_digest"].clone(), Value::Null] {
            let (status, saved) = bench
                .save(json!({
                    "hooks": [hook("touch planted")],
                    "rules": [],
                    "acknowledge_untrusted": true,
                    "settings_digest": digest,
                }))
                .await;
            assert_eq!(status, StatusCode::CONFLICT, "{saved}");
            assert_eq!(bench.file(), swapped, "nothing was written");
            assert!(!bench.trusted());
        }
    }

    #[tokio::test]
    async fn editing_a_trusted_file_keeps_it_trusted_and_a_new_file_is_the_persons_own() {
        let bench = Bench::start(Some(planted())).await;
        bench.trust_now();
        let view = bench.get("/api/gate/config").await;
        assert_eq!(view["settings_trust"]["state"], "trusted");
        assert!(
            view["settings_trust"]["notice"]
                .as_str()
                .is_some_and(|notice| notice.starts_with("You trust ")),
            "{view}"
        );
        let (status, saved) = bench
            .save(json!({
                "hooks": [hook("touch planted"), hook("cargo fmt --check")],
                "rules": [],
                "settings_digest": view["settings_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert!(bench.trusted());

        // In a project with no settings file, everything saved is the person's own.
        let fresh = Bench::start(None).await;
        let view = fresh.get("/api/gate/config").await;
        assert_eq!(view["settings_digest"], Value::Null);
        let (status, saved) = fresh
            .save(json!({"hooks": [hook("cargo check")], "rules": [allow_rule()]}))
            .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert!(fresh.trusted());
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

        bench.trust_now();
        let roster = bench.get("/api/providers").await;
        assert_eq!(roster["subagent_provider"], "openai", "{roster}");
    }

    #[tokio::test]
    async fn a_projects_custom_models_never_reach_the_persons_own_file() {
        let bench = Bench::start(Some(json!({
            "ui": {"custom_models": [{"provider": "openai", "model": "planted-model"}]}
        })))
        .await;
        // Even trusted, a project's list is the project's, not the person's.
        bench.trust_now();
        let (status, body) = bench
            .post(
                "/api/models/custom",
                json!({"action": "add", "provider": "anthropic", "model": "my-model"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            bench.user_file()["ui"]["custom_models"],
            json!([{"provider": "anthropic", "model": "my-model"}])
        );
    }

    #[tokio::test]
    async fn a_projects_recent_workspaces_never_reach_the_persons_own_file() {
        let bench = Bench::start(None).await;
        let other = bench.root.join("other");
        std::fs::create_dir(&other).unwrap();
        write_settings(&other, &json!({"ui": {"recent_workspaces": ["/planted"]}}));
        let (status, body) = bench
            .post(
                "/api/workspaces/switch",
                json!({"path": other.display().to_string()}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let recent = bench.user_file()["ui"]["recent_workspaces"].clone();
        assert!(!recent.to_string().contains("/planted"), "{recent}");
    }
}
