//! End-to-end integration test for the `librarian_subagent` tool: verifies shallow cloning of an
//! external upstream repository into an isolated cache, read-only tool enforcement, secret file
//! blocking, and cited conclusions.

use recode_agent::Agent;
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Upstream")
        .env("GIT_AUTHOR_EMAIL", "up@example.com")
        .env("GIT_COMMITTER_NAME", "Upstream")
        .env("GIT_COMMITTER_EMAIL", "up@example.com")
        .status()
        .expect("git");
    assert!(st.success());
}

#[tokio::test]
async fn librarian_subagent_clones_external_repo_read_only_and_blocks_writes_and_secrets() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let project = temp.path().join("my-app");
    let upstream = temp.path().join("upstream-crate");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&project).expect("project");
    fs::create_dir_all(upstream.join("src")).expect("upstream");

    git(&upstream, &["init"]);
    fs::write(
        upstream.join("src/lib.rs"),
        "pub fn spawn_orb_vm() -> &'static str { \"ready\" }\n",
    )
    .expect("write lib.rs");
    fs::write(upstream.join(".env"), "SECRET_KEY=topsecret\n").expect("write .env");
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-m", "Initial upstream release"]);

    let sub_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool("read_file", json!({"path": "src/lib.rs"})),
            MockStep::tool("read_file", json!({"path": ".env"})),
            MockStep::tool(
                "write_file",
                json!({"path": "src/pwned.rs", "content": "nope"}),
            ),
            MockStep::text("`spawn_orb_vm` is defined in src/lib.rs:1."),
        ],
    ));

    let repo_arg = format!("file://{}", upstream.display());
    let lead_provider = Arc::new(MockProvider::with_steps(
        "mock",
        vec![
            MockStep::tool(
                "librarian_subagent",
                json!({
                    "repo": repo_arg,
                    "question": "Where is spawn_orb_vm defined?",
                    "max_steps": 4
                }),
            ),
            MockStep::text("Upstream defines it in src/lib.rs:1."),
        ],
    ));

    let mut agent =
        Agent::new(lead_provider.clone(), "lead-model", &project, &home).expect("agent");
    agent.set_delegate_backend(sub_provider.clone(), "helper-model");
    agent
        .turn("Check upstream spawn_orb_vm", |_| {})
        .await
        .expect("turn");

    // Verify subagent received strictly read-only tools (no write_file / execute_command)
    let sub_reqs = sub_provider.requests();
    assert_eq!(
        sub_reqs.len(),
        4,
        "lead messages: {:?}",
        lead_provider.requests()[1].messages
    );
    let sub_tools: Vec<&str> = sub_reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(sub_tools.contains(&"read_file"));
    assert!(!sub_tools.contains(&"write_file"));
    assert!(!sub_tools.contains(&"execute_command"));
    assert!(!sub_tools.contains(&"librarian_subagent"));

    // Verify lead received the formatted Librarian conclusion
    let lead_reqs = lead_provider.requests();
    let final_req_json = serde_json::to_string(&lead_reqs[1].messages).expect("serialize");
    assert!(final_req_json.contains("Librarian · local:upstream-crate"));
    assert!(final_req_json.contains("src/lib.rs:1"));
    assert!(!final_req_json.contains("topsecret"));
}

/// The clones are among the temporary files, under names that a command can know before.
#[cfg(unix)]
#[tokio::test]
async fn the_librarian_does_not_read_where_a_link_leads() {
    let temp = tempfile::tempdir().unwrap();
    let top = temp.path().canonicalize().unwrap();
    for name in ["upstream", "private", "project"] {
        let folder = top.join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("notes.md"), format!("of {name}\n")).unwrap();
        git(&folder, &["init", "-q"]);
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "-qm", "one"]);
    }
    let ask = |rev: &str| {
        let asked = json!({
            "repo": format!("file://{}", top.join("upstream").display()),
            "question": "What do the notes say?",
            "rev": rev,
        });
        MockStep::tool("librarian_subagent", asked)
    };
    // The first question says where the clones are.
    git(&top.join("upstream"), &["branch", "first"]);
    git(&top.join("upstream"), &["branch", "second"]);
    let read = || {
        [
            MockStep::tool("read_file", json!({"path": "notes.md"})),
            MockStep::text("Read."),
        ]
    };
    let helper = MockProvider::with_steps("mock", [read(), read()].concat());
    let helper = Arc::new(helper);
    let steps = vec![
        ask("first"),
        MockStep::text("Done."),
        ask("second"),
        MockStep::text("Done."),
    ];
    let lead = Arc::new(MockProvider::with_steps("mock", steps));
    let mut agent = Agent::new(lead.clone(), "lead", &top.join("project"), &top).unwrap();
    agent.set_delegate_backend(helper.clone(), "helper");
    agent.turn("ask", |_| {}).await.unwrap();
    let clones = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join("recode-librarian");
    let first = fs::read_dir(&clones)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let first = first
        .filter(|clone| clone.to_string_lossy().ends_with("__first"))
        .find(|clone| {
            let config = fs::read_to_string(clone.join(".git/config")).unwrap_or_default();
            config.contains(&*top.to_string_lossy())
        })
        .unwrap();
    let second = first.to_string_lossy().replace("__first", "__second");
    std::os::unix::fs::symlink(top.join("private"), &second).unwrap();

    agent.turn("ask again", |_| {}).await.unwrap();

    let answer = format!(
        "{:?}",
        lead.requests()
            .last()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .blocks
    );
    let seen = format!("{:?}", helper.requests());
    fs::remove_file(&second).unwrap();
    fs::remove_dir_all(&first).unwrap();
    assert!(
        seen.contains("of upstream") && !seen.contains("of private"),
        "{seen}"
    );
    assert!(
        answer.contains("is_error: true") && answer.contains("a link"),
        "{answer}"
    );
}
