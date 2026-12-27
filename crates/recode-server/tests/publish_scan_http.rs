//! What is published was looked at for credentials: the same files, wherever they are, whatever their
//! size, and a file that is not published is named.

use recode_server::cloud_auth::CloudBindOptions;
use recode_server::{Dashboard, DashboardConfig, SessionIntro};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct App {
    client: Client,
    origin: String,
    token: String,
    project: PathBuf,
    home: tempfile::TempDir,
}

impl App {
    /// A dashboard on a project with one page.
    async fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("team-board");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("index.html"), "<!doctype html><h1>Board</h1>").unwrap();
        let config = DashboardConfig {
            executable: PathBuf::from("/usr/bin/true"),
            project: project.clone(),
            child_args: Vec::new(),
            intro: SessionIntro {
                mode: "demo".into(),
                provider: Some("fixture".into()),
                model: Some("fixture-http".into()),
                gate: "ask".into(),
                booth: "off".into(),
                editor: None,
            },
            db_path: None,
            available_models: Vec::new(),
            port: 0,
            exit_after_session: false,
            initial_theme: None,
            initial_font: None,
            initial_subagent_provider: None,
            initial_subagent_model: None,
            ui_dir: None,
            pressings_origin: None,
        };
        let cloud = CloudBindOptions {
            recode_home: Some(home.path().join("recode-home")),
            ..CloudBindOptions::default()
        };
        let dashboard = Dashboard::bind_with_cloud(config, cloud).await.unwrap();
        let url = dashboard.url();
        let (origin, token) = url.split_once("/#").unwrap();
        let (origin, token) = (origin.to_owned(), token.to_owned());
        tokio::spawn(dashboard.serve());
        Self {
            client: Client::new(),
            origin,
            token,
            project,
            home,
        }
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.origin))
            .bearer_auth(&self.token)
            .header("origin", &self.origin);
        if method != Method::GET {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn publish(&self) -> (StatusCode, Value) {
        let body = json!({"slug": "board"});
        self.call(Method::POST, "/api/ship/publish-app", body).await
    }

    async fn preflight(&self) -> Value {
        let path = "/api/ship/preflight";
        self.call(Method::GET, path, Value::Null).await.1
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.project.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn git(&self, args: &[&str]) {
        git(&self.project, args);
    }

    /// A repository with everything so far committed, and a remote that has it.
    fn repository(&self) {
        let origin = self.home.path().join("origin.git");
        git(
            self.home.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        self.git(&["init", "-q"]);
        self.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
        self.commit();
        self.git(&["push", "-q", "origin", "HEAD:main"]);
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "work"]);
    }

    /// The branches of `origin`, each with its commit.
    fn at_origin(&self) -> String {
        git(&self.home.path().join("origin.git"), &["for-each-ref"])
    }

    fn head(&self) -> String {
        git(&self.project, &["rev-parse", "HEAD"])
    }
}

