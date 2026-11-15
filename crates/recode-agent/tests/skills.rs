#![cfg(unix)]

use recode_agent::{Agent, Update};
use recode_llm::{MockProvider, MockStep};
use recode_store::Store;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn write_skill(root: &Path, dir: &str, name: &str, body: &str) -> PathBuf {
    let relative = PathBuf::from(dir).join("SKILL.md");
    let path = root.join(&relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        format!("---\nname: {name}\ndescription: Review project changes\n---\n{body}"),
    )
    .unwrap();
    relative
}

#[tokio::test]
async fn selected_skill_is_listed_and_loaded_on_demand_from_a_redacted_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let secret = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let path = write_skill(
        dir.path(),
        ".agents/skills/review",
        "review",
        &format!("ORIGINAL-SKILL {secret}. Inspect {{baseDir}}; request: $ARGUMENTS."),
    );
    let document = fs::read_to_string(dir.path().join(&path)).unwrap();
    fs::write(
        dir.path().join(&path),
        document.replace(
            "description: Review project changes",
            &format!("description: Review project changes {secret}"),
        ),
    )
    .unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("list_riffs", json!({})),
            MockStep::tool(
                "load_riff",
                json!({"name":"review", "arguments":"issue-42"}),
            ),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.select_skills(vec![path.clone()]).await.unwrap();
    fs::write(dir.path().join(path), "replaced after selection").unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let take = agent.attach_store(store.clone(), None).await.unwrap();
    let mut results = Vec::new();
    agent
        .turn("Review", |event| {
            if let Update::ToolResult(output) = event {
                results.push(output.text());
            }
        })
        .await
        .unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "list_riffs")
    );
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == "load_riff")
    );
    assert!(!format!("{:?}", requests[0]).contains("ORIGINAL-SKILL"));
    assert!(!format!("{:?}", requests[1].messages).contains("ORIGINAL-SKILL"));
    assert!(results[0].contains("Review project changes"));
    assert!(results[0].contains("[REDACTED:"));
    assert!(!results[0].contains(&secret));
    assert!(results[1].contains("ORIGINAL-SKILL"));
    assert!(results[1].contains(".agents/skills/review"));
    assert!(results[1].contains("issue-42"));
    assert!(results[1].contains("[REDACTED:"));
    assert!(!results[1].contains("replaced after selection"));
    let all = format!("{:?} {:?}", requests, store.messages(&take).unwrap());
    assert!(!all.contains(&secret));
    assert!(all.contains("ORIGINAL-SKILL"));
}

#[tokio::test]
async fn no_skill_tools_are_offered_without_explicit_selection() {
    let dir = tempfile::tempdir().unwrap();
    write_skill(
        dir.path(),
        ".agents/skills/review",
        "review",
        "Hidden body.",
    );
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
    agent.turn("Review", |_| {}).await.unwrap();
    assert!(
        provider.requests()[0]
            .tools
            .iter()
            .all(|tool| tool.name != "list_riffs" && tool.name != "load_riff")
    );
    assert!(!format!("{:?}", provider.requests()).contains("Hidden body"));
}

