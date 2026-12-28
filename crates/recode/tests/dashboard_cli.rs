use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{io::Write as _, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};
use tokio_tungstenite::tungstenite::{
    Message,
    client::IntoClientRequest,
    http::{HeaderValue, header},
};

#[tokio::test]
async fn dashboard_starts_with_default_model_when_no_flags_given() {
    let project = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("dashboard")
        .arg("--port")
        .arg("0")
        .current_dir(project.path())
        .env_clear()
        .env("HOME", project.path())
        .env("RECODE_HOME", project.path().join("state"))
        .env("RECODE_PRESS_AUTOSTART", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut link = None;
    for _ in 0..10 {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(10), output.read_line(&mut line))
            .await
            .expect("timed out waiting for dashboard URL")
            .unwrap();
        if read == 0 {
            break;
        }
        if let Ok(parsed) = url::Url::parse(line.trim()) {
            link = Some(parsed);
            break;
        }
    }

    let _ = child.kill().await;
    let _ = child.wait().await;

    let link = link.expect("expected dashboard listener URL on stdout");
    assert_eq!(link.host_str(), Some("127.0.0.1"));
    assert!(link.port().is_some());
    // The Pressings server outlives the dashboard by design, so one started for this temporary
    // home would keep running after the test. The dashboard starts it before printing the link.
    assert!(
        !project
            .path()
            .join("state/data/pressings/server.json")
            .exists(),
        "the test started a Pressings server that outlives it"
    );
}

/// What can be read without a browser is still checked.
#[cfg(unix)]
#[tokio::test]
async fn a_page_check_says_why_the_browser_did_not_show_the_page() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let page = "<!doctype html><title>Board</title><h1>Internal Server Error</h1>";
    std::fs::write(project.join("index.html"), page).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-ask-choice.json");
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(["dashboard", "--port", "0", "--project"])
        .arg(&project)
        .arg("--mock")
        .arg(mock)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("state"))
        .env("RECODE_PRESS_AUTOSTART", "0")
        .env("RECODE_CHROME_BIN", "/usr/bin/false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let link = async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Ok(link) = url::Url::parse(line.trim()) {
                return link;
            }
        }
        panic!("the dashboard gives no address");
    };
    let link = timeout(Duration::from_secs(20), link).await.unwrap();
    let origin = format!("http://127.0.0.1:{}", link.port().unwrap());
    let checked = reqwest::Client::new()
        .post(format!("{origin}/api/visual/audit"))
        .bearer_auth(link.fragment().unwrap())
        .header("Origin", &origin)
        .json(&json!({"synthesize": false}))
        .send();
    let answer: Value = checked.await.unwrap().json().await.unwrap();
    assert_eq!(answer["browser_captured"], false, "{answer}");
    assert_eq!(answer["screenshot_path"], Value::Null, "{answer}");
    let findings = answer["findings"].to_string();
    let why = "The browser did not show the page: the browser has ended";
    assert!(findings.contains(why), "{findings}");
    assert!(findings.contains("internal server error"), "{findings}");
}

