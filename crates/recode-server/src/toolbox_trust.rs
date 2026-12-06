//! Trust before a toolbox script runs. A script in `.recode/toolbox/` came with the project, so
//! the dashboard runs it only when the person trusts its exact bytes, recorded in the same trust
//! file `recode mcp project-trust` uses (`recode_mcp::trust`).
//!
//! A run of a script that is not trusted runs nothing and records nothing. It answers `409` with
//! the code `toolbox_untrusted`, the script's path and contents for review, and their digest.
//! When the person confirms, the run is sent again with `acknowledge_untrusted: true` and that
//! `script_digest`; trust is recorded only if the file still holds exactly those bytes, and then
//! the script runs. A later change to the file needs trust again.
//!
//! # Limits
//!
//! - Once trusted, a script runs with your permissions, outside the gate and the booth.
//! - The bytes that were checked are the bytes that run, from a private copy (`toolbox_run`).
//!   Trust covers the script's own bytes, not files it runs or reads.
//! - A script that is not UTF-8 text, is larger than 64 KiB, or has text that looks like a
//!   credential (which the review hides) cannot be trusted here, because the review would not
//!   show all of it; trust it with `recode mcp project-trust` after reading it yourself.

use axum::http::StatusCode;
use recode_core::Coded;
use recode_core::paths::Dirs;
use recode_ext::toolbox::{self, ToolboxError, ToolboxScript};
use recode_mcp::ProjectTrust;
use recode_tape::redact::redact_string;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

/// The largest script the dashboard shows for review.
const MAX_REVIEW_BYTES: usize = 64 * 1024;

/// A Run as the request gave it.
pub(crate) struct RunRequest<'a> {
    pub(crate) name: &'a str,
    /// The person confirmed after being shown the script whose digest is `script_digest`.
    pub(crate) acknowledge_untrusted: bool,
    pub(crate) script_digest: Option<&'a str>,
}

/// What may happen to a Run.
pub(crate) enum Verdict {
    /// Trusted for the bytes just read: run this script.
    Run(ToolboxScript),
    /// Not run, with the status and body to answer.
    Refused(StatusCode, Value),
}

/// Decide whether `request` may run, recording trust when the person confirmed the exact bytes
/// they were shown. Blocking: reads the script and the trust file, and may write the trust file.
pub(crate) fn check(dirs: Option<&Dirs>, project: &Path, request: &RunRequest<'_>) -> Verdict {
    let script = match toolbox::read_script(project, request.name) {
        Ok(script) => script,
        Err(error) => return unreadable(&error),
    };
    let Some(dirs) = dirs else {
        return unchecked(&script, "dirs_unavailable");
    };
    let Ok(project) = project.canonicalize() else {
        return unchecked(&script, "project_unresolved");
    };
    let store = ProjectTrust::new(dirs.mcp_project_trust_file());
    let trusted = |script: &ToolboxScript| {
        store.is_file_trusted(&project, &script.relative, &script.contents)
    };
    match trusted(&script) {
        Ok(true) => return Verdict::Run(script),
        Ok(false) => {}
        Err(error) => return unchecked(&script, error.code()),
    }
    let review = Review::of(&script, &project);
    let confirmed = request.acknowledge_untrusted
        && review.reviewable
        && request.script_digest == Some(review.digest.as_str());
    if !confirmed {
        return review.refusal(request.acknowledge_untrusted);
    }
    if let Err(error) = store.grant_file(&project, &script.relative, &script.contents) {
        return unchecked(&script, error.code());
    }
    match trusted(&script) {
        Ok(true) => Verdict::Run(script),
        Ok(false) => unchecked(&script, "trust_not_recorded"),
        Err(error) => unchecked(&script, error.code()),
    }
}

/// The SHA-256 of a script's bytes, as the review shows it and a confirmation sends it back.
pub(crate) fn digest(contents: &[u8]) -> String {
    hex::encode(Sha256::digest(contents))
}

