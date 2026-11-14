use recode_agent::Agent;
use recode_core::paths::Dirs;
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use std::fs;
use std::path::Path;
use std::sync::Arc;

#[allow(dead_code)]
#[path = "../../recode-llm/tests/it/common.rs"]
mod test_server;

fn dirs(root: &Path) -> Dirs {
    Dirs {
        home: root.to_path_buf(),
        config: root.join("config"),
        data: root.join("data"),
        cache: root.join("cache"),
    }
}

#[tokio::test]
async fn initial_guidance_is_redacted_and_mentions_are_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(dir.path().join("private.txt"), "private outside content").unwrap();
    fs::write(
        project.join("AGENTS.md"),
        "Use project conventions.\n@../private.txt\nAPI_TOKEN=abcdefghijklmnopqrstuvwx\n",
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &project, dir.path()).unwrap();
    let warnings = agent.load_initial_guidance(dirs(dir.path())).await.unwrap();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.contains("not followed"))
    );
    assert!(warnings.iter().any(|warning| warning.contains("redacted")));
    agent.turn("Inspect the project", |_| {}).await.unwrap();
    let request = &provider.requests()[0];
    assert_eq!(request.messages.len(), 2);
    let guidance = request.messages[1].text();
    assert!(guidance.contains("Use project conventions"));
    assert!(guidance.contains("[REDACTED:"));
    assert!(!guidance.contains("abcdefghijklmnopqrstuvwx"));
    assert!(!guidance.contains("private outside content"));
}

#[tokio::test]
async fn resumed_conversation_keeps_its_original_guidance_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let path = project.join("AGENTS.md");
    fs::write(&path, "The first instruction.").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut first = Agent::new(provider, "model", &project, dir.path()).unwrap();
    let take = first.attach_store(store.clone(), None).await.unwrap();
    first.load_initial_guidance(dirs(dir.path())).await.unwrap();
    first.turn("Start", |_| {}).await.unwrap();
    fs::write(&path, "A changed instruction.").unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Continued.")],
    ));
    let mut resumed = Agent::new(provider.clone(), "model", &project, dir.path()).unwrap();
    resumed
        .attach_store(store, Some(take.to_string()))
        .await
        .unwrap();
    resumed
        .load_initial_guidance(dirs(dir.path()))
        .await
        .unwrap();
    resumed.turn("Continue", |_| {}).await.unwrap();
    let messages = &provider.requests()[0].messages;
    assert_eq!(messages.len(), 4);
    assert!(messages[1].text().contains("The first instruction."));
    assert!(!format!("{messages:?}").contains("A changed instruction."));
}

#[tokio::test]
async fn an_empty_guidance_snapshot_also_stays_fixed_when_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut first = Agent::new(provider, "model", &project, dir.path()).unwrap();
    let take = first.attach_store(store.clone(), None).await.unwrap();
    first.load_initial_guidance(dirs(dir.path())).await.unwrap();
    first.turn("Start", |_| {}).await.unwrap();
    fs::write(project.join("AGENTS.md"), "An instruction added later.").unwrap();

    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Continued.")],
    ));
    let mut resumed = Agent::new(provider.clone(), "model", &project, dir.path()).unwrap();
    resumed
        .attach_store(store, Some(take.to_string()))
        .await
        .unwrap();
    resumed
        .load_initial_guidance(dirs(dir.path()))
        .await
        .unwrap();
    resumed.turn("Continue", |_| {}).await.unwrap();
    assert!(!format!("{:?}", provider.requests()).contains("An instruction added later."));
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_guidance_file_is_not_sent_to_the_model() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    let private = dir.path().join("private.txt");
    fs::write(&private, "ordinary private information").unwrap();
    symlink(&private, project.join("AGENTS.md")).unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "model", &project, dir.path()).unwrap();
    let warnings = agent.load_initial_guidance(dirs(dir.path())).await.unwrap();
    assert!(warnings.iter().any(|warning| warning.contains("symlink")));
    agent.turn("Start", |_| {}).await.unwrap();
    assert!(!format!("{:?}", provider.requests()).contains("ordinary private information"));
}

#[tokio::test]
async fn anthropic_receives_project_guidance_as_user_content() {
    use recode_core::config::ConnectionKind;
    use recode_llm::{AnthropicProvider, ConnectionSpec, HttpOptions};
    use test_server::{Reply, TestServer};

    let response = include_bytes!("../../recode-llm/tests/fixtures/anthropic/text_only.sse");
    let server = TestServer::start(vec![Reply::sse(response, 31)]).await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("AGENTS.md"), "Use the project's conventions.").unwrap();
    let spec = ConnectionSpec::new("anthropic", ConnectionKind::Anthropic, server.url())
        .with_key("ANTHROPIC_API_KEY", Some("test-key"));
    let provider = Arc::new(AnthropicProvider::new(spec, &HttpOptions::default()).unwrap());
    let mut agent = Agent::new(provider, "claude-sonnet-5-5", &project, dir.path()).unwrap();
    agent.load_initial_guidance(dirs(dir.path())).await.unwrap();
    agent.turn("Inspect the project", |_| {}).await.unwrap();

    let request = server.requests()[0].json();
    let messages = request["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .all(|message| message["role"] == "user" || message["role"] == "assistant")
    );
    assert!(
        messages[0]["content"]
            .to_string()
            .contains("Use the project's conventions.")
    );
}