#[test]
fn demo_rejects_project_and_model_overrides() {
    let home = tempfile::tempdir().unwrap();
    for args in [["--project", "."], ["--model", "example"]] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_recode"))
            .arg("dashboard")
            .arg("--demo")
            .args(args)
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn editor_context_rejects_sensitive_paths_without_echoing_contents() {
    let project = tempfile::tempdir().unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/mock-ask-choice.json")
        .canonicalize()
        .unwrap();
    let secret = ["AKIA", "1111111111111111"].concat();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("dashboard")
        .arg("--project")
        .arg(project.path())
        .arg("--mock")
        .arg(mock)
        .arg("--editor-context-stdin")
        .current_dir(project.path())
        .env_clear()
        .env("HOME", project.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = json!({"format":"recode-editor-context@v1", "path":".env",
        "text":secret, "first_line":1, "last_line":1, "unsaved":false});
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{input}").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains(&secret));
}

async fn receive(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    loop {
        let message = timeout(Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

fn request(
    url: &str,
    origin: &str,
    token: &str,
) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let mut request = url.into_client_request().unwrap();
    request
        .headers_mut()
        .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    request.headers_mut().insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_str(&format!("recode-v1.{token}")).unwrap(),
    );
    request
}

#[tokio::test]
async fn dashboard_authenticates_one_client_and_can_deny_an_edit() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("a.txt"), "first and third\n").unwrap();
    std::fs::write(project.path().join("b.txt"), "second\n").unwrap();
    // The person's own settings choose to be asked; without them the dashboard would not ask.
    let config = project.path().join("state/config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.json"), r#"{"gate":{"mode":"ask"}}"#).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/mock-multifile-edit.json")
        .canonicalize()
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("dashboard")
        .arg("--project")
        .arg(project.path())
        .arg("--mock")
        .arg(mock)
        .current_dir(project.path())
        .env_clear()
        .env("HOME", project.path())
        .env("RECODE_HOME", project.path().join("state"))
        .env("RECODE_MODEL", "configured-but-unused-with-mock")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    timeout(Duration::from_secs(10), output.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    line.clear();
    timeout(Duration::from_secs(10), output.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let link = url::Url::parse(line.trim()).unwrap();
    let token = link.fragment().unwrap();
    let origin = format!("http://127.0.0.1:{}", link.port().unwrap());
    let ws_url = format!("ws://127.0.0.1:{}/session", link.port().unwrap());

    let wrong_origin =
        tokio_tungstenite::connect_async(request(&ws_url, "https://elsewhere.invalid", token))
            .await;
    assert!(
        matches!(wrong_origin, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == 403)
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request(&ws_url, &origin, token))
        .await
        .unwrap();
    let ready = receive(&mut socket).await;
    assert_eq!(ready["format"], "recode-dashboard@v2");
    assert_eq!(ready["subtype"], "ready");
    assert_eq!(
        ready["project"],
        project.path().canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(ready["mode"], "mock");
    assert_eq!(ready["provider_verified"], false);
    assert_eq!(ready["gate"], "ask");
    assert_eq!(ready["booth"], "required");
    let second = tokio_tungstenite::connect_async(request(&ws_url, &origin, token)).await;
    assert!(
        matches!(second, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == 409)
    );

    socket
        .send(Message::Text(
            json!({"type":"user","message":{"content":"Update both files"}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let question_id = loop {
        let event = receive(&mut socket).await;
        if event["type"] == "system" && event["subtype"] == "ask" {
            assert_eq!(event["question"]["options"], json!(["Allow once", "Deny"]));
            assert!(
                event["question"]["detail"]
                    .as_str()
                    .unwrap()
                    .contains("a.txt")
            );
            break event["id"].as_str().unwrap().to_owned();
        }
    };
    socket
        .send(Message::Text(
            json!({"type":"answer", "id":question_id, "value":"Deny"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let mut saw_reply = false;
    loop {
        let event = receive(&mut socket).await;
        if event["type"] == "assistant"
            && event
                .to_string()
                .contains("scripted multi-file edit finished")
        {
            saw_reply = true;
        }
        if event["type"] == "system" && event["subtype"] == "idle" {
            break;
        }
    }
    assert!(saw_reply);
    assert_eq!(
        std::fs::read_to_string(project.path().join("a.txt")).unwrap(),
        "first and third\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.path().join("b.txt")).unwrap(),
        "second\n"
    );
    socket
        .send(Message::Text(
            json!({"type":"shutdown_after_turn"}).to_string().into(),
        ))
        .await
        .unwrap();
    loop {
        let event = receive(&mut socket).await;
        if event["type"] == "result" {
            assert_eq!(event["is_error"], false);
            break;
        }
    }
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
