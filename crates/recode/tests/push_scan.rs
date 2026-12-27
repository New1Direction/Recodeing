//! The dashboard's pushes that need `gh`, in the real program: a thread's pull request and GitHub Pages.
//! `gh` is a script here, and each remote is a bare repository in the test's own folder.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command as Plain, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(20);

/// Signed in as `someone`, whose pull requests always open. A repository is there once it was made.
const GH: &str = "#!/bin/sh
case \"$1 $2\" in
  'api user') echo someone ;;
  'repo view') test -e \"$HOME/made\" ;;
  'repo create') echo \"$3\" >> \"$HOME/made\" ;;
  'pr create') echo opened >> \"$HOME/opened\"; echo https://github.com/someone/board/pull/1 ;;
esac
";

struct App {
    top: tempfile::TempDir,
    project: PathBuf,
    origin: String,
    token: String,
    _child: Child,
}

impl App {
    /// A dashboard on a web app whose only commit is at `origin`.
    async fn start() -> Self {
        let top = tempfile::tempdir().unwrap();
        let home = top.path();
        let (project, bin) = (home.join("board"), home.join("bin"));
        for folder in [&project, &bin] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(bin.join("gh"), GH).unwrap();
        fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
        let pages = home.join("pages.git");
        let settings = format!(
            "[user]\n\tname = t\n\temail = t@example.invalid\n[commit]\n\tgpgsign = false\n\
             [url \"{}\"]\n\tinsteadOf = https://github.com/someone/board.git\n",
            pages.display()
        );
        fs::write(home.join(".gitconfig"), settings).unwrap();
        fs::write(project.join("index.html"), "<h1>Board</h1>\n").unwrap();
        let mock = home.join("mock.json");
        let script = r#"{"format":"recode-mock@v1","steps":[{"text":"Done."}]}"#;
        fs::write(&mock, script).unwrap();
        let remote = home.join("origin.git");
        for bare in [&pages, &remote] {
            git(
                home,
                home,
                &["init", "-q", "--bare", bare.to_str().unwrap()],
            );
        }
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["add", "-A"],
            vec!["commit", "-q", "-m", "first"],
            vec!["remote", "add", "origin", remote.to_str().unwrap()],
            vec!["push", "-q", "-u", "origin", "main"],
        ] {
            git(home, &project, &args);
        }