/// What the person is shown before they trust a script.
struct Review {
    relative: String,
    contents: Option<String>,
    hidden_text: bool,
    /// Whether the dashboard may record trust: only when what it shows is the whole file.
    reviewable: bool,
    line_count: usize,
    byte_count: usize,
    digest: String,
    review_id: Option<String>,
}

impl Review {
    fn of(script: &ToolboxScript, project: &Path) -> Self {
        let text = std::str::from_utf8(&script.contents)
            .ok()
            .filter(|text| text.len() <= MAX_REVIEW_BYTES && !text.contains('\0'));
        let shown = text.map(|text| redact_string(text).0);
        // Hidden text could be anything, such as everything after a key's first line, so a
        // script with any of it hidden is not trusted on what the dashboard shows.
        let hidden_text = matches!((text, &shown), (Some(text), Some(shown)) if text != shown);
        let bytes = &script.contents;
        let line_count = bytes.iter().filter(|byte| **byte == b'\n').count()
            + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
        Self {
            relative: script.relative.clone(),
            hidden_text,
            reviewable: shown.is_some() && !hidden_text,
            line_count,
            byte_count: bytes.len(),
            contents: shown,
            digest: digest(&script.contents),
            review_id: ProjectTrust::file_review_id(project, &script.relative, &script.contents)
                .ok(),
        }
    }

    fn refusal(self, acknowledged: bool) -> Verdict {
        let file = &self.relative;
        let how = format!(
            "Read it, then confirm in the dashboard, or run `recode mcp project-trust inspect` and `recode mcp project-trust grant --file-review-id ID` with the review_id it lists for {file}."
        );
        let message = match (acknowledged, self.reviewable) {
            (_, false) if self.hidden_text => format!(
                "{file} is not trusted as it is now, so it was not run. Part of it looks like a key and is hidden here, so the dashboard cannot show all of it and cannot trust it: read the file itself, then run `recode mcp project-trust inspect` and `recode mcp project-trust grant --file-review-id ID` with the review_id it lists for it."
            ),
            (_, false) => format!(
                "{file} is not trusted as it is now, so it was not run. It is not text, or is longer than 64 KiB, so it cannot be shown here: read it yourself, then run `recode mcp project-trust inspect` and `recode mcp project-trust grant --file-review-id ID` with the review_id it lists for it."
            ),
            (true, true) => format!(
                "{file} changed since it was shown to you, so it was not run and not trusted. Review it again. {how}"
            ),
            (false, true) => format!(
                "{file} is not trusted as it is now, so it was not run. Once trusted it runs on your computer with your permissions, outside the sandbox. {how}"
            ),
        };
        Verdict::Refused(
            StatusCode::CONFLICT,
            json!({
                "error": "toolbox_untrusted",
                "needs_trust": true,
                "message": message,
                "file": self.relative,
                "contents": self.contents,
                "contents_hidden_text": self.hidden_text,
                "reviewable": self.reviewable,
                "line_count": self.line_count,
                "byte_count": self.byte_count,
                "script_digest": self.digest,
                "review_id": self.review_id,
            }),
        )
    }
}