#[tokio::test]
async fn replacing_the_project_root_with_a_symlink_does_not_select_outside_content() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let skill = write_skill(outside.path(), "skills/demo", "demo", "Outside body.");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Never.")],
    ));
    let mut agent = Agent::new(provider.clone(), "mock", &root, temp.path()).unwrap();
    fs::rename(&root, temp.path().join("original-project")).unwrap();
    symlink(outside.path(), &root).unwrap();
    assert!(agent.select_skills(vec![skill]).await.is_err());
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test]
async fn unsafe_paths_duplicates_and_invalid_documents_fail_before_a_model_request() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let good = write_skill(dir.path(), "skills/good", "good", "Good body.");
    let duplicate = write_skill(dir.path(), "skills/duplicate", "good", "Duplicate.");
    let duplicate_second = write_skill(
        dir.path(),
        "skills/duplicate-second",
        "good",
        "Duplicate too.",
    );
    let bad = write_skill(dir.path(), "skills/bad", "bad", "Body.");
    let unsupported = write_skill(dir.path(), "skills/unsupported", "unsupported", "Body.");
    fs::write(
        dir.path().join(&unsupported),
        "---\nname: unsupported\ndescription: invalid\nallowed-tools: [Read]\n---\nBody",
    )
    .unwrap();
    let secret_name = format!("sk-{}", "abcdefghijklmnopqrstuvwxyz0123456789");
    let credential_name = write_skill(dir.path(), "skills/credential", &secret_name, "Body.");
    fs::write(
        dir.path().join(&bad),
        "---\nname: a\nname: b\ndescription: duplicate\n---\nBody",
    )
    .unwrap();
    let big = write_skill(dir.path(), "skills/big", "big", &"x".repeat(64 * 1024));
    let outside_skill = write_skill(outside.path(), "foreign", "foreign", "Outside data.");
    fs::create_dir_all(dir.path().join("skills/link")).unwrap();
    symlink(
        outside.path().join(outside_skill),
        dir.path().join("skills/link/SKILL.md"),
    )
    .unwrap();
    symlink(outside.path(), dir.path().join("directory-link")).unwrap();
    fs::create_dir_all(dir.path().join("skills/hard")).unwrap();
    fs::hard_link(
        dir.path().join(&good),
        dir.path().join("skills/hard/SKILL.md"),
    )
    .unwrap();

    for paths in [
        vec![PathBuf::from("../foreign/SKILL.md")],
        vec![PathBuf::from("skills/link/SKILL.md")],
        vec![PathBuf::from("directory-link/foreign/SKILL.md")],
        vec![PathBuf::from("skills/hard/SKILL.md")],
        vec![bad],
        vec![unsupported],
        vec![credential_name],
        vec![big],
        vec![duplicate, duplicate_second],
    ] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![MockStep::text("Never.")],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        assert!(agent.select_skills(paths).await.is_err());
        assert_eq!(provider.request_count(), 0);
        assert!(
            agent
                .offered_tool_names()
                .unwrap()
                .iter()
                .all(|name| name != "load_riff")
        );
    }
}

#[tokio::test]
async fn loading_a_skill_does_not_start_a_bundled_program() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_skill(
        dir.path(),
        "skills/demo",
        "demo",
        "Run scripts/example.sh if appropriate.",
    );
    let program = dir.path().join("skills/demo/scripts/example.sh");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(&program, "#!/bin/sh\ntouch SHOULD-NOT-EXIST\n").unwrap();
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("load_riff", json!({"name":"demo"})),
            MockStep::text("Done."),
        ],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.select_skills(vec![path]).await.unwrap();
    agent.turn("Inspect", |_| {}).await.unwrap();
    assert!(!dir.path().join("SHOULD-NOT-EXIST").exists());
}

#[tokio::test]
async fn selected_skills_cannot_be_reselected_on_a_resumed_take() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_skill(dir.path(), "skills/demo", "demo", "Body.");
    let provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![MockStep::text("Done.")],
    ));
    let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
    agent.select_skills(vec![path]).await.unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    assert!(
        agent
            .attach_store(store, Some("any-take".into()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn selection_enforces_count_and_aggregate_limits_before_a_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for index in 0..5 {
        paths.push(write_skill(
            dir.path(),
            &format!("skills/item-{index}"),
            &format!("item-{index}"),
            &"x".repeat(60 * 1024),
        ));
    }
    for selected in [paths.clone(), vec![paths[0].clone(); 9]] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![MockStep::text("Never.")],
        ));
        let mut agent = Agent::new(provider.clone(), "mock", dir.path(), dir.path()).unwrap();
        assert!(agent.select_skills(selected).await.is_err());
        assert_eq!(provider.request_count(), 0);
    }
}

#[tokio::test]
async fn invalid_skill_tool_requests_return_errors_without_loading_other_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_skill(dir.path(), "skills/demo", "demo", "Body.");
    for (tool, input) in [
        ("list_riffs", json!({"unexpected":true})),
        ("load_riff", json!({"name":"not-selected"})),
        (
            "load_riff",
            json!({"name":"demo", "arguments":"x".repeat(1025)}),
        ),
        ("load_riff", json!({"name":"demo", "arguments":null})),
        ("load_riff", json!({"name":"demo", "unexpected":true})),
    ] {
        let provider = Arc::new(MockProvider::with_steps(
            "mock",
            vec![MockStep::tool(tool, input), MockStep::text("Done.")],
        ));
        let mut agent = Agent::new(provider, "mock", dir.path(), dir.path()).unwrap();
        agent.select_skills(vec![path.clone()]).await.unwrap();
        let mut errors = Vec::new();
        agent
            .turn("Inspect", |event| {
                if let Update::ToolResult(output) = event {
                    errors.push(output.is_error);
                }
            })
            .await
            .unwrap();
        assert_eq!(errors, [true]);
    }
}