        let search = std::env::var("PATH").unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
            .args(["dashboard", "--project"])
            .arg(&project)
            .arg("--mock")
            .arg(&mock)
            .current_dir(&project)
            .env_clear()
            .env("PATH", format!("{}:{search}", bin.display()))
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("RECODE_HOME", home.join("state"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        // The dashboard still prints a reminder after the link. Keep the pipe open
        // with the child when the reader goes out of scope.
        let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
        let link = loop {
            let line = timeout(WAIT, lines.next_line()).await.unwrap().unwrap();
            let line = line.expect("the dashboard says where it is");
            if let Some(at) = line.find("http://") {
                break line[at..].trim().to_owned();
            }
        };
        let (origin, token) = link.split_once("/#").unwrap();
        Self {
            origin: origin.to_owned(),
            token: token.to_owned(),
            project,
            top,
            _child: child,
        }
    }

    async fn call(&self, path: &str, body: Option<Value>) -> (u16, Value) {
        let client = reqwest::Client::new();
        let address = format!("{}/api/{path}", self.origin);
        let request = match body {
            Some(body) => client.post(address).json(&body),
            None => client.get(address),
        };
        let request = request
            .bearer_auth(&self.token)
            .header("Origin", &self.origin);
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    /// A thread with its own worktree that has ended, and that folder.
    async fn thread(&self, title: &str) -> (Value, PathBuf) {
        let asked = json!({"prompt": "Look around", "title": title, "isolated_worktree": true, "strategy": "single"});
        let (status, made) = self.call("threads", Some(asked)).await;
        assert_eq!(status, 200, "{made}");
        let id = &made["thread"]["id"];
        let ended = async {
            loop {
                let (_, list) = self.call("threads", None).await;
                let threads = list["threads"].as_array().unwrap();
                let thread = threads.iter().find(|thread| thread["id"] == *id).unwrap();
                if thread["status"] != "running" {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(WAIT, ended).await.unwrap();
        let thread = made["thread"].clone();
        let folder = PathBuf::from(thread["worktree_path"].as_str().unwrap());
        (thread, folder)
    }

    /// The commit of `branch` in the bare repository `name`.
    fn there(&self, name: &str, branch: &str) -> String {
        let format = "--format=%(objectname)";
        let branch = format!("refs/heads/{branch}");
        let bare = self.top.path().join(name);
        git(self.top.path(), &bare, &["for-each-ref", format, &branch])
    }
}

fn git(home: &Path, folder: &Path, args: &[&str]) -> String {
    let output = Plain::new("git")
        .current_dir(folder)
        .args(args)
        .env("HOME", home)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {error}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn key() -> String {
    format!("sk-ant-api03-{}", "A".repeat(48))
}

/// The claims `{"role":"anon"}` and `{"role":"service_role"}` of a token.
const ANON: &str = "eyJyb2xlIjoiYW5vbiJ9";
const SERVICE_ROLE: &str = "eyJyb2xlIjoic2VydmljZV9yb2xlIn0";

fn database_key(claims: &str) -> String {
    ["eyJhbGciOiJIUzI1NiJ9", claims, "c2lnbmF0dXJl"].join(".")
}

/// A request for a GitHub page whose database has this key.
fn page(key: &str) -> Value {
    let database = json!({"url": "https://db.example.invalid", "token": key});
    json!({"provider": "github_pages", "slug": "board", "cloud_db": database})
}

/// `request` again, with the person's word for what `answer` asks.
fn agreed(request: &Value, answer: &Value) -> Value {
    let mut request = request.clone();
    request["confirm_public_keys"] = answer["confirm"].clone();
    request
}

#[tokio::test]
async fn a_thread_with_a_key_in_it_gets_no_pull_request_and_is_not_pushed() {
    let app = App::start().await;
    let (thread, copy) = app.thread("Look around").await;
    let id = thread["id"].as_str().unwrap();
    let branch = thread["branch"].as_str().unwrap();
    assert!(branch.starts_with("recode/"), "{thread}");
    let open = format!("threads/{id}/pr");

    fs::write(copy.join("notes.txt"), "nothing in it\n").unwrap();
    let (status, answer) = app.call(&open, Some(json!({}))).await;
    assert_eq!(status, 200, "{answer}");
    let clean = app.there("origin.git", branch);
    assert!(!clean.is_empty(), "the branch is there");

    fs::write(copy.join("config.js"), format!("const k = '{}';\n", key())).unwrap();
    let (status, answer) = app.call(&open, Some(json!({}))).await;
    assert_eq!(status, 400, "{answer}");
    let error = answer["error"].as_str().unwrap();
    assert!(error.contains("nothing was pushed"), "{error}");
    assert!(error.contains("config.js"), "{error}");
    assert!(!error.contains(&key()), "{error}");
    assert_eq!(app.there("origin.git", branch), clean);
}

#[tokio::test]
async fn a_pull_request_with_a_key_in_its_text_is_not_opened() {
    let app = App::start().await;
    let opened = app.top.path().join("opened");
    let title = format!("Use {}", key());
    let (thread, copy) = app.thread(&title).await;
    fs::write(copy.join("notes.txt"), "nothing in it\n").unwrap();
    let head = git(app.top.path(), &copy, &["rev-parse", "HEAD"]);
    let of_thread = format!("threads/{}/pr", thread["id"].as_str().unwrap());
    git(
        app.top.path(),
        &app.project,
        &["switch", "-q", "-c", "work"],
    );
    let of_project = "changes/pr-create".to_owned();
    let in_title = json!({"title": title});
    let in_text = json!({"title": "Work", "body": title});

    for (path, body, place) in [
        (&of_thread, json!({}), "the title of the pull request"),
        (&of_project, in_title, "the title of the pull request"),
        (&of_project, in_text, "the text of the pull request"),
    ] {
        let (status, answer) = app.call(path, Some(body)).await;
        assert_eq!(status, 400, "{answer}");
        assert_eq!(answer["code"], "outgoing_credential");
        let error = answer["error"].as_str().unwrap();
        assert!(error.contains("nothing was sent"), "{error}");
        assert!(error.contains(place), "{error}");
        assert!(!error.contains(&key()), "{error}");
    }
    assert!(!opened.exists());
    // Nothing was made for it either.
    assert_eq!(git(app.top.path(), &copy, &["rev-parse", "HEAD"]), head);
    let branch = thread["branch"].as_str().unwrap();
    assert_eq!(app.there("origin.git", branch), "");

    let clean = json!({"title": "Work"});
    let (status, answer) = app.call(&of_project, Some(clean)).await;
    assert_eq!(status, 200, "{answer}");
    assert!(opened.exists());
}

#[tokio::test]
async fn a_page_with_a_key_in_its_title_is_not_published() {
    let app = App::start().await;
    let title = format!("Board {}", key());
    let request = json!({"provider": "github_pages", "slug": "board", "title": title});
    let (status, answer) = app.call("ship/deploy-public", Some(request)).await;
    assert_eq!(status, 502, "{answer}");
    let error = answer["message"].as_str().unwrap();
    assert!(error.contains("the title of the app"), "{error}");
    assert!(!answer.to_string().contains(&key()), "{answer}");
    assert!(!app.top.path().join("made").exists());
    assert_eq!(app.there("pages.git", "gh-pages"), "");
}

#[tokio::test]
async fn github_pages_gets_what_was_looked_at_and_the_public_key_of_the_database() {
    let app = App::start().await;
    let deploy = "ship/deploy-public";
    // The key of the app's database is given to be in the page.
    let clean = page(&database_key(ANON));
    let (status, answer) = app.call(deploy, Some(clean.clone())).await;
    assert_eq!(status, 200, "{answer}");
    let pushed = app.there("pages.git", "gh-pages");
    assert!(!pushed.is_empty(), "the page is there");

    // Leave to go on after the first look is no leave to push.
    fs::write(app.project.join("app.js"), format!("start('{}')\n", key())).unwrap();
    let request =
        json!({"provider": "github_pages", "slug": "board", "allow_secret_override": true});
    let (status, answer) = app.call(deploy, Some(request)).await;
    assert_ne!(status, 200, "{answer}");
    let error = answer["message"].as_str().unwrap();
    assert!(error.contains("Nothing was published"), "{error}");
    assert!(error.contains("app.js"), "{error}");
    assert!(error.contains("publish again"), "{error}");
    assert!(!error.contains("git yourself"), "{error}");
    assert!(!error.contains(&key()), "{error}");
    assert_eq!(app.there("pages.git", "gh-pages"), pushed);

    // In the app's own files the public key is asked about, once.
    let text = format!("start('{}')\n", database_key(ANON));
    fs::write(app.project.join("app.js"), &text).unwrap();
    let (status, answer) = app.call(deploy, Some(clean.clone())).await;
    assert_eq!(status, 409, "{answer}");
    assert_eq!(answer["error"], "public_token_unconfirmed");
    let question = answer["message"].as_str().unwrap();
    assert!(question.contains("`app.js`"), "{question}");
    assert!(question.contains("without signing in"), "{question}");
    assert!(!question.contains(&database_key(ANON)), "{question}");
    assert_eq!(app.there("pages.git", "gh-pages"), pushed);
    let (status, answer) = app.call(deploy, Some(agreed(&clean, &answer))).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = app.call(deploy, Some(clean.clone())).await;
    assert_eq!(status, 200, "{answer}");
    let pushed = app.there("pages.git", "gh-pages");

    // That is no leave for anything else in that file.
    let more = format!("{text}const API_TOKEN = 'hunter2';\n");
    fs::write(app.project.join("app.js"), more).unwrap();
    let mut request = clean;
    request["allow_secret_override"] = json!(true);
    let (status, answer) = app.call(deploy, Some(request)).await;
    assert_eq!(status, 502, "{answer}");
    let error = answer["message"].as_str().unwrap();
    assert!(error.contains("app.js: 1 credential"), "{error}");
    assert_eq!(app.there("pages.git", "gh-pages"), pushed);
}

#[tokio::test]
async fn a_page_with_a_key_in_it_leaves_no_repository_behind() {
    let app = App::start().await;
    let made = app.top.path().join("made");
    fs::write(app.project.join("app.js"), format!("start('{}')\n", key())).unwrap();
    let request =
        json!({"provider": "github_pages", "slug": "board", "allow_secret_override": true});
    let (status, answer) = app.call("ship/deploy-public", Some(request.clone())).await;
    assert_eq!(status, 502, "{answer}");
    assert!(!made.exists(), "a repository was made: {answer}");
    assert_eq!(app.there("pages.git", "gh-pages"), "");

    fs::write(app.project.join("app.js"), "start()\n").unwrap();
    let (status, answer) = app.call("ship/deploy-public", Some(request)).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(fs::read_to_string(made).unwrap(), "someone/board\n");
    assert_ne!(app.there("pages.git", "gh-pages"), "");
}

#[tokio::test]
async fn a_secret_key_of_the_database_is_not_published() {
    let app = App::start().await;
    let secret = ["sb", "secret", "0123456789abcdef"].join("_");
    for key in [database_key(SERVICE_ROLE), secret] {
        let (status, answer) = app.call("ship/deploy-public", Some(page(&key))).await;
        assert_eq!(status, 400, "{answer}");
        let error = answer["message"].as_str().unwrap();
        assert!(error.contains("`anon` key"), "{error}");
        assert!(error.contains("sb_publishable_"), "{error}");
        assert!(!answer.to_string().contains(&key), "{answer}");
    }
    assert!(!app.top.path().join("made").exists());
    assert_eq!(app.there("pages.git", "gh-pages"), "");
}

#[tokio::test]
async fn a_token_of_the_database_is_published_once_the_person_agreed_to_that_token() {
    let app = App::start().await;
    let deploy = "ship/deploy-public";
    let asked = page("a-token-of-a-worker");
    let (status, answer) = app.call(deploy, Some(asked.clone())).await;
    assert_eq!(status, 409, "{answer}");
    assert_eq!(answer["error"], "public_token_unconfirmed");
    let question = answer["message"].as_str().unwrap();
    for part in ["https://db.example.invalid", "read, add, change and delete"] {
        assert!(question.contains(part), "{question}");
    }
    assert!(
        !answer.to_string().contains("a-token-of-a-worker"),
        "{answer}"
    );
    assert!(!app.top.path().join("made").exists());

    // The way around the first look is no answer to this.
    let mut around = asked.clone();
    around["allow_secret_override"] = json!(true);
    let (status, answer) = app.call(deploy, Some(around)).await;
    assert_eq!(status, 409, "{answer}");

    let yes = agreed(&asked, &answer);
    let (status, answer) = app.call(deploy, Some(yes)).await;
    assert_eq!(status, 200, "{answer}");
    let pushed = app.there("pages.git", "gh-pages");
    assert_ne!(pushed, "");
    let (status, answer) = app.call(deploy, Some(asked.clone())).await;
    assert_eq!(status, 200, "{answer}");

    // The token in another file was not agreed to, and neither was another token.
    let leak = "const API_TOKEN = 'a-token-of-a-worker';\n";
    fs::write(app.project.join("app.js"), leak).unwrap();
    let mut around = asked;
    around["allow_secret_override"] = json!(true);
    let (status, answer) = app.call(deploy, Some(around)).await;
    assert_eq!(status, 502, "{answer}");
    let error = answer["message"].as_str().unwrap();
    assert!(error.contains("app.js: 1 credential"), "{error}");
    assert!(!error.contains("recode-app-sdk.js"), "{error}");
    fs::remove_file(app.project.join("app.js")).unwrap();
    let other = page("another-token-of-a-worker");
    let (status, answer) = app.call(deploy, Some(other)).await;
    assert_eq!(status, 409, "{answer}");
}
