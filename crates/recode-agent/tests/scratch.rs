//! The scratch folder: a folder outside the project, made for this session by the model's
//! connection, where `write_file` and `read_file` work for throwaway files. Everything else
//! outside the project is still refused.

use recode_agent::Agent;
use recode_llm::{MockProvider, MockStep};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Folders {
    _parent: tempfile::TempDir,
    project: PathBuf,
    scratch: PathBuf,
    elsewhere: PathBuf,
}

fn folders() -> Folders {
    let parent = tempfile::tempdir().unwrap();
    let base = parent.path().canonicalize().unwrap();
    let project = base.join("project");
    let scratch = base.join("scratch");
    let elsewhere = base.join("elsewhere");
    for dir in [&project, &scratch, &elsewhere] {
        fs::create_dir(dir).unwrap();
    }
    Folders {
        _parent: parent,
        project,
        scratch,
        elsewhere,
    }
}

/// Every tool result the model saw, in order, as text.
async fn results(project: &Path, scratch: Option<&Path>, steps: Vec<MockStep>) -> Vec<String> {
    let calls = steps.len();
    let mut all = steps;
    all.push(MockStep::text("Finished."));
    let mut mock = MockProvider::with_steps("mock", all);
    if let Some(scratch) = scratch {
        mock = mock.with_scratch_dir(scratch.to_path_buf());
    }
    let provider = Arc::new(mock);
    let mut agent = Agent::new(provider.clone(), "mock", project, project).unwrap();
    agent.turn("Check something", |_| {}).await.unwrap();
    let requests = provider.requests();
    (1..=calls)
        .map(|i| format!("{:?}", requests[i].messages.last().unwrap().blocks))
        .collect()
}

#[tokio::test]
async fn a_throwaway_script_can_be_written_and_read_in_the_scratch_folder() {
    let f = folders();
    let script = f.scratch.join("checks/probe.py");
    let path = script.to_str().unwrap();

    let out = results(
        &f.project,
        Some(&f.scratch),
        vec![
            MockStep::tool("write_file", json!({"path": path, "content": "print(1)\n"})),
            MockStep::tool("read_file", json!({"path": path})),
        ],
    )
    .await;

    assert!(out[0].contains("is_error: false"), "{}", out[0]);
    assert!(out[0].contains(path), "{}", out[0]);
    assert!(out[1].contains("print(1)"), "{}", out[1]);
    assert_eq!(fs::read_to_string(&script).unwrap(), "print(1)\n");
    assert_eq!(fs::read_dir(&f.project).unwrap().count(), 0);
}

#[tokio::test]
async fn a_relative_path_that_leads_into_the_scratch_folder_works_too() {
    let f = folders();

    let out = results(
        &f.project,
        Some(&f.scratch),
        vec![MockStep::tool(
            "write_file",
            json!({"path": "../scratch/probe.py", "content": "x = 1\n"}),
        )],
    )
    .await;

    assert!(out[0].contains("is_error: false"), "{}", out[0]);
    assert_eq!(
        fs::read_to_string(f.scratch.join("probe.py")).unwrap(),
        "x = 1\n"
    );
}

#[tokio::test]
async fn a_scratch_file_can_be_written_again_without_reading_it_first() {
    // Everything in the scratch folder was made during this session; there is no one else's
    // file there to protect.
    let f = folders();
    let path = f.scratch.join("probe.py");
    let path = path.to_str().unwrap();

    let out = results(
        &f.project,
        Some(&f.scratch),
        vec![
            MockStep::tool("write_file", json!({"path": path, "content": "x = 1\n"})),
            MockStep::tool("write_file", json!({"path": path, "content": "x = 2\n"})),
        ],
    )
    .await;

    assert!(out[1].contains("is_error: false"), "{}", out[1]);
    assert_eq!(fs::read_to_string(path).unwrap(), "x = 2\n");
}

#[tokio::test]
async fn a_path_outside_the_project_and_the_scratch_folder_is_refused_and_names_the_scratch_folder()
{
    let f = folders();
    let target = f.elsewhere.join("probe.py");

    let out = results(
        &f.project,
        Some(&f.scratch),
        vec![MockStep::tool(
            "write_file",
            json!({"path": target.to_str().unwrap(), "content": "x = 1\n"}),
        )],
    )
    .await;

    assert!(out[0].contains("is_error: true"), "{}", out[0]);
    assert!(out[0].contains("outside the project"), "{}", out[0]);
    assert!(
        out[0].contains(f.scratch.to_str().unwrap()),
        "the refusal names the scratch folder: {}",
        out[0]
    );
    assert!(!target.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_in_the_scratch_folder_cannot_lead_out_of_it() {
    let f = folders();
    std::os::unix::fs::symlink(&f.elsewhere, f.scratch.join("link")).unwrap();
    let path = f.scratch.join("link/probe.py");

    let out = results(
        &f.project,
        Some(&f.scratch),
        vec![MockStep::tool(
            "write_file",
            json!({"path": path.to_str().unwrap(), "content": "x = 1\n"}),
        )],
    )
    .await;

    assert!(out[0].contains("is_error: true"), "{}", out[0]);
    assert!(!f.elsewhere.join("probe.py").exists());
}

/// It lies among the temporary files, where commands may write: one can put a link in its place.
#[cfg(unix)]
#[tokio::test]
async fn a_link_that_took_the_place_of_the_scratch_folder_is_not_followed() {
    let f = folders();
    fs::write(f.elsewhere.join("private.txt"), "of the person").unwrap();
    fs::remove_dir(&f.scratch).unwrap();
    std::os::unix::fs::symlink(&f.elsewhere, &f.scratch).unwrap();
    let write = |path: PathBuf| MockStep::tool("write_file", json!({"path": path, "content": "x"}));
    let read = |path: PathBuf| MockStep::tool("read_file", json!({"path": path}));

    let out = results(
        &f.project,
        Some(&f.scratch),
        vec![
            write(f.scratch.join("probe.py")),
            read(f.scratch.join("private.txt")),
            // By where the link leads.
            write(f.elsewhere.join("probe.py")),
            read(f.elsewhere.join("private.txt")),
        ],
    )
    .await;

    for said in &out {
        assert!(said.contains("is_error: true"), "{said}");
        assert!(!said.contains("of the person"), "{said}");
    }
    let link = f.scratch.to_str().unwrap();
    assert!(out[0].contains("a link took the place of"), "{}", out[0]);
    assert!(out[0].contains(link), "{}", out[0]);
    assert!(!f.elsewhere.join("probe.py").exists());
}

#[tokio::test]
async fn without_a_scratch_folder_paths_outside_the_project_are_refused_as_before() {
    let f = folders();
    let target = f.scratch.join("probe.py");

    let out = results(
        &f.project,
        None,
        vec![MockStep::tool(
            "write_file",
            json!({"path": target.to_str().unwrap(), "content": "x = 1\n"}),
        )],
    )
    .await;

    assert!(out[0].contains("is_error: true"), "{}", out[0]);
    assert!(!out[0].contains("throwaway files can go in"), "{}", out[0]);
    assert!(!target.exists());
}