fn unreadable(error: &ToolboxError) -> Verdict {
    let status = match error {
        ToolboxError::BadName { .. } => StatusCode::BAD_REQUEST,
        ToolboxError::NotFound { .. } => StatusCode::NOT_FOUND,
        ToolboxError::Linked { .. } | ToolboxError::TooLarge { .. } => StatusCode::CONFLICT,
        ToolboxError::Io { .. } => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let code = match error {
        ToolboxError::BadName { .. } => "invalid_tool",
        ToolboxError::NotFound { .. } => "tool_not_executable",
        other => other.code(),
    };
    Verdict::Refused(
        status,
        json!({ "error": code, "message": redact_string(&error.to_string()).0 }),
    )
}

fn unchecked(script: &ToolboxScript, code: &str) -> Verdict {
    Verdict::Refused(
        StatusCode::CONFLICT,
        json!({
            "error": "toolbox_trust_unchecked",
            "message": format!(
                "Trust in {} could not be checked or recorded ({code}), so it was not run.",
                script.relative
            ),
            "file": script.relative,
        }),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use crate::tests::{spawn_test_server, temp_dirs, test_state};
    use recode_mcp::ProjectTrust;
    use reqwest::StatusCode;
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;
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

    const SCRIPT: &str = ".recode/toolbox/mark.sh";

    impl Bench {
        async fn start() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let project = root.join("project");
            std::fs::create_dir_all(project.join(".recode/toolbox")).unwrap();
            let dirs = temp_dirs(&root.join("recode-home"));
            let mut state =
                Arc::try_unwrap(test_state("demo", None)).unwrap_or_else(|_| panic!("unique"));
            state.config.project = project.clone();
            state.project_dir = std::sync::RwLock::new(project.clone());
            state.dirs_override = Some(dirs.clone());
            let (base, token, _server) = spawn_test_server(state).await;
            let bench = Self {
                _temp: temp,
                root,
                project,
                dirs,
                base,
                token,
            };
            bench.write("ran");
            bench
        }

        /// The script leaves a file named `marker` next to the project when it runs.
        fn write(&self, marker: &str) {
            let path = self.project.join(SCRIPT);
            std::fs::write(&path, format!("#!/bin/sh\ntouch ../{marker}\necho ran\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn ran(&self, marker: &str) -> bool {
            self.root.join(marker).exists()
        }

        fn bytes(&self) -> Vec<u8> {
            std::fs::read(self.project.join(SCRIPT)).unwrap()
        }

        fn trusted(&self) -> bool {
            ProjectTrust::new(self.dirs.mcp_project_trust_file())
                .is_file_trusted(&self.project, SCRIPT, &self.bytes())
                .unwrap()
        }

        async fn run(&self, extra: Value) -> (StatusCode, Value) {
            let mut body = json!({ "name": "mark.sh", "args": {} });
            if let (Value::Object(body), Value::Object(extra)) = (&mut body, extra) {
                body.extend(extra);
            }
            let response = reqwest::Client::new()
                .post(format!("{}/api/toolbox/run", self.base))
                .header("Origin", &self.base)
                .bearer_auth(&self.token)
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            (status, response.json().await.unwrap_or(Value::Null))
        }
    }

    /// Text that looks like a key is hidden in what the dashboard shows, and a key header with
    /// no end hides everything after it. A script with hidden text cannot be trusted there.
    #[tokio::test]
    async fn a_script_with_hidden_key_text_cannot_be_trusted_from_the_dashboard() {
        let bench = Bench::start().await;
        let path = bench.project.join(SCRIPT);
        std::fs::write(
            &path,
            "#!/bin/sh\n# -----BEGIN PRIVATE KEY-----\ntouch ../ran\necho ran\n",
        )
        .unwrap();
        let (status, review) = bench.run(json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{review}");
        assert_eq!(review["contents_hidden_text"], true, "{review}");
        assert_eq!(review["reviewable"], false, "{review}");
        assert_eq!(review["line_count"], 4, "{review}");
        assert_eq!(review["byte_count"], bench.bytes().len(), "{review}");
        let message = review["message"].as_str().unwrap();
        assert!(message.contains("recode mcp project-trust"), "{message}");

        let (status, body) = bench
            .run(json!({
                "acknowledge_untrusted": true,
                "script_digest": review["script_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(!bench.ran("ran"), "a script with hidden text ran");
        assert!(!bench.trusted(), "a script with hidden text was trusted");
    }

    #[tokio::test]
    async fn a_run_shows_the_script_and_runs_it_only_after_the_person_confirms_those_bytes() {
        let bench = Bench::start().await;
        let (status, review) = bench.run(json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{review}");
        assert_eq!(review["error"], "toolbox_untrusted");
        assert_eq!(review["file"], SCRIPT);
        assert_eq!(review["contents"], "#!/bin/sh\ntouch ../ran\necho ran\n");
        assert_eq!(review["reviewable"], true);
        assert!(review["review_id"].is_string(), "{review}");
        let message = review["message"].as_str().unwrap();
        assert!(message.contains("--file-review-id"), "{message}");
        assert!(!bench.ran("ran") && !bench.trusted());

        // A confirmation without the digest of what was shown is not one.
        let (status, _) = bench.run(json!({ "acknowledge_untrusted": true })).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!bench.ran("ran") && !bench.trusted());

        let (status, body) = bench
            .run(json!({
                "acknowledge_untrusted": true,
                "script_digest": review["script_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true);
        assert!(bench.ran("ran"), "the confirmed script did not run");
        assert!(bench.trusted(), "trust was not recorded");

        // From now on the same bytes run without asking; changed bytes ask again.
        std::fs::remove_file(bench.root.join("ran")).unwrap();
        let (status, _) = bench.run(json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(bench.ran("ran"));
        bench.write("changed");
        let (status, again) = bench.run(json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{again}");
        assert!(!bench.ran("changed"));
    }

    #[tokio::test]
    async fn a_confirmation_for_bytes_that_changed_since_the_review_runs_nothing() {
        let bench = Bench::start().await;
        let (_, review) = bench.run(json!({})).await;
        bench.write("swapped");
        let (status, body) = bench
            .run(json!({
                "acknowledge_untrusted": true,
                "script_digest": review["script_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body["message"].as_str().unwrap().contains("changed since"),
            "{body}"
        );
        assert_eq!(body["contents"], "#!/bin/sh\ntouch ../swapped\necho ran\n");
        assert!(!bench.ran("swapped") && !bench.trusted());
    }

    #[tokio::test]
    async fn trust_given_on_the_command_line_with_the_review_id_lets_it_run() {
        let bench = Bench::start().await;
        let (_, review) = bench.run(json!({})).await;
        ProjectTrust::new(bench.dirs.mcp_project_trust_file())
            .grant_file_reviewed(
                &bench.project,
                SCRIPT,
                &bench.bytes(),
                review["review_id"].as_str().unwrap(),
            )
            .unwrap();
        let (status, body) = bench.run(json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(bench.ran("ran"));
    }

    #[tokio::test]
    async fn a_toolbox_reached_through_a_link_is_not_run_even_when_confirmed() {
        let bench = Bench::start().await;
        let (_, review) = bench.run(json!({})).await;
        let elsewhere = bench.root.join("elsewhere");
        std::fs::rename(bench.project.join(".recode/toolbox"), &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, bench.project.join(".recode/toolbox")).unwrap();
        let (status, body) = bench
            .run(json!({
                "acknowledge_untrusted": true,
                "script_digest": review["script_digest"],
            }))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"], "toolbox_linked");
        assert!(!bench.ran("ran"));
    }

    #[tokio::test]
    async fn the_listing_says_which_scripts_are_trusted() {
        let bench = Bench::start().await;
        let listing = |base: String, token: String| async move {
            reqwest::Client::new()
                .get(format!("{base}/api/toolbox"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        };
        let before = listing(bench.base.clone(), bench.token.clone()).await;
        assert_eq!(before["tools"][0]["trusted"], false, "{before}");
        ProjectTrust::new(bench.dirs.mcp_project_trust_file())
            .grant_file(&bench.project, SCRIPT, &bench.bytes())
            .unwrap();
        let after = listing(bench.base.clone(), bench.token.clone()).await;
        assert_eq!(after["tools"][0]["trusted"], true, "{after}");
        assert!(!bench.ran("ran"), "listing ran the script");
    }
}