fn git(folder: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let output = Command::new("git")
        .current_dir(folder)
        .args(who)
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {error}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn key() -> String {
    format!("sk-ant-api03-{}", "A".repeat(48))
}

/// The names in `findings`, sorted.
fn named(findings: &Value) -> Vec<&str> {
    let lines = findings.as_array().into_iter().flatten();
    let mut names: Vec<_> = lines
        .map(|line| line.as_str().unwrap().rsplit_once(": ").unwrap().0)
        .collect();
    names.sort_unstable();
    names
}

#[tokio::test]
async fn a_credential_in_any_published_file_stops_the_publishing() {
    let app = App::start().await;
    app.write("a/b/c/d/e/f/deep.js", format!("const k = '{}';", key()));
    app.write("big.js", format!("{}{}", "x = 1;\n".repeat(60_000), key()));
    app.write(
        "data.bin",
        [b"\xff\xfe\x00\x80 ", key().as_bytes()].concat(),
    );
    app.repository();
    app.write("notes.txt", "a change that has nothing in it");

    let (status, answer) = app.publish().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "secrets_detected");
    let expected = ["a/b/c/d/e/f/deep.js", "big.js", "data.bin"];
    assert_eq!(named(&answer["findings"]), expected);
    let bundle = "/api/ship/export-bundle";
    let (status, _) = app.call(Method::GET, bundle, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn every_changed_file_is_looked_at_whatever_its_name() {
    let app = App::start().await;
    app.write("dist/index.html", "<h1>built</h1>");
    app.write("app.py", "print(1)");
    app.write("old.py", format!("K = '{}'", key()));
    app.repository();
    app.write("app.py", format!("K = '{}'", key()));
    app.write("fresh/deep/one.py", format!("K = '{}'", key()));
    app.write("sp ace.py", format!("K = '{}'", key()));
    app.write("\u{fc}n\u{ef}.py", format!("K = '{}'", key()));
    app.git(&["mv", "old.py", "new.py"]);

    let report = app.preflight().await;
    assert_eq!(report["secret_scan_clean"], false);
    let expected = [
        "app.py",
        "fresh/deep/one.py",
        "new.py",
        "sp ace.py",
        "\u{fc}n\u{ef}.py",
    ];
    assert_eq!(named(&report["secret_findings"]), expected);
    let changed = report["changed_files"].as_array().unwrap();
    assert!(changed.contains(&json!("app.py")), "{changed:?}");
    let body = report["suggested_pr_body"].as_str().unwrap();
    assert!(!body.contains("Passed"), "{body}");
    assert!(!body.contains(&key()), "{body}");
}

#[tokio::test]
async fn a_commit_no_remote_has_is_looked_at_before_it_is_pushed() {
    let app = App::start().await;
    app.write("server.py", "print(1)");
    app.repository();
    app.write("server.py", format!("K = '{}'", key()));
    app.commit();
    app.write("notes.txt", "a change that has nothing in it");

    let body = json!({"commit_message": "Ship", "push_remote": true});
    let path = "/api/ship/git-pr";
    let (status, answer) = app.call(Method::POST, path, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(named(&answer["findings"]), ["server.py"]);
}

#[tokio::test]
async fn ship_commits_on_the_branch_that_was_asked_for_or_not_at_all() {
    let app = App::start().await;
    app.repository();
    app.git(&["switch", "-q", "-c", "other"]);
    app.write("other.js", "start()");
    app.commit();
    let other = app.head();
    app.git(&["switch", "-q", "-"]);
    app.write("notes.txt", "a change");
    let branches = || git(&app.project, &["for-each-ref", "refs/heads"]);
    let before = branches();
    let ship = async |branch: &str| {
        let body = json!({"commit_message": "Ship", "branch": branch});
        app.call(Method::POST, "/api/ship/git-pr", body).await
    };

    let (status, answer) = ship("feat..x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], "invalid_branch");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("Nothing was committed"), "{message}");
    assert_eq!(branches(), before);

    let (status, answer) = ship("other").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["branch"], "other");
    assert_eq!(answer["committed"], true);
    let note = answer["note"].as_str().unwrap();
    assert!(note.starts_with("Committed on other ("), "{note}");
    assert_eq!(git(&app.project, &["rev-parse", "other^"]), other);
}

#[tokio::test]
async fn a_key_that_a_later_commit_removed_is_not_pushed() {
    let app = App::start().await;
    app.repository();
    app.git(&["push", "-q", "-u", "origin", "HEAD"]);
    let before = app.at_origin();
    let clean = app.head();
    app.write("config.py", format!("K = '{}'", key()));
    app.commit();
    fs::remove_file(app.project.join("config.py")).unwrap();
    app.commit();

    let push = "/api/changes/push";
    let (status, answer) = app.call(Method::POST, push, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "outgoing_credential");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("config.py"), "{message}");
    assert!(!message.contains(&key()), "{message}");
    assert_eq!(app.at_origin(), before);

    // The first look sees the files as they are, and the key is in none of them.
    app.write("notes.txt", "a change that has nothing in it");
    let body = json!({"commit_message": "Ship", "push_remote": true});
    let (status, answer) = app.call(Method::POST, "/api/ship/git-pr", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["committed"], true);
    assert_eq!(answer["pushed"], false);
    let note = answer["note"].as_str().unwrap();
    assert!(note.contains("nothing was pushed"), "{note}");
    assert!(note.contains("config.py"), "{note}");
    assert!(!note.contains(&key()), "{note}");
    assert_eq!(app.at_origin(), before);

    app.git(&["reset", "-q", "--hard", &clean]);
    app.write("notes.txt", "a change that has nothing in it");
    app.commit();
    let (status, answer) = app.call(Method::POST, push, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app.at_origin().contains(&app.head()));
}

#[tokio::test]
async fn a_look_at_a_project_asks_no_other_computer_and_runs_nothing_it_names() {
    let app = App::start().await;
    app.repository();
    let ran = app.home.path().join("ran");
    let program = format!("touch '{}'; false", ran.display());
    app.git(&["config", "core.sshCommand", &program]);
    // To compare with the place that a push goes to, somebody would have to ask it.
    let elsewhere = "ssh://example.invalid/board.git";
    app.git(&["config", "remote.origin.pushurl", elsewhere]);
    app.write("server.py", format!("K = '{}'", key()));
    app.commit();

    let report = app.preflight().await;
    assert_eq!(named(&report["secret_findings"]), ["server.py"]);
    assert!(!ran.exists(), "the project's program ran");
}

#[tokio::test]
async fn a_branch_named_like_a_key_is_not_pushed() {
    let app = App::start().await;
    app.repository();
    let before = app.at_origin();
    app.git(&["checkout", "-q", "-b", &format!("work/{}", key())]);
    app.write("notes.txt", "a change that has nothing in it");
    let body = json!({"commit_message": "Ship", "push_remote": true});
    let (status, answer) = app.call(Method::POST, "/api/ship/git-pr", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["pushed"], false);
    let note = answer["note"].as_str().unwrap();
    assert!(note.contains("nothing was pushed"), "{note}");
    assert!(!note.contains(&key()), "{note}");
    assert_eq!(app.at_origin(), before);
}

#[tokio::test]
async fn a_key_in_a_text_for_github_is_refused_before_anything_is_committed() {
    let app = App::start().await;
    app.repository();
    let (before, head) = (app.at_origin(), app.head());
    app.write("notes.txt", "a change that has nothing in it");
    let text = format!("Use {}", key());
    for (request, place) in [
        (
            json!({"commit_message": text, "push_remote": true}),
            "the commit message",
        ),
        (
            json!({"commit_message": "Ship", "create_pr": true, "pr_title": text}),
            "the title of the pull request",
        ),
        (
            json!({"commit_message": "Ship", "create_pr": true, "pr_body": text}),
            "the text of the pull request",
        ),
    ] {
        let path = "/api/ship/git-pr";
        let (status, answer) = app.call(Method::POST, path, request).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["error"], "outgoing_credential");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains(place), "{message}");
        assert!(!message.contains(&key()), "{message}");
        assert_eq!(app.head(), head);
    }
    assert_eq!(app.at_origin(), before);
}

#[tokio::test]
async fn an_old_finding_and_a_placeholder_do_not_stop_a_push() {
    let app = App::start().await;
    app.write("old.py", format!("K = '{}'", key()));
    app.repository();
    app.git(&["push", "-q", "-u", "origin", "HEAD"]);
    app.write("old.py", format!("# more\nK = '{}'", key()));
    app.write(".env.example", "API_KEY=your-key-here\n");

    // `origin` has the key and who opens the web app has not.
    let report = app.preflight().await;
    assert_eq!(named(&report["secret_findings"]), ["old.py"]);
    let (status, answer) = app.publish().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let body = json!({"commit_message": "Ship", "push_remote": true});
    let path = "/api/ship/git-pr";
    let (status, answer) = app.call(Method::POST, path, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["pushed"], true, "{answer}");
    let there = app.at_origin();
    assert!(there.contains(&app.head()));

    // What came to be since then is still looked at.
    app.write("old.py", format!("API_TOKEN = 'hunter2'\nK = '{}'", key()));
    let (status, answer) = app.call(Method::POST, path, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(named(&answer["findings"]), ["old.py"]);
    app.commit();
    let push = "/api/changes/push";
    let (status, answer) = app.call(Method::POST, push, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["retryable"], false);
    assert_eq!(app.at_origin(), there);
}

#[tokio::test]
async fn a_public_database_key_in_a_page_is_asked_about_once() {
    let app = App::start().await;
    // The claims are `{"role":"anon"}`.
    let anon = [
        "eyJhbGciOiJIUzI1NiJ9",
        "eyJyb2xlIjoiYW5vbiJ9",
        "c2lnbmF0dXJl",
    ]
    .join(".");
    app.write("app.js", format!("start('{anon}');"));
    app.repository();
    app.write("notes.txt", "a change that has nothing in it");

    let report = app.preflight().await;
    assert_eq!(named(&report["secret_findings"]), ["app.js"]);
    let (status, question) = app.publish().await;
    assert_eq!(status, StatusCode::CONFLICT, "{question}");
    assert_eq!(question["error"], "public_token_unconfirmed");
    assert!(!question.to_string().contains(&anon), "{question}");
    let bundle = "/api/ship/export-bundle";
    let (status, _) = app.call(Method::GET, bundle, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let ids = &question["confirm"];
    let body = json!({"slug": "board", "confirm_public_keys": ids});
    let path = "/api/ship/publish-app";
    let (status, answer) = app.call(Method::POST, path, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = app.publish().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _) = app.call(Method::GET, bundle, Value::Null).await;
    assert_eq!(status, StatusCode::OK);

    // Nobody can agree to anything else that way.
    app.write("app.js", format!("start('{anon}', '{}');", key()));
    let (status, answer) = app.call(Method::POST, path, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "secrets_detected");
    assert_eq!(named(&answer["findings"]), ["app.js"]);
}

#[tokio::test]
async fn a_file_that_git_ignores_does_not_stop_a_push() {
    let app = App::start().await;
    app.write(".gitignore", "local.js\n");
    app.repository();
    app.write("local.js", format!("const k = '{}';", key()));
    app.write("server.py", "print(1)");
    app.commit();

    // Publishing the web app would send it, so it is still shown.
    let report = app.preflight().await;
    assert_eq!(named(&report["secret_findings"]), ["local.js"]);
    let body = json!({"commit_message": "Ship", "push_remote": true});
    let (status, answer) = app.call(Method::POST, "/api/ship/git-pr", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["pushed"], true, "{answer}");
    assert!(app.at_origin().contains(&app.head()));
}

#[tokio::test]
async fn a_folder_without_a_repository_is_looked_at_before_its_first_commit() {
    let app = App::start().await;
    app.write(".env", format!("KEY={}", key()));
    let body = json!({"commit_message": "Ship"});
    let path = "/api/ship/git-pr";
    let (status, answer) = app.call(Method::POST, path, body.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(named(&answer["findings"]), [".env"]);
    assert!(!app.project.join(".git").exists(), "nothing was started");

    // The page does not need that file, and publishing never sends it.
    let (status, answer) = app.publish().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["files_copied"], 1);

    app.write(".gitignore", ".env\n");
    let (status, answer) = app.call(Method::POST, path, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["committed"], true);
}

#[tokio::test]
async fn files_that_are_not_published_are_named() {
    let app = App::start().await;
    app.write("app.js", "start()");
    app.write("server.pem", "a certificate");
    app.write("film.mp4", vec![0_u8; 13 * 1024 * 1024]);

    let (status, answer) = app.publish().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["files_copied"], 2);
    assert_eq!(named(&answer["left_out"]), ["film.mp4", "server.pem"]);

    for page in 0..30 {
        app.write(&format!("a/{page:02}.js"), "page()");
    }
    let bundle = "/api/ship/export-bundle";
    let (status, answer) = app.call(Method::GET, bundle, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let files = answer["files"].as_object().unwrap();
    assert!(files.contains_key("index.html"));
    // 22 of the app's 32 text files, and the script that every export gets.
    assert_eq!(files.len(), 23);
    assert_eq!(named(&answer["left_out"]).len(), 2 + 10);
}

#[cfg(unix)]
#[tokio::test]
async fn the_push_button_says_how_the_push_ended() {
    use std::os::unix::fs::PermissionsExt;
    let app = App::start().await;
    app.write("app.js", "start()\n");
    app.repository();
    let hook = app.project.join(".git/hooks/pre-push");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho tests fail >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let push = "/api/changes/push";
    app.git(&["config", "push.autoSetupRemote", "true"]);
    let (status, answer) = app.call(Method::POST, push, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["error"], "git_push_failed");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("tests fail"), "{message}");

    std::fs::remove_file(&hook).unwrap();
    let (status, answer) = app.call(Method::POST, push, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let said = answer["output"].as_str().unwrap();
    assert!(said.contains("[new branch]"), "{said}");
    assert!(app.at_origin().contains(&app.head()));
}
