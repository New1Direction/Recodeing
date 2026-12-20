use std::fs;
use std::path::Path;
use std::process::{Command, Output};

mod common;

/// Agent runs (`--mock`) keep the permission mode and booth these tests were written against;
/// see `common::pinned_modes`.
fn agent_modes(args: &[&str]) -> Vec<&'static str> {
    if args.contains(&"--mock") {
        common::pinned_modes(args)
    } else {
        Vec::new()
    }
}

fn run(home: &Path, project: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(agent_modes(args))
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

fn run_with_input(home: &Path, project: &Path, args: &[&str], input: &[u8]) -> Output {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(agent_modes(args))
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("RECODE_HOME", home.join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn a_bare_riff_name_runs_the_riff_and_help_lists_the_riffs() {
    use recode_core::{MessageKind, Role};
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let riff = project.join(".recode/riffs/greet");
    fs::create_dir_all(&riff).unwrap();
    fs::write(
        riff.join("SKILL.md"),
        "---\nname: greet\ndescription: Greet someone\n---\nSay hello.",
    )
    .unwrap();
    let script = temp.path().join("script.json");
    // One step only: a second model request would fail the run.
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Finished."}]}"#,
    )
    .unwrap();
    let output = run_with_input(
        temp.path(),
        &project,
        &["--mock", script.to_str().unwrap()],
        b"/help\n/greet\n/quit\n",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("  /greet  Greet someone (this project)"),
        "{stderr}"
    );
    assert!(stderr.contains("Running the riff `greet`"), "{stderr}");
    assert!(!stderr.contains("[unknown command"), "{stderr}");

    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")
                .and_then(|s| s.strip_suffix(']'))
        })
        .unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(take).unwrap().id;
    let prompts: Vec<_> = store
        .messages(&id)
        .unwrap()
        .iter()
        .filter(|entry| {
            entry.message.role == Role::User && entry.message.meta.kind == MessageKind::Normal
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts, vec!["/greet"]);
}

#[test]
fn mcp_lists_servers_and_refuses_a_switch_when_there_are_none() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Finished."}]}"#,
    )
    .unwrap();

    let output = run_with_input(
        temp.path(),
        &project,
        &["--mock", script.to_str().unwrap()],
        b"/help\n/mcp\n/mcp off github\n/mcp sideways\n/quit\n",
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("/mcp [off|on <server>]"), "{stderr}");
    assert!(
        stderr.contains("No MCP servers are set up for this conversation."),
        "{stderr}"
    );
    assert!(
        stderr.contains("[/mcp: this conversation has no MCP servers to turn off or on]"),
        "{stderr}"
    );
    assert!(
        stderr.contains("[/mcp: use /mcp to list servers"),
        "{stderr}"
    );
    assert!(!stderr.contains("[unknown command"), "{stderr}");
}

#[test]
fn help_and_mistyped_commands_are_not_sent_to_the_model() {
    use recode_core::{MessageKind, Role};
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    // One step only: a second model request would fail the run.
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Finished."}]}"#,
    )
    .unwrap();
    let output = run_with_input(
        temp.path(),
        &project,
        &["--mock", script.to_str().unwrap()],
        b"/help\n/hlep\n/src/main.rs is the entry point\n/quit\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("/paste  Enter several lines"));
    assert!(stderr.contains("[unknown command; nothing was sent."));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Finished."));

    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")
                .and_then(|s| s.strip_suffix(']'))
        })
        .unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(take).unwrap().id;
    let entries = store.messages(&id).unwrap();
    let prompts: Vec<_> = entries
        .iter()
        .filter(|entry| {
            entry.message.role == Role::User && entry.message.meta.kind == MessageKind::Normal
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts, vec!["/src/main.rs is the entry point"]);
}

#[test]
fn multiline_paste_is_one_redacted_prompt_and_cancel_sends_nothing() {
    use recode_core::{MessageKind, Role};
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Finished."}]}"#,
    )
    .unwrap();
    let context = temp.path().join("summary.md");
    fs::write(&context, "Keep this context").unwrap();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    let input = format!(
        "/paste\r\nDiscard this\r\n/cancel\r\n/paste\r\nFirst line\r\n\r\nSecond line {secret}\r\n/end\r\n/quit\r\n"
    );
    let output = run_with_input(
        temp.path(),
        &project,
        &[
            "--mock",
            script.to_str().unwrap(),
            "--context-file",
            context.to_str().unwrap(),
        ],
        input.as_bytes(),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Finished."));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("paste cancelled; nothing was sent"));
    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")
                .and_then(|s| s.strip_suffix(']'))
        })
        .unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(take).unwrap().id;
    let entries = store.messages(&id).unwrap();
    let prompts: Vec<_> = entries
        .iter()
        .filter(|entry| {
            entry.message.role == Role::User && entry.message.meta.kind == MessageKind::Normal
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("Keep this context"));
    assert!(prompts[0].contains("First line\r\n\r\nSecond line"));
    assert!(!prompts[0].contains("Discard this"));
    assert!(prompts[0].contains("[REDACTED:provider_api_key]"));
    assert!(!prompts[0].contains(secret));
}

#[test]
fn multiline_paste_accepts_the_size_limit_including_line_endings() {
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Accepted."}]}"#,
    )
    .unwrap();
    let mut input = b"/paste\n".to_vec();
    input.extend(vec![b'x'; 256 * 1024 - 1]);
    input.extend_from_slice(b"\n/end\n/quit\n");
    let input_file = temp.path().join("input");
    fs::write(&input_file, input).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(["--no-save", "--mock", script.to_str().unwrap()])
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::from(fs::File::open(&input_file).unwrap()))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Accepted."));
}

#[test]
fn incomplete_invalid_and_oversized_pastes_never_start_a_turn() {
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[]}"#).unwrap();
    let args = ["--no-save", "--mock", script.to_str().unwrap()];
    let incomplete = run_with_input(temp.path(), &project, &args, b"/paste\nUnfinished text\n");
    assert!(incomplete.status.success());
    assert!(incomplete.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&incomplete.stderr)
            .contains("input ended before /end; nothing was sent")
    );

    let invalid = run_with_input(temp.path(), &project, &args, b"/paste\n\xff\n/end\n");
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("paste must be UTF-8"));

    let input_file = temp.path().join("input");
    let mut input = b"/paste\n".to_vec();
    input.extend(vec![b'x'; 256 * 1024 + 1]);
    input.extend_from_slice(b"\n/end\n");
    fs::write(&input_file, input).unwrap();
    let oversized = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(args)
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::from(fs::File::open(&input_file).unwrap()))
        .output()
        .unwrap();
    assert!(!oversized.status.success());
    assert!(oversized.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&oversized.stderr)
            .contains("paste exceeds 256 KiB; nothing was sent")
    );

    let mut combined = b"/paste\n".to_vec();
    combined.extend(vec![b'x'; 128 * 1024]);
    combined.push(b'\n');
    combined.extend(vec![b'y'; 128 * 1024]);
    combined.extend_from_slice(b"\n/end\n");
    fs::write(&input_file, combined).unwrap();
    let oversized = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(args)
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::from(fs::File::open(&input_file).unwrap()))
        .output()
        .unwrap();
    assert!(!oversized.status.success());
    assert!(oversized.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&oversized.stderr)
            .contains("paste exceeds 256 KiB; nothing was sent")
    );
}

#[test]
fn command_line_saves_lists_and_resumes_a_conversation() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let first = temp.path().join("first.json");
    fs::write(&first, r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"execute_command","input":{"command":"printf hello > hello.txt"}}]},{"text":"Finished."}]}"#).unwrap();
    let first = first.to_str().unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--mock",
            first,
            "--model",
            "mock-model",
            "-x",
            "Make a file",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello"
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Finished."));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")
                .and_then(|s| s.strip_suffix(']'))
        })
        .unwrap();

    let list = run(temp.path(), &project, &["--list-takes"]);
    assert!(list.status.success());
    assert!(String::from_utf8_lossy(&list.stdout).contains(take));

    let exported = run(temp.path(), &project, &["--export-take", take]);
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let transcript = String::from_utf8_lossy(&exported.stdout);
    assert!(transcript.contains("Make a file"));
    assert!(transcript.contains("Finished."));
    assert!(transcript.contains("tool traffic, reasoning, guidance and attachments are omitted"));
    assert!(!transcript.contains("printf hello"));

    let second = temp.path().join("second.json");
    fs::write(
        &second,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Continued."}]}"#,
    )
    .unwrap();
    let resumed = run(
        temp.path(),
        &project,
        &[
            "--mock",
            second.to_str().unwrap(),
            "--model",
            "mock-model",
            "--resume",
            take,
            "-x",
            "Continue",
        ],
    );
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    assert!(String::from_utf8_lossy(&resumed.stdout).contains("Continued."));
}

#[test]
fn conversation_listing_redacts_and_sanitizes_legacy_fields() {
    use recode_core::{Gain, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    let root = format!("/project/{secret}\u{1b}[31m");
    let model = ModelRef::new("mock", "model\u{1b}[31m\nforged-line");
    let take = store
        .create_take(&NewTake::new(&root, &root, Gain::Warm, model))
        .unwrap();

    let output = run(temp.path(), &project, &["--list-takes"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listing = String::from_utf8(output.stdout).unwrap();
    assert_eq!(listing.lines().count(), 1);
    assert!(listing.contains(take.id.as_str()));
    assert!(listing.contains("[REDACTED:provider_api_key]"));
    assert!(!listing.contains(secret));
    assert!(!listing.contains('\u{1b}'));
    assert!(!listing.contains("\nforged-line"));
}

#[test]
fn conversation_listing_redacts_before_shortening_fields() {
    use recode_core::{Gain, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    let model = ModelRef::new("mock", format!("{}:{secret}", "x".repeat(2040)));
    store
        .create_take(&NewTake::new("/project", "/project", Gain::Warm, model))
        .unwrap();
    let output = run(temp.path(), &project, &["--list-takes"]);
    assert!(output.status.success());
    let listing = String::from_utf8(output.stdout).unwrap();
    assert!(listing.contains("[shortened]"));
    assert!(!listing.contains("sk-"));
    assert!(listing.len() < 2200);
}

#[test]
fn conversation_titles_are_redacted_before_shortening_and_large_ones_are_omitted() {
    use recode_core::{Gain, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store
        .create_take(&NewTake::new(
            "/project",
            "/project",
            Gain::Warm,
            ModelRef::new("mock", "demo"),
        ))
        .unwrap();
    let fake_secret = format!("sk-{}", "a".repeat(32));
    store
        .set_title(&take.id, &format!("{}:{fake_secret}", "x".repeat(2040)))
        .unwrap();
    let output = run(temp.path(), &project, &["--list-takes"]);
    assert!(output.status.success());
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("[shortened]"));
    assert!(!listing.contains("sk-"));

    store
        .set_title(&take.id, &format!("{}:{fake_secret}", "x".repeat(70_000)))
        .unwrap();
    let output = run(temp.path(), &project, &["--list-takes"]);
    assert!(output.status.success());
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(listing.contains("[title omitted: too long]"));
    assert!(!listing.contains("sk-"));
    assert!(!listing.contains(&"x".repeat(100)));
}

#[test]
fn conversation_search_finds_indexed_text_and_filters_without_showing_snippets() {
    use recode_core::{Gain, Message, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = |path| {
        store
            .create_take(&NewTake::new(
                path,
                path,
                Gain::Warm,
                ModelRef::new("mock", "demo"),
            ))
            .unwrap()
    };
    let first = take("/projects/alpha");
    let second = take("/projects/beta");
    let hidden = take("/projects/old");
    let fake_secret = format!("sk-{}", "a".repeat(32));
    store
        .append_message(
            &first.id,
            &Message::user(format!("needle swarm repair private-context {fake_secret}")),
        )
        .unwrap();
    store
        .append_message(&second.id, &Message::user("needle interface repair"))
        .unwrap();
    store
        .append_message(&hidden.id, &Message::user("needle old work"))
        .unwrap();
    store.set_shelved(&hidden.id, true).unwrap();

    let output = run(
        temp.path(),
        &project,
        &["--search-takes", "needle repo:alpha"],
    );
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains(first.id.as_str()));
    assert!(!text.contains(second.id.as_str()));
    assert!(!text.contains(hidden.id.as_str()));
    assert!(!text.contains("private-context"));
    assert!(!text.contains(&fake_secret));

    let default_result = run(temp.path(), &project, &["--search-takes", "needle"]);
    assert!(default_result.status.success());
    let visible = String::from_utf8_lossy(&default_result.stdout);
    assert!(visible.contains(first.id.as_str()));
    assert!(visible.contains(second.id.as_str()));
    assert!(!visible.contains(hidden.id.as_str()));

    let hidden_result = run(
        temp.path(),
        &project,
        &["--search-takes", "needle shelved:yes"],
    );
    assert!(hidden_result.status.success());
    assert!(String::from_utf8_lossy(&hidden_result.stdout).contains(hidden.id.as_str()));
    let no_match = run(temp.path(), &project, &["--search-takes", "unfindableword"]);
    assert!(no_match.status.success());
    assert!(String::from_utf8_lossy(&no_match.stdout).contains("No matching saved conversations"));
}

#[test]
fn conversation_search_says_when_the_result_limit_is_reached() {
    use recode_core::{Gain, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    for _ in 0..51 {
        store
            .create_take(&NewTake::new(
                "/projects/many",
                "/projects/many",
                Gain::Warm,
                ModelRef::new("mock", "demo"),
            ))
            .unwrap();
    }
    let output = run(temp.path(), &project, &["--search-takes", "repo:many"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        text.lines().filter(|line| line.starts_with("tk_")).count(),
        50
    );
    assert!(text.contains("Showing up to 50 matches"));
}

#[test]
fn conversations_can_be_named_and_found_by_title_without_a_model() {
    use recode_core::{Gain, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let take = store
        .create_take(&NewTake::new(
            "/projects/alpha",
            "/projects/alpha",
            Gain::Warm,
            ModelRef::new("mock", "demo"),
        ))
        .unwrap();
    let prefix = &take.id.as_str()[..12];
    let output = run(
        temp.path(),
        &project,
        &["--rename-take", prefix, "--title", "Swarm reliability"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        store.take(&take.id).unwrap().title.as_deref(),
        Some("Swarm reliability")
    );
    let search = run(temp.path(), &project, &["--search-takes", "reliability"]);
    assert!(search.status.success());
    let result = String::from_utf8_lossy(&search.stdout);
    assert!(result.contains(take.id.as_str()));
    assert!(result.contains("Swarm reliability"));

    let fake_secret = format!("sk-{}", "a".repeat(32));
    let sensitive = format!("Example {fake_secret}");
    let renamed = run(
        temp.path(),
        &project,
        &["--rename-take", take.id.as_str(), "--title", &sensitive],
    );
    assert!(renamed.status.success());
    assert!(String::from_utf8_lossy(&renamed.stderr).contains("redacted"));
    let stored_title = store.take(&take.id).unwrap().title.unwrap();
    assert!(!stored_title.contains(&fake_secret));
    assert!(stored_title.contains("[REDACTED:"));
    let listing = run(temp.path(), &project, &["--list-takes"]);
    assert!(listing.status.success());
    assert!(!String::from_utf8_lossy(&listing.stdout).contains(&fake_secret));

    let invalid = run(
        temp.path(),
        &project,
        &[
            "--rename-take",
            take.id.as_str(),
            "--title",
            "bad\u{1b}title",
        ],
    );
    assert!(!invalid.status.success());
    assert_eq!(
        store.take(&take.id).unwrap().title.as_deref(),
        Some(stored_title.as_str())
    );
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains('\u{1b}'));
    let oversized = "x".repeat(257);
    let rejected = run(
        temp.path(),
        &project,
        &["--rename-take", take.id.as_str(), "--title", &oversized],
    );
    assert!(!rejected.status.success());
    assert_eq!(
        store.take(&take.id).unwrap().title.as_deref(),
        Some(stored_title.as_str())
    );
    let fake_id = format!("not-an-id-{fake_secret}\u{1b}");
    let unknown = run(
        temp.path(),
        &project,
        &["--rename-take", &fake_id, "--title", "ok"],
    );
    assert!(!unknown.status.success());
    let error = String::from_utf8_lossy(&unknown.stderr);
    assert!(!error.contains(&fake_secret));
    assert!(!error.contains('\u{1b}'));
}

#[test]
fn conversation_search_refuses_bad_queries_without_echoing_them_or_creating_a_database() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let missing = run(temp.path(), &project, &["--search-takes", "needle"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no saved conversation database"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
    let missing_rename = run(
        temp.path(),
        &project,
        &["--rename-take", "tk_missing", "--title", "A title"],
    );
    assert!(!missing_rename.status.success());
    assert!(!temp.path().join("recode-home/data/recode.db").exists());

    let _store = recode_store::Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let fake_secret = format!("sk-{}", "b".repeat(32));
    let query = format!("state:{fake_secret}\u{1b}");
    let bad = run(temp.path(), &project, &["--search-takes", &query]);
    assert!(!bad.status.success());
    let error = String::from_utf8_lossy(&bad.stderr);
    assert!(error.contains("query_bad_value"));
    assert!(!error.contains(&fake_secret));
    assert!(!error.contains('\u{1b}'));

    let blank = run(temp.path(), &project, &["--search-takes", "  "]);
    assert!(!blank.status.success());
    let too_long = "a".repeat(8193);
    let oversized = run(temp.path(), &project, &["--search-takes", &too_long]);
    assert!(!oversized.status.success());
    assert!(!String::from_utf8_lossy(&oversized.stderr).contains(&too_long));
    let conflict = run(
        temp.path(),
        &project,
        &["--search-takes", "needle", "--doctor"],
    );
    assert!(!conflict.status.success());
}

#[test]
fn export_redacts_complete_text_and_omits_tool_results() {
    use recode_core::{Block, Gain, Message, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let cwd = project.to_string_lossy().into_owned();
    let take = store
        .create_take(&NewTake::new(
            &cwd,
            &cwd,
            Gain::Warm,
            ModelRef::new("mock", "test"),
        ))
        .unwrap();
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    store
        .append_message(
            &take.id,
            &Message::user(format!(
                "{} {secret}\n{{\"password\":\"hunter2\"}}\n-----BEGIN PRIVATE KEY-----\nprivate-material\n-----END PRIVATE KEY-----\n\u{1b}[31mvisible",
                "a".repeat(210)
            )),
        )
        .unwrap();
    store
        .append_message(
            &take.id,
            &Message::assistant(vec![
                Block::text("Here is the result."),
                Block::ToolCall {
                    id: "call-1".into(),
                    name: "execute_command".into(),
                    input: serde_json::json!({"command": "tool-input-must-not-appear"}),
                },
            ]),
        )
        .unwrap();
    store
        .append_message(
            &take.id,
            &Message::user_blocks(vec![Block::tool_result_text(
                "call-1",
                "tool-result-must-not-appear",
                false,
            )]),
        )
        .unwrap();

    let output = run(temp.path(), &project, &["--export-take", take.id.as_str()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let transcript = String::from_utf8(output.stdout).unwrap();
    assert!(transcript.contains("Here is the result."));
    assert!(transcript.contains("[REDACTED:provider_api_key]"));
    assert!(transcript.contains("[REDACTED:json_secret_field]"));
    assert!(transcript.contains("[REDACTED:private_key_block]"));
    assert!(!transcript.contains(secret));
    assert!(!transcript.contains("hunter2"));
    assert!(!transcript.contains("private-material"));
    assert!(!transcript.contains('\u{1b}'));
    assert!(transcript.contains("visible"));
    assert!(!transcript.contains("tool-input-must-not-appear"));
    assert!(!transcript.contains("tool-result-must-not-appear"));
    assert_eq!(store.messages(&take.id).unwrap().len(), 3);
}

#[test]
fn export_rejects_missing_takes_and_conflicting_commands() {
    use recode_core::{Gain, ModelRef};
    use recode_store::{NewTake, Store};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let missing = run(temp.path(), &project, &["--export-take", "tk_missing"]);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(!temp.path().join("recode-home/data/recode.db").exists());

    let conflict = run(
        temp.path(),
        &project,
        &["--export-take", "tk_missing", "-x", "Do work"],
    );
    assert!(!conflict.status.success());
    assert!(conflict.stdout.is_empty());
    assert!(!temp.path().join("recode-home/data/recode.db").exists());

    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let cwd = project.to_string_lossy().into_owned();
    store
        .create_take(&NewTake::new(
            &cwd,
            &cwd,
            Gain::Warm,
            ModelRef::new("mock", "test"),
        ))
        .unwrap();
    let missing = run(temp.path(), &project, &["--export-take", "0000000000"]);
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
}

#[test]
fn context_file_is_redacted_and_added_once_to_a_new_conversation() {
    use recode_core::{MessageKind, Role};
    use recode_store::Store;
    use std::io::Write;
    use std::process::Stdio;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"First reply."},{"text":"Second reply."}]}"#,
    )
    .unwrap();
    let summary = temp.path().join("summary.md");
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    fs::write(
        &summary,
        format!("Keep the login change.\n{secret}\n{{\"password\":\"hunter2\"}}"),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args([
            "--mock",
            script.to_str().unwrap(),
            "--context-file",
            summary.to_str().unwrap(),
        ])
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Continue work\nCheck it\n/quit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("credential-like text was redacted from the context file"));
    let take = stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix("[saved conversation: ")
                .and_then(|s| s.strip_suffix(']'))
        })
        .unwrap();
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    let id = store.resolve_take(take).unwrap().id;
    let messages = store.messages(&id).unwrap();
    let prompts: Vec<String> = messages
        .iter()
        .filter(|entry| {
            entry.message.role == Role::User && entry.message.meta.kind == MessageKind::Normal
        })
        .map(|entry| entry.message.text())
        .collect();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("Keep the login change."));
    assert!(prompts[0].contains("Continue work"));
    assert!(prompts[0].contains("[REDACTED:provider_api_key]"));
    assert!(prompts[0].contains("[REDACTED:json_secret_field]"));
    assert!(!prompts[0].contains(secret));
    assert!(!prompts[0].contains("hunter2"));
    assert_eq!(prompts[1], "Check it");
    assert!(fs::read_to_string(&summary).unwrap().contains(secret));
}

#[test]
fn context_file_refuses_invalid_inputs_before_creating_a_conversation() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Reply."}]}"#,
    )
    .unwrap();
    let file = temp.path().join("context");
    let args = [
        "--mock",
        script.to_str().unwrap(),
        "--context-file",
        file.to_str().unwrap(),
        "-x",
        "Continue",
    ];
    for contents in [vec![b'x'; 256 * 1024 + 1], vec![0xff, 0xfe]] {
        fs::write(&file, contents).unwrap();
        let output = run(temp.path(), &project, &args);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!temp.path().join("recode-home/data/recode.db").exists());
    }
    let output = run(
        temp.path(),
        &project,
        &[
            "--context-file",
            file.to_str().unwrap(),
            "--resume",
            "tk_foo",
            "-x",
            "Continue",
        ],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn swarm_receives_redacted_context_and_keeps_the_project_unchanged() {
    use recode_core::{MessageKind, Role};
    use recode_store::Store;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let summary = temp.path().join("summary.md");
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    fs::write(&summary, format!("Keep the established style.\n{secret}")).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "--context-file",
            summary.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("credential-like text was redacted from the context file"));
    let take_ids: Vec<&str> = stderr
        .lines()
        .filter_map(|line| {
            line.strip_prefix("[saved ")?
                .split_once(" conversation: ")?
                .1
                .strip_suffix(']')
        })
        .collect();
    assert_eq!(take_ids.len(), 4);
    let store = Store::open(temp.path().join("recode-home/data/recode.db")).unwrap();
    for id in take_ids {
        let take = store.resolve_take(id).unwrap();
        let entries = store.messages(&take.id).unwrap();
        let task = entries
            .iter()
            .find(|entry| {
                entry.message.role == Role::User && entry.message.meta.kind == MessageKind::Normal
            })
            .unwrap()
            .message
            .text();
        assert!(task.contains("Keep the established style."));
        assert!(task.contains("Update hello.txt"));
        assert!(task.contains("[REDACTED:provider_api_key]"));
        assert!(!task.contains(secret));
    }
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn swarm_rejects_an_oversized_context_before_creating_a_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let summary = temp.path().join("summary.md");
    fs::write(&summary, "x".repeat(16 * 1024)).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "--context-file",
            summary.to_str().unwrap(),
            "-x",
            "Continue",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("exceeds 16 KiB"));
    assert!(output.stdout.is_empty());
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn one_shot_ask_mode_refuses_a_change_without_a_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"write_file","input":{"path":"marker","content":"changed"}}]},{"text":"Finished."}]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--gate",
            "ask",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Write the file",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!project.join("marker").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("[tool failed]"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
#[cfg(unix)]
fn interrupting_a_swarm_stops_before_review_and_preserves_the_workspace() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        serde_json::json!({"format":"recode-mock@v1","steps":[
            {"text":"Code inspected."}, {"text":"Tests inspected."},
            {"delay_ms":10000,"text":"Builder should not finish."}
        ]})
        .to_string(),
    )
    .unwrap();
    let stderr_path = temp.path().join("stderr.log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(&[]))
        .args([
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Inspect hello.txt",
        ])
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdout(Stdio::null())
        .stderr(Stdio::from(fs::File::create(&stderr_path).unwrap()))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let log = loop {
        let log = fs::read_to_string(&stderr_path).unwrap();
        if log.contains("Building in the separate project copy") {
            break log;
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("swarm did not reach its builder: {log}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let workspace = log
        .lines()
        .find_map(|line| {
            line.strip_prefix("[private workspace: ")
                .and_then(|line| line.split_once(" | "))
                .map(|(path, _)| path.to_owned())
        })
        .unwrap();
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("interrupted swarm did not exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(!status.success());
    let log = fs::read_to_string(&stderr_path).unwrap();
    assert!(log.contains("interrupt requested"));
    assert!(!log.contains("Reviewing the proposed changes"));
    assert!(
        !recode_agent::swarm::progress::inspect(Path::new(&workspace))
            .unwrap()
            .complete
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[test]
#[cfg(unix)]
fn interrupting_an_idle_prompt_exits_cleanly() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[]}"#).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(["--no-save", "--mock", script.to_str().unwrap()])
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (ready, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("Enter a prompt") {
                let _ = ready.send(());
            }
        }
    });
    if receiver.recv_timeout(Duration::from_secs(5)).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("interactive prompt did not start");
    }
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("idle prompt did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success());
    reader.join().unwrap();
}

#[test]
#[cfg(unix)]
fn interrupting_a_normal_turn_stops_the_running_command() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    let mock = serde_json::json!({"format":"recode-mock@v1","steps":[
        {"tool_calls":[{"name":"execute_command","input":{"command":"printf started > started; sleep 2; printf finished > finished"}}]},
        {"text":"Should not continue."}
    ]});
    fs::write(&script, mock.to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args(common::pinned_modes(&[]))
        .args([
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Run the command",
        ])
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !project.join("started").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !project.join("started").exists() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("command did not start");
    }
    assert!(
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("interrupted turn did not finish");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("interrupt"));
    assert!(!project.join("finished").exists());
}

#[test]
fn terminal_shows_a_known_near_limit_context_warning() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    let mock = serde_json::json!({
        "format":"recode-mock@v1",
        "caps":{"context_window":100,"max_output_tokens":null,"vision":false,"tools":true,"efforts":[],"brisk":false},
        "steps":[{"text":"Done.","usage":{"input":95}}]
    });
    fs::write(&script, mock.to_string()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Inspect",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("at least 95 input tokens"));
    assert!(stderr.contains("compaction is not yet available"));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "Done.");
}

#[test]
fn an_explicit_larger_request_budget_allows_a_longer_agent_turn() {
    // The default per-turn limit: MAX_REQUESTS_PER_TURN in recode-agent.
    const DEFAULT_TURN_REQUESTS: usize = 100;
    // The script makes one tool call per request up to the default limit, then answers,
    // so the whole turn needs one request more than the default allows.
    const REQUESTS_NEEDED: usize = DEFAULT_TURN_REQUESTS + 1;
    const RAISED_LIMIT: usize = DEFAULT_TURN_REQUESTS + 5;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    let mut steps = (0..DEFAULT_TURN_REQUESTS)
        .map(|_| serde_json::json!({"tool_calls":[{"name":"list_files","input":{}}]}))
        .collect::<Vec<_>>();
    steps.push(serde_json::json!({"text":"Finished the longer task."}));
    fs::write(
        &script,
        serde_json::json!({"format":"recode-mock@v1", "steps":steps}).to_string(),
    )
    .unwrap();

    let default = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Inspect the project",
        ],
    );
    assert!(!default.status.success());
    assert!(
        String::from_utf8_lossy(&default.stderr)
            .contains(&format!("limit of {DEFAULT_TURN_REQUESTS} model requests")),
        "{}",
        String::from_utf8_lossy(&default.stderr)
    );

    let raised_limit = RAISED_LIMIT.to_string();
    let extended = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--max-requests",
            &raised_limit,
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Inspect the project",
        ],
    );
    assert!(
        extended.status.success(),
        "{}",
        String::from_utf8_lossy(&extended.stderr)
    );
    assert!(String::from_utf8_lossy(&extended.stdout).contains("Finished the longer task."));
    assert!(
        String::from_utf8_lossy(&extended.stderr)
            .contains(&format!("model requests admitted: {REQUESTS_NEEDED}"))
    );
}

#[test]
fn command_line_shows_safe_command_feedback_without_mixing_the_answer() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let secret = "abcdefghijklmnopqrstuvwx";
    fs::write(
        project.join("note.txt"),
        format!("check passed\nAPI_TOKEN={secret}\n\u{1b}[31mred\n"),
    )
    .unwrap();
    let script = temp.path().join("script.json");
    let mock = serde_json::json!({"format":"recode-mock@v1","steps":[
        {"tool_calls":[{"name":"execute_command","input":{"command":"cat note.txt"}}]},
        {"text":"Finished."}
    ]});
    fs::write(&script, mock.to_string()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Check the note",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cat note.txt"));
    assert!(stderr.contains("exit code 0"));
    assert!(stderr.contains("check passed"));
    assert!(!stderr.contains(secret));
    assert!(!stderr.contains('\u{1b}'));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "Finished.");
}

#[test]
fn command_line_shows_safe_edit_diffs_and_the_reason_a_tool_failed() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("note.txt"), "safe header\nold\n\u{1b}[2J\n").unwrap();
    let script = temp.path().join("script.json");
    let mock = serde_json::json!({"format":"recode-mock@v1","steps":[
        {"tool_calls":[{"name":"read_file","input":{"path":"note.txt"}}]},
        {"tool_calls":[{"name":"patch","input":{"dry_run":true,"edits":[{"path":"note.txt","old_text":"not present","new_text":"new"}]}}]},
        {"tool_calls":[{"name":"patch","input":{"dry_run":true,"edits":[{"path":"note.txt","old_text":"old","new_text":"new"}]}}]},
        {"text":"Updated."}
    ]});
    fs::write(&script, mock.to_string()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update the note",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("[tool failed]"));
    assert!(stderr.contains("did not match"));
    assert!(stderr.contains("-old"));
    assert!(stderr.contains("+new"));
    assert!(!stderr.contains('\u{1b}'));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "Updated.");
}

#[test]
fn command_line_shortens_large_unicode_edit_feedback_safely() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("note.txt"),
        format!("old {}\n", "🦀".repeat(3000)),
    )
    .unwrap();
    let edits = serde_json::json!([{"path":"note.txt","old_text":"old","new_text":"new"}]);
    let script = temp.path().join("script.json");
    let mock = serde_json::json!({"format":"recode-mock@v1","steps":[
        {"tool_calls":[{"name":"read_file","input":{"path":"note.txt"}}]},
        {"tool_calls":[{"name":"patch","input":{"dry_run":true,"diff_limit":16384,"edits":edits}}]},
        {"text":"Updated."}
    ]});
    fs::write(&script, mock.to_string()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update the note",
        ],
    );
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("tool output shortened"));
    assert!(stderr.len() < 9 * 1024);
}

#[test]
fn swarm_command_creates_a_reviewable_copy_without_changing_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        "after\n"
    );
    assert!(stdout.contains("-before\n+after"));
    assert!(stdout.contains("Checks: not run"));
}

#[test]
fn swarm_workspace_paths_do_not_expose_secrets_or_terminal_direction_controls() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let parent = temp.path().join("workspace-\u{202e}name");
    fs::create_dir(&parent).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            parent.to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains('\u{202e}'));
    }
    assert!(String::from_utf8_lossy(&output.stderr).contains("altered for safe display"));

    let fake_secret = format!("ghp_{}", "a".repeat(36));
    let secret_parent = temp.path().join(format!("workspace-{fake_secret}"));
    fs::create_dir(&secret_parent).unwrap();
    let denied = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            secret_parent.to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(!denied.status.success());
    assert!(!String::from_utf8_lossy(&denied.stdout).contains(&fake_secret));
    assert!(!String::from_utf8_lossy(&denied.stderr).contains(&fake_secret));
}

#[test]
fn swarm_one_shot_ask_mode_refuses_unapproved_edits() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--gate",
            "ask",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        "before\n"
    );
    assert!(stdout.contains("Changed files: none"));
    assert!(stdout.contains("Builder (1 tool errors)"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("builder writes will be refused"));
}

#[test]
fn model_text_cannot_send_terminal_control_sequences() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("script.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"hello\u001b[2Jworld"}]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Say hello",
        ],
    );
    assert!(output.status.success());
    assert!(!output.stdout.contains(&0x1b));
    assert!(String::from_utf8_lossy(&output.stdout).contains("hello�[2Jworld"));
}

#[test]
fn requested_swarm_check_reports_failure_or_runs_only_in_its_check_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-check",
            "printf checked > check-marker",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    let workspace = Path::new(workspace);
    assert_eq!(
        workspace.parent().unwrap(),
        temp.path().canonicalize().unwrap()
    );
    assert!(!project.join("check-marker").exists());
    assert!(!workspace.join("work/check-marker").exists());
    assert_eq!(
        fs::read_to_string(workspace.join("check-reference/hello.txt")).unwrap(),
        "after\n"
    );
    assert!(!workspace.join("check-reference/check-marker").exists());
    if output.status.success() {
        assert!(stdout.contains("Check command exited successfully"));
        assert_eq!(
            fs::read_to_string(workspace.join("check/check-marker")).unwrap(),
            "checked"
        );
        let plan = run(
            temp.path(),
            &project,
            &[
                "--swarm-plan",
                workspace.to_str().unwrap(),
                "--swarm-plan-json",
            ],
        );
        assert!(
            plan.status.success(),
            "{}",
            String::from_utf8_lossy(&plan.stderr)
        );
        let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
        assert_eq!(plan["check"]["matches_current_proposal"], true);
        fs::write(workspace.join("work/hello.txt"), "changed after check\n").unwrap();
        let changed = run(
            temp.path(),
            &project,
            &[
                "--swarm-plan",
                workspace.to_str().unwrap(),
                "--swarm-plan-json",
            ],
        );
        assert!(changed.status.success());
        let changed: serde_json::Value = serde_json::from_slice(&changed.stdout).unwrap();
        assert_eq!(changed["check"]["matches_current_proposal"], false);
        assert_ne!(plan["plan_id"], changed["plan_id"]);
    } else {
        assert!(stdout.contains("Check failed or could not run"));
        assert!(!workspace.join("check/check-marker").exists());
    }
}

#[test]
fn requested_check_cannot_modify_its_retained_input_reference() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--swarm-check",
            "printf damaged > ../check-reference/hello.txt",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("check-reference/hello.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn requested_check_cannot_modify_the_proposed_work_copy() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--swarm-check",
            "printf damaged > ../work/hello.txt",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert!(!output.status.success());
    assert!(stdout.contains("Check failed or could not run"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        "after\n"
    );
}

#[test]
fn scripted_evaluation_labels_its_paired_results_as_a_mock() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-eval.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Paired results: 3 both passed"));
    assert!(text.contains("Scripted mock responses"));
    assert!(text.contains("do not measure model quality"));
}

#[test]
fn scripted_evaluation_reports_both_arms_without_modifying_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("keep.txt"), "unchanged").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-eval.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--eval-json",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
            "--max-requests",
            "42",
            "--output-per-request",
            "1024",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-eval@v2");
    assert_eq!(report["attempts"].as_array().unwrap().len(), 6);
    assert!(
        report["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["outcome"] == "passed")
    );
    assert_eq!(
        fs::read_to_string(project.join("keep.txt")).unwrap(),
        "unchanged"
    );
    assert_eq!(fs::read_dir(project).unwrap().count(), 1);
}

#[test]
fn project_evaluation_reports_multifile_fixtures_and_rejects_mixed_suites() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("keep.txt"), "unchanged").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-project-eval.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--eval-project",
            "--eval-json",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
            "--max-requests",
            "42",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-project-eval@v3");
    assert_eq!(report["provider"], "mock");
    let attempts = report["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 6);
    assert!(
        attempts
            .iter()
            .all(|attempt| attempt["outcome"] == "passed")
    );
    assert_eq!(
        fs::read_to_string(project.join("keep.txt")).unwrap(),
        "unchanged"
    );
    assert_eq!(fs::read_dir(&project).unwrap().count(), 1);

    let text_report = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--eval-project",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
        ],
    );
    assert!(text_report.status.success());
    let text = String::from_utf8_lossy(&text_report.stdout);
    assert!(text.contains("Scripted mock responses exercise plumbing"));
    assert!(text.contains("three small multi-file fixtures"));

    let conflict = run(
        temp.path(),
        &project,
        &["--eval", "--eval-project", "--eval-vm", "not-used"],
    );
    assert!(!conflict.status.success());
    assert!(conflict.stdout.is_empty());
    assert_eq!(fs::read_dir(&project).unwrap().count(), 1);
}

#[test]
fn external_agents_can_use_the_same_fixtures_without_a_model_or_overwriting_files() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let fixture = temp.path().join("fixture");
    let fixture_path = fixture.to_str().unwrap();
    let case = "project-config-rename";
    let list = run(temp.path(), &project, &["--fixture-list"]);
    assert!(list.status.success());
    let listing = String::from_utf8_lossy(&list.stdout);
    for id in [
        "project-config-rename",
        "project-port-update",
        "project-data-summary",
    ] {
        assert!(listing.contains(id));
    }
    assert!(listing.contains("recode-project-eval@v3"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
    let create_args = ["--fixture-create", case, "--fixture-dir", fixture_path];
    let created = run(temp.path(), &project, &create_args);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    assert!(String::from_utf8_lossy(&created.stdout).contains("Rename the environment variable"));
    assert!(String::from_utf8_lossy(&created.stdout).contains("recode-project-eval@v3"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&fixture).unwrap().permissions().mode() & 0o077,
            0
        );
    }

    let original = fs::read_to_string(fixture.join("src/config.py")).unwrap();
    let repeated = run(temp.path(), &project, &create_args);
    assert!(!repeated.status.success());
    assert_eq!(
        fs::read_to_string(fixture.join("src/config.py")).unwrap(),
        original
    );
    let missing = temp.path().join("missing");
    let unknown = run(
        temp.path(),
        &project,
        &[
            "--fixture-create",
            "unknown-case",
            "--fixture-dir",
            missing.to_str().unwrap(),
        ],
    );
    assert!(!unknown.status.success());
    assert!(!missing.exists());

    let grade_args = ["--fixture-grade", case, "--fixture-dir", fixture_path];
    let before = run(temp.path(), &project, &grade_args);
    assert!(!before.status.success());
    assert!(String::from_utf8_lossy(&before.stdout).contains("Result: failed"));
    for name in ["src/config.py", "docs/config.md", "examples/config.txt"] {
        let file = fixture.join(name);
        let text = fs::read_to_string(&file).unwrap();
        fs::write(file, text.replace("MAX_RETRIES", "RETRY_LIMIT")).unwrap();
    }
    let after = run(temp.path(), &project, &grade_args);
    assert!(
        after.status.success(),
        "{}",
        String::from_utf8_lossy(&after.stderr)
    );
    assert!(String::from_utf8_lossy(&after.stdout).contains("Result: passed"));
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
    assert!(
        fs::read_to_string(fixture.join("src/log.py"))
            .unwrap()
            .contains("MAX_RETRIES_LOG")
    );

    fs::create_dir(fixture.join(".git")).unwrap();
    fs::write(fixture.join(".git/config"), "git metadata").unwrap();
    let with_git = run(temp.path(), &project, &grade_args);
    assert!(with_git.status.success());
    assert!(String::from_utf8_lossy(&with_git.stdout).contains("root .git directory"));
    #[cfg(unix)]
    {
        fs::remove_dir_all(fixture.join(".git")).unwrap();
        std::os::unix::fs::symlink(temp.path(), fixture.join(".git")).unwrap();
        let git_link = run(temp.path(), &project, &grade_args);
        assert!(!git_link.status.success());
        assert!(String::from_utf8_lossy(&git_link.stdout).contains("Result: failed"));
        fs::remove_file(fixture.join(".git")).unwrap();
    }

    fs::write(fixture.join("extra.txt"), "unexpected").unwrap();
    let extra = run(temp.path(), &project, &grade_args);
    assert!(!extra.status.success());
    assert!(String::from_utf8_lossy(&extra.stdout).contains("Result: failed"));
    assert_eq!(
        fs::read_to_string(fixture.join("extra.txt")).unwrap(),
        "unexpected"
    );
    #[cfg(unix)]
    {
        let link = temp.path().join("fixture-link");
        std::os::unix::fs::symlink(&fixture, &link).unwrap();
        let rejected = run(
            temp.path(),
            &project,
            &[
                "--fixture-grade",
                case,
                "--fixture-dir",
                link.to_str().unwrap(),
            ],
        );
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());
    }
}

#[test]
fn opt_in_local_workers_show_individual_model_requested_results() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "visible\n").unwrap();
    let script = temp.path().join("script.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"batch_read","input":{"calls":[{"id":"read","worker":"local-a","operation":{"type":"read_file","path":"hello.txt"}},{"id":"absent","worker":"remote","operation":{"type":"list_files"}}]}}]},{"text":"Done."}]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--local-workers",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Inspect",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("local worker batches enabled"));
    assert!(stderr.contains("[worker read: completed]"));
    assert!(stderr.contains("[worker absent: not_dispatched (worker_not_attached)]"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "visible\n"
    );
    assert!(!temp.path().join("recode-home/data/recode.db").exists());

    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-batch-read.json");
    let demo_output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--local-workers",
            "--mock",
            demo.to_str().unwrap(),
            "-x",
            "Inspect the demo",
        ],
    );
    assert!(
        demo_output.status.success(),
        "{}",
        String::from_utf8_lossy(&demo_output.stderr)
    );
    let demo_stderr = String::from_utf8_lossy(&demo_output.stderr);
    assert!(demo_stderr.contains("[worker list: completed]"));
    assert!(demo_stderr.contains("[worker read: completed]"));
    assert!(String::from_utf8_lossy(&demo_output.stdout).contains("fixed demo"));
}

#[test]
fn readonly_delegation_requires_a_limit_and_runs_with_a_mock() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("public.txt"), "visible\n").unwrap();
    let missing_limit = run(temp.path(), &project, &["--delegate-readonly"]);
    assert!(!missing_limit.status.success());
    assert!(missing_limit.stdout.is_empty());
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-delegate.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--delegate-readonly",
            "--max-requests",
            "5",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Investigate",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Done."));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("read-only helpers enabled"));
    assert!(stderr.contains("delegate_investigation"));
    assert!(stderr.contains("read-only code helper finished; tool errors: 0"));
    assert_eq!(
        fs::read_to_string(project.join("public.txt")).unwrap(),
        "visible\n"
    );
    let denied_script = temp.path().join("delegate-denied.json");
    let denied_mock = serde_json::json!({
        "format":"recode-mock@v1",
        "steps":[
            {"tool_calls":[{"name":"delegate_investigation", "input":{"kind":"code", "task":"Inspect"}}]},
            {"text":"Finished without a helper."}
        ]
    });
    fs::write(&denied_script, denied_mock.to_string()).unwrap();
    let denied = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--delegate-readonly",
            "--max-requests",
            "5",
            "--gate",
            "ask",
            "--mock",
            denied_script.to_str().unwrap(),
            "-x",
            "Investigate",
        ],
    );
    assert!(
        denied.status.success(),
        "{}",
        String::from_utf8_lossy(&denied.stderr)
    );
    assert!(String::from_utf8_lossy(&denied.stdout).contains("Finished without a helper."));
    let stderr = String::from_utf8_lossy(&denied.stderr);
    assert!(stderr.contains("[tool failed]"));
    assert!(!stderr.contains("helper finished"));
}

#[test]
fn parallel_readonly_delegation_runs_the_shipped_offline_demo() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("public.txt"), "example code contents\n").unwrap();
    fs::write(project.join("tests.txt"), "example tests contents\n").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-delegate-parallel.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--delegate-readonly",
            "--max-requests",
            "8",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Investigate the demo",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("scripted helpers inspected two files")
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("parallel helper code finished; tool errors: 0"));
    assert!(stderr.contains("parallel helper tests finished; tool errors: 0"));
    assert_eq!(
        fs::read_to_string(project.join("public.txt")).unwrap(),
        "example code contents\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("tests.txt")).unwrap(),
        "example tests contents\n"
    );
}

#[test]
fn swarm_can_show_local_worker_statuses_for_each_role() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "hello\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm-batch.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--local-workers",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Inspect the demo",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for role in ["investigator", "test scout", "builder", "reviewer"] {
        assert!(stdout.contains(&format!("Local worker calls ({role}):")));
    }
    assert_eq!(stdout.matches("list @ local-a: completed").count(), 4);
    assert!(stdout.contains("fixed demo"));
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    let inspect = run(temp.path(), &project, &["--swarm-inspect", workspace]);
    assert!(inspect.status.success());
    let inspected = String::from_utf8_lossy(&inspect.stdout);
    for role in ["Investigator", "Test scout", "Builder", "Reviewer"] {
        assert!(inspected.contains(&format!(
            "{role}: 0 tool error(s); 1 worker status(es) observed"
        )));
    }
    assert!(inspected.contains("Latest check: not requested."));
    assert!(!inspected.contains("Inspect the demo"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "hello\n"
    );
}

#[test]
fn scripted_swarm_can_rank_files_on_both_local_workers() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
    fs::write(project.join("main_test.rs"), "test\n").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm-fuzzy-batch.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--local-workers",
            "--swarm-dir",
            temp.path().to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Find the Rust files",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.matches("main @ local-a: completed").count(), 4);
    assert_eq!(stdout.matches("tests @ local-b: completed").count(), 4);
    assert!(stdout.contains("fixed demo"));
    let workspace = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    let inspect = run(temp.path(), &project, &["--swarm-inspect", workspace]);
    assert!(inspect.status.success());
    let inspected = String::from_utf8_lossy(&inspect.stdout);
    for role in ["Investigator", "Test scout", "Builder", "Reviewer"] {
        assert!(inspected.contains(&format!(
            "{role}: 0 tool error(s); 2 worker status(es) observed"
        )));
    }
    assert_eq!(
        fs::read_to_string(project.join("main.rs")).unwrap(),
        "fn main() {}\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("main_test.rs")).unwrap(),
        "test\n"
    );
}

#[test]
fn inspecting_interrupted_swarm_does_not_require_a_provider() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace = temp.path().join("swarm");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("progress.jsonl"),
        "{\"format\":\"recode-swarm-progress@v1\",\"phase\":\"build\",\"status\":\"started\"}\n",
    )
    .unwrap();
    let role = serde_json::json!({"tool_errors":0,"worker_statuses_observed":0,"worker_statuses_omitted":0});
    let premature = serde_json::json!({
        "format":"recode-swarm-summary@v1", "investigator":role,
        "test_scout":role, "builder":role, "first_review":null,
        "reviewer":role, "check":null
    });
    fs::write(workspace.join("summary.json"), premature.to_string()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Build: Started"));
    assert!(stdout.contains("outcome of the active Build phase is unknown"));
    assert!(stdout.contains("no action was replayed"));
    assert!(!stdout.contains("Stored role counts"));

    let json = run(
        temp.path(),
        &project,
        &[
            "--swarm-inspect",
            workspace.to_str().unwrap(),
            "--swarm-inspect-json",
        ],
    );
    assert!(json.status.success());
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["format"], "recode-swarm-inspection@v1");
    assert_eq!(json["journal"]["active"], "build");
    assert_eq!(json["journal"]["complete"], false);
    assert_eq!(json["summary"]["status"], "withheld");
    assert!(json["summary"]["data"].is_null());
    assert!(json["application"].is_null());
    assert_eq!(json["preview"]["status"], "unavailable");
    assert!(json["preview"]["paths"].is_null());
    assert_eq!(json["authenticated"], false);

    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(workspace.join("progress.jsonl"))
        .unwrap()
        .write_all(b"{\"format\":\"recode-swarm")
        .unwrap();
    fs::write(workspace.join("apply.jsonl"), b"{\"format\":\"recode-swarm").unwrap();
    let torn = run(
        temp.path(),
        &project,
        &[
            "--swarm-inspect",
            workspace.to_str().unwrap(),
            "--swarm-inspect-json",
        ],
    );
    assert!(torn.status.success());
    let torn: serde_json::Value = serde_json::from_slice(&torn.stdout).unwrap();
    assert_eq!(torn["journal"]["incomplete_tail"], true);
    assert_eq!(torn["journal"]["active"], "build");
    assert_eq!(torn["summary"]["status"], "withheld");
    assert_eq!(torn["application"]["incomplete_tail"], true);
    assert_eq!(torn["application"]["complete"], false);
    assert!(torn["application"]["plan_id"].is_null());
    fs::write(workspace.join("apply.jsonl"), b"{}\n").unwrap();
    let invalid = run(
        temp.path(),
        &project,
        &[
            "--swarm-inspect",
            workspace.to_str().unwrap(),
            "--swarm-inspect-json",
        ],
    );
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
}

#[test]
fn swarm_inspection_displays_paths_safely_and_json_retains_the_exact_names() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let fake_secret = format!("ghp_{}", "a".repeat(36));
    let workspace = temp.path().join(format!("unsafe\nfolder-{fake_secret}"));
    fs::create_dir(&project).unwrap();
    for directory in ["base", "work"] {
        fs::create_dir_all(workspace.join(directory)).unwrap();
    }
    let name = "report\u{202e}name.txt";
    fs::write(workspace.join("base").join(name), "old\n").unwrap();
    fs::write(workspace.join("work").join(name), "new\n").unwrap();
    let mut progress = String::new();
    for phase in ["build", "review"] {
        for status in ["started", "finished"] {
            progress.push_str(
                &serde_json::json!({"format":"recode-swarm-progress@v1",
                "phase":phase,"status":status})
                .to_string(),
            );
            progress.push('\n');
        }
    }
    progress.push_str(
        &serde_json::json!({"format":"recode-swarm-progress@v1",
        "phase":"run","status":"complete"})
        .to_string(),
    );
    progress.push('\n');
    fs::write(workspace.join("progress.jsonl"), progress).unwrap();
    let mut application = String::new();
    for entry in [
        serde_json::json!({"format":"recode-swarm-apply@v1","event":"started",
            "plan_id":"a".repeat(64),"project":project.to_str().unwrap()}),
        serde_json::json!({"format":"recode-swarm-apply@v1","event":"file_started","path":name}),
        serde_json::json!({"format":"recode-swarm-apply@v1","event":"file_finished","path":name}),
        serde_json::json!({"format":"recode-swarm-apply@v1","event":"complete"}),
    ] {
        application.push_str(&entry.to_string());
        application.push('\n');
    }
    fs::write(workspace.join("apply.jsonl"), application).unwrap();
    let workspace_arg = workspace.to_str().unwrap();
    let output = run(temp.path(), &project, &["--swarm-inspect", workspace_arg]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains('\u{202e}'));
    assert!(!text.contains(&fake_secret));
    assert!(!text.contains("unsafe\nfolder"));
    assert!(text.contains("Recorded completed files: report�name.txt"));
    assert!(text.contains("Changed files: report�name.txt"));
    assert!(text.contains("altered for safe display"));

    let json = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace_arg, "--swarm-inspect-json"],
    );
    assert!(json.status.success());
    assert!(!String::from_utf8_lossy(&json.stdout).contains('\u{202e}'));
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["application"]["applied"][0], name);
    assert_eq!(report["preview"]["paths"][0], name);
}

#[test]
fn swarm_plan_errors_cannot_reorder_terminal_text_with_a_path() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace = temp.path().join("swarm");
    fs::create_dir(&project).unwrap();
    for directory in ["base", "work"] {
        fs::create_dir_all(workspace.join(directory)).unwrap();
    }
    let name = "target\u{202e}name.txt";
    fs::write(project.join(name), "changed elsewhere").unwrap();
    fs::write(workspace.join("base").join(name), "old").unwrap();
    fs::write(workspace.join("work").join(name), "new").unwrap();
    let mut journal = String::new();
    for phase in ["build", "review"] {
        for status in ["started", "finished"] {
            journal.push_str(
                &serde_json::json!({"format":"recode-swarm-progress@v1",
                "phase":phase,"status":status})
                .to_string(),
            );
            journal.push('\n');
        }
    }
    journal.push_str(
        &serde_json::json!({"format":"recode-swarm-progress@v1",
        "phase":"run","status":"complete"})
        .to_string(),
    );
    journal.push('\n');
    fs::write(workspace.join("progress.jsonl"), journal).unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace.to_str().unwrap()],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains('\u{202e}'));
    assert!(stderr.contains("target�name.txt"));
}

#[test]
fn swarm_inspection_refuses_a_completion_without_a_review_after_repair() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace = temp.path().join("swarm");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(workspace.join("base")).unwrap();
    fs::create_dir(workspace.join("work")).unwrap();
    fs::write(project.join("file"), "old").unwrap();
    fs::write(workspace.join("base/file"), "old").unwrap();
    fs::write(workspace.join("work/file"), "new").unwrap();
    let mut journal = String::new();
    for phase in ["build", "review", "repair"] {
        for status in ["started", "finished"] {
            journal.push_str(
                &serde_json::json!({
                    "format":"recode-swarm-progress@v1", "phase":phase, "status":status
                })
                .to_string(),
            );
            journal.push('\n');
        }
    }
    journal.push_str(
        &serde_json::json!({
            "format":"recode-swarm-progress@v1", "phase":"run", "status":"complete"
        })
        .to_string(),
    );
    journal.push('\n');
    fs::write(workspace.join("progress.jsonl"), journal).unwrap();
    let workspace = workspace.to_str().unwrap();
    let inspection = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace, "--swarm-inspect-json"],
    );
    assert!(!inspection.status.success());
    assert!(inspection.stdout.is_empty());
    let plan = run(temp.path(), &project, &["--swarm-plan", workspace]);
    assert!(!plan.status.success());
    assert!(plan.stdout.is_empty());
    assert_eq!(fs::read_to_string(project.join("file")).unwrap(), "old");
}

#[test]
fn inspecting_a_completed_swarm_does_not_guess_missing_or_bad_counts() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace = temp.path().join("swarm");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&workspace).unwrap();
    let mut journal = String::new();
    for (phase, status) in [
        ("build", "started"),
        ("build", "finished"),
        ("review", "started"),
        ("review", "finished"),
        ("run", "complete"),
    ] {
        journal.push_str(&format!(
            "{{\"format\":\"recode-swarm-progress@v1\",\"phase\":\"{phase}\",\"status\":\"{status}\"}}\n"
        ));
    }
    fs::write(workspace.join("progress.jsonl"), &journal).unwrap();
    let args = ["--swarm-inspect", workspace.to_str().unwrap()];
    let missing = run(temp.path(), &project, &args);
    assert!(missing.status.success());
    let stdout = String::from_utf8_lossy(&missing.stdout);
    assert!(stdout.contains("No role-count summary is available"));
    assert!(!stdout.contains("Stored role counts"));

    let json_args = [
        "--swarm-inspect",
        workspace.to_str().unwrap(),
        "--swarm-inspect-json",
    ];
    let json = run(temp.path(), &project, &json_args);
    assert!(json.status.success());
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["summary"]["status"], "missing");
    assert!(json["summary"]["data"].is_null());

    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(workspace.join("progress.jsonl"))
        .unwrap()
        .write_all(b"{\"format\":\"recode-swarm")
        .unwrap();
    let torn = run(temp.path(), &project, &json_args);
    assert!(torn.status.success());
    let torn: serde_json::Value = serde_json::from_slice(&torn.stdout).unwrap();
    assert_eq!(torn["journal"]["complete"], true);
    assert_eq!(torn["journal"]["incomplete_tail"], true);
    assert_eq!(torn["summary"]["status"], "withheld");
    fs::write(workspace.join("progress.jsonl"), &journal).unwrap();

    fs::write(workspace.join("summary.json"), b"{bad json").unwrap();
    let malformed = run(temp.path(), &project, &args);
    assert!(malformed.status.success());
    let stdout = String::from_utf8_lossy(&malformed.stdout);
    assert!(stdout.contains("those counts are unknown"));
    assert!(!stdout.contains("Stored role counts"));
    let json = run(temp.path(), &project, &json_args);
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["summary"]["status"], "invalid");
    assert!(json["summary"]["data"].is_null());

    let role = serde_json::json!({"tool_errors":0,"worker_statuses_observed":0,"worker_statuses_omitted":0});
    for (check, expected) in [
        (
            serde_json::json!({"is_error":true,"completed":false,"stale":false}),
            "no definite exit was observed",
        ),
        (
            serde_json::json!({"is_error":false,"completed":true,"stale":true}),
            "stale; the current proposal needs another check",
        ),
        (
            serde_json::json!({"is_error":true,"completed":true,"stale":false}),
            "reported failure",
        ),
        (
            serde_json::json!({"is_error":false,"completed":true,"stale":false}),
            "reported success",
        ),
    ] {
        let summary = serde_json::json!({
            "format":"recode-swarm-summary@v1", "investigator":role,
            "test_scout":role, "builder":role, "first_review":null,
            "reviewer":role, "check":check
        });
        fs::write(workspace.join("summary.json"), summary.to_string()).unwrap();
        let inspected = run(temp.path(), &project, &args);
        assert!(inspected.status.success());
        assert!(String::from_utf8_lossy(&inspected.stdout).contains(expected));
    }
}

#[test]
fn swarm_can_review_and_apply_a_change_to_a_large_file() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let prefix = "ordinary filler text\n".repeat(10_000);
    let original = format!("{prefix}before\n");
    let updated = format!("{prefix}after\n");
    fs::write(project.join("hello.txt"), &original).unwrap();
    let workspace_parent = temp.path().join("swarm-workspaces");
    fs::create_dir(&workspace_parent).unwrap();
    let script = temp.path().join("mock-large-swarm.json");
    fs::write(
        &script,
        serde_json::json!({
            "format": "recode-mock@v1",
            "steps": [
                {"text": "The demo uses hello.txt, and no tests were provided."},
                {"text": "The demo uses hello.txt, and no tests were provided."},
                {"tool_calls": [
                    {"name": "read_file", "input": {"path": "hello.txt", "offset": 10000, "limit": 5}},
                    {"name": "write_file", "input": {"path": "hello.txt", "content": updated}}
                ]},
                {"text": "Changed hello.txt in the working copy."},
                {"tool_calls": [{"name": "read_file", "input": {"path": "hello.txt", "offset": 10000, "limit": 5}}]},
                {"text": "The proposed file contains the new text. No tests were run."}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let run_swarm = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            workspace_parent.to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        run_swarm.status.success(),
        "{}",
        String::from_utf8_lossy(&run_swarm.stderr)
    );
    let output = String::from_utf8(run_swarm.stdout).unwrap();
    let workspace = output
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        original
    );
    assert_eq!(
        fs::read_to_string(Path::new(workspace).join("work/hello.txt")).unwrap(),
        format!("{prefix}after\n")
    );
    let preview = run(temp.path(), &project, &["--swarm-plan", workspace]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let preview = String::from_utf8(preview.stdout).unwrap();
    assert!(preview.contains("-before\n+after"));
    let id = preview
        .lines()
        .find_map(|line| line.strip_prefix("Plan ID: "))
        .unwrap();
    fs::write(project.join("hello.txt"), format!("{prefix}local change\n")).unwrap();
    let conflict = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!conflict.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        format!("{prefix}local change\n")
    );
    assert!(!Path::new(workspace).join("apply.jsonl").exists());
    fs::write(project.join("hello.txt"), &original).unwrap();
    let apply = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(
        apply.status.success(),
        "{}",
        String::from_utf8_lossy(&apply.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        format!("{prefix}after\n")
    );
}

#[test]
fn swarm_json_handoff_describes_the_reviewed_plan_and_rejects_changes() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace_parent = temp.path().join("workspaces");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&workspace_parent).unwrap();
    let project = project.canonicalize().unwrap();
    let workspace_parent = workspace_parent.canonicalize().unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    fs::write(project.join("context.txt"), "shared context\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let swarm = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            workspace_parent.to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        swarm.status.success(),
        "{}",
        String::from_utf8_lossy(&swarm.stderr)
    );
    let output = String::from_utf8(swarm.stdout).unwrap();
    let workspace = output
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    fs::write(Path::new(workspace).join("work/new.txt"), "added\n").unwrap();

    let text = run(temp.path(), &project, &["--swarm-plan", workspace]);
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    let command = text
        .lines()
        .find(|line| line.starts_with("After reviewing, from this project run:"))
        .unwrap();
    assert!(!command.contains("--swarm-require-check-match"));
    assert!(!command.contains("--swarm-require-context-match"));
    assert!(text.contains("This command does not require matching check or copied context"));
    let contextual = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace, "--swarm-compare-context"],
    );
    assert!(contextual.status.success());
    let contextual = String::from_utf8(contextual.stdout).unwrap();
    let contextual_command = contextual
        .lines()
        .find(|line| line.starts_with("After reviewing, from this project run:"))
        .unwrap();
    assert!(!contextual_command.contains("--swarm-require-check-match"));
    assert!(contextual_command.contains("--swarm-require-context-match"));
    let id = text
        .lines()
        .find_map(|line| line.strip_prefix("Plan ID: "))
        .unwrap();
    let machine = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace, "--swarm-plan-json"],
    );
    assert!(
        machine.status.success(),
        "{}",
        String::from_utf8_lossy(&machine.stderr)
    );
    let handoff: serde_json::Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(handoff["format"], "recode-swarm-handoff@v1");
    assert_eq!(handoff["plan_id"], id);
    assert_eq!(handoff["project"], project.to_str().unwrap());
    assert_eq!(handoff["workspace"], workspace);
    assert_eq!(handoff["check"]["status"], "not_requested");
    assert!(handoff["check"]["matches_current_proposal"].is_null());
    assert_eq!(handoff["authenticated"], false);
    assert_eq!(handoff["diff_truncated"], false);
    assert!(
        handoff["diff"]
            .as_str()
            .unwrap()
            .contains("-before\n+after")
    );
    let changes = handoff["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["path"], "hello.txt");
    assert_eq!(changes[0]["kind"], "update");
    assert_eq!(
        changes[0]["before_sha256"],
        "9160d4be34c8695bd172a76c7c7966587ea5a4d991ad22c87b2b91af54aa9ebb"
    );
    assert_eq!(
        changes[0]["after_sha256"],
        "7b9a72466d3960eb2aacccfc848939453490db0678bd4725def3f789b891c919"
    );
    assert!(changes[0]["new_mode"].is_u64());
    assert_eq!(changes[1]["path"], "new.txt");
    assert_eq!(changes[1]["kind"], "create");
    assert!(changes[1]["before_sha256"].is_null());
    assert_eq!(
        changes[1]["after_sha256"],
        "3428719b7688c78a0cc8ba4b9e80b4e464c815fbccfd4b20695a15ffcefc22af"
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert!(!project.join("new.txt").exists());

    let inspection = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace, "--swarm-inspect-json"],
    );
    assert!(inspection.status.success());
    let inspection: serde_json::Value = serde_json::from_slice(&inspection.stdout).unwrap();
    assert_eq!(inspection["journal"]["complete"], true);
    assert_eq!(inspection["summary"]["status"], "available");
    assert_eq!(inspection["preview"]["status"], "available");
    assert_eq!(
        inspection["preview"]["paths"],
        serde_json::json!(["hello.txt", "new.txt"])
    );
    assert!(
        inspection["preview"]["diff"]
            .as_str()
            .unwrap()
            .contains("-before\n+after")
    );
    assert!(inspection["application"].is_null());

    // JSON escapes terminal control bytes while preserving the diff as data.
    fs::write(
        Path::new(workspace).join("work/hello.txt"),
        "after\n\u{1b}[31m\u{9b}untrusted\u{202e}\n",
    )
    .unwrap();
    let controls = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace, "--swarm-plan-json"],
    );
    assert!(controls.status.success());
    assert!(!controls.stdout.contains(&0x1b));
    let controls_text = std::str::from_utf8(&controls.stdout).unwrap();
    assert!(!controls_text.contains('\u{9b}'));
    assert!(!controls_text.contains('\u{202e}'));
    let controls: serde_json::Value = serde_json::from_slice(&controls.stdout).unwrap();
    assert!(controls["diff"].as_str().unwrap().contains('\u{1b}'));
    assert!(controls["diff"].as_str().unwrap().contains('\u{9b}'));
    assert!(controls["diff"].as_str().unwrap().contains('\u{202e}'));
    let inspection = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace, "--swarm-inspect-json"],
    );
    assert!(inspection.status.success());
    assert!(!inspection.stdout.contains(&0x1b));
    let inspection: serde_json::Value = serde_json::from_slice(&inspection.stdout).unwrap();
    assert!(
        inspection["preview"]["diff"]
            .as_str()
            .unwrap()
            .contains('\u{1b}')
    );
    fs::write(Path::new(workspace).join("work/hello.txt"), "after\n").unwrap();

    fs::write(Path::new(workspace).join("work/new.txt"), "changed later\n").unwrap();
    let stale = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!stale.status.success());
    assert!(!Path::new(workspace).join("apply.jsonl").exists());
    assert!(!project.join("new.txt").exists());

    fs::write(
        Path::new(workspace).join("work/new.txt"),
        "sk-abcdefghijklmnopqrstuvwxyz012345\n",
    )
    .unwrap();
    let secret = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace, "--swarm-plan-json"],
    );
    assert!(!secret.status.success());
    assert!(secret.stdout.is_empty());
    assert!(
        !String::from_utf8_lossy(&secret.stderr).contains("sk-abcdefghijklmnopqrstuvwxyz012345")
    );
    let inspection = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace, "--swarm-inspect-json"],
    );
    assert!(inspection.status.success());
    assert!(
        !String::from_utf8_lossy(&inspection.stdout)
            .contains("sk-abcdefghijklmnopqrstuvwxyz012345")
    );

    fs::write(Path::new(workspace).join("work/new.txt"), "added\n").unwrap();
    let applied = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        fs::read_to_string(project.join("new.txt")).unwrap(),
        "added\n"
    );
    let inspection = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace, "--swarm-inspect-json"],
    );
    assert!(inspection.status.success());
    let inspection: serde_json::Value = serde_json::from_slice(&inspection.stdout).unwrap();
    assert_eq!(inspection["application"]["complete"], true);
    assert!(inspection["application"]["active"].is_null());
    assert_eq!(
        inspection["application"]["applied"],
        serde_json::json!(["hello.txt", "new.txt"])
    );
}

#[test]
fn swarm_json_handoff_requires_a_plan() {
    let temp = tempfile::tempdir().unwrap();
    let output = run(temp.path(), temp.path(), &["--swarm-plan-json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let output = run(temp.path(), temp.path(), &["--swarm-inspect-json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let output = run(temp.path(), temp.path(), &["--swarm-require-check-match"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--swarm-apply"));
    for flag in [
        "--swarm-compare-context",
        "--swarm-context-json",
        "--swarm-require-context-match",
    ] {
        let output = run(temp.path(), temp.path(), &[flag]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn swarm_plan_does_not_print_a_misleading_command_for_a_directional_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = root.join("project");
    let workspace = root.join("swarm-\u{202e}example");
    fs::create_dir(&project).unwrap();
    for directory in ["base", "work"] {
        fs::create_dir_all(workspace.join(directory)).unwrap();
    }
    fs::write(project.join("file.txt"), "before\n").unwrap();
    fs::write(workspace.join("base/file.txt"), "before\n").unwrap();
    fs::write(workspace.join("work/file.txt"), "after\n").unwrap();
    let mut journal = String::new();
    for phase in ["build", "review"] {
        for status in ["started", "finished"] {
            journal.push_str(
                &serde_json::json!({
                    "format": "recode-swarm-progress@v1", "phase": phase, "status": status
                })
                .to_string(),
            );
            journal.push('\n');
        }
    }
    journal.push_str(
        &serde_json::json!({
            "format": "recode-swarm-progress@v1", "phase": "run", "status": "complete"
        })
        .to_string(),
    );
    journal.push('\n');
    fs::write(workspace.join("progress.jsonl"), journal).unwrap();
    let workspace_arg = workspace.to_str().unwrap();
    let preview = run(temp.path(), &project, &["--swarm-plan", workspace_arg]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let preview = String::from_utf8(preview.stdout).unwrap();
    assert!(!preview.contains('\u{202e}'));
    assert!(!preview.contains("After reviewing, from this project run:"));
    assert!(preview.contains("Cannot safely display an apply command"));
    let machine = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace_arg, "--swarm-plan-json"],
    );
    assert!(machine.status.success());
    assert!(!String::from_utf8_lossy(&machine.stdout).contains('\u{202e}'));
    let machine: serde_json::Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(machine["workspace"], workspace_arg);
    let id = machine["plan_id"].as_str().unwrap();
    let applied = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace_arg, "--swarm-plan-id", id],
    );
    assert!(applied.status.success());
    assert_eq!(
        fs::read_to_string(project.join("file.txt")).unwrap(),
        "after\n"
    );
}

#[test]
fn strict_swarm_apply_rechecks_synthetic_check_evidence_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let workspace = temp.path().join("swarm");
    fs::create_dir(&project).unwrap();
    for directory in ["base", "work", "check-reference"] {
        fs::create_dir_all(workspace.join(directory)).unwrap();
    }
    fs::write(project.join("file.txt"), "before\n").unwrap();
    fs::write(workspace.join("base/file.txt"), "before\n").unwrap();
    fs::write(workspace.join("work/file.txt"), "checked\n").unwrap();
    fs::write(workspace.join("check-reference/file.txt"), "checked\n").unwrap();
    fs::write(project.join("context.txt"), "shared context\n").unwrap();
    for directory in ["base", "work", "check-reference"] {
        fs::write(
            workspace.join(directory).join("context.txt"),
            "shared context\n",
        )
        .unwrap();
    }
    // These records are synthetic; no check is run or authenticated by this test.
    let mut journal = String::new();
    for phase in ["build", "check", "review"] {
        for status in ["started", "finished"] {
            journal.push_str(
                &serde_json::json!({
                    "format": "recode-swarm-progress@v1", "phase": phase, "status": status
                })
                .to_string(),
            );
            journal.push('\n');
        }
    }
    journal.push_str(
        &serde_json::json!({
            "format": "recode-swarm-progress@v1", "phase": "run", "status": "complete"
        })
        .to_string(),
    );
    journal.push('\n');
    fs::write(workspace.join("progress.jsonl"), journal).unwrap();
    let role = serde_json::json!({
        "tool_errors": 0, "worker_statuses_observed": 0, "worker_statuses_omitted": 0
    });
    let summary = serde_json::json!({
        "format": "recode-swarm-summary@v2", "investigator": role,
        "test_scout": role, "builder": role, "first_review": null, "reviewer": role,
        "check": {"is_error": false, "completed": true, "stale": false,
                  "snapshot_stage": "initial"}
    });
    fs::write(workspace.join("summary.json"), summary.to_string()).unwrap();
    let workspace_arg = workspace.to_str().unwrap();
    let preview = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace_arg, "--swarm-plan-json"],
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(plan["check"]["status"], "passed");
    assert_eq!(plan["check"]["matches_current_proposal"], true);
    let id = plan["plan_id"].as_str().unwrap();
    let context_args = [
        "--swarm-plan",
        workspace_arg,
        "--swarm-compare-context",
        "--swarm-context-json",
    ];
    let incompatible = run(
        temp.path(),
        &project,
        &[
            "--swarm-plan",
            workspace_arg,
            "--swarm-plan-json",
            "--swarm-compare-context",
        ],
    );
    assert!(!incompatible.status.success());
    assert!(incompatible.stdout.is_empty());
    let context = run(temp.path(), &project, &context_args);
    assert!(
        context.status.success(),
        "{}",
        String::from_utf8_lossy(&context.stderr)
    );
    assert!(!String::from_utf8_lossy(&context.stdout).contains("shared context"));
    let context: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(context["format"], "recode-swarm-context@v3");
    assert_eq!(context["plan_id"], id);
    assert_eq!(context["scope"], "copied_unchanged_regular_files");
    assert_eq!(context["plan_id_binds_scope"], true);
    assert_eq!(context["plan_id_binds_context_contents"], true);
    assert_eq!(
        context["compared_attributes"],
        "contents_and_unix_mode_bits"
    );
    assert_eq!(context["plan_id_binds_context"], false);
    assert_eq!(context["includes_omitted_files"], false);
    assert_eq!(context["includes_project_additions"], false);
    assert_eq!(context["includes_directories"], false);
    assert_eq!(context["includes_execution_environment"], false);
    assert_eq!(context["includes_ownership"], false);
    assert_eq!(context["includes_acls_or_extended_attributes"], false);
    assert_eq!(context["includes_timestamps"], false);
    assert_eq!(context["atomic"], false);
    assert_eq!(context["status"], "identical");
    assert_eq!(context["copied_unchanged_files"], 1);
    assert_eq!(context["unbound_files"], 0);
    assert_eq!(context["examined"], 1);
    assert_eq!(context["authenticated"], false);
    let human = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace_arg, "--swarm-compare-context"],
    );
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("Copied unchanged context: identical"));
    assert!(!human.contains("shared context"));
    let suggested = human
        .lines()
        .find(|line| line.starts_with("After reviewing, from this project run:"))
        .unwrap();
    assert!(suggested.contains("--swarm-require-check-match"));
    assert!(suggested.contains("--swarm-require-context-match"));
    let without_context = run(temp.path(), &project, &["--swarm-plan", workspace_arg]);
    assert!(without_context.status.success());
    let without_context = String::from_utf8(without_context.stdout).unwrap();
    let suggested = without_context
        .lines()
        .find(|line| line.starts_with("After reviewing, from this project run:"))
        .unwrap();
    assert!(suggested.contains("--swarm-require-check-match"));
    assert!(!suggested.contains("--swarm-require-context-match"));

    for directory in ["base", "work", "check-reference"] {
        fs::remove_file(workspace.join(directory).join("context.txt")).unwrap();
    }
    let shrunken = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace_arg, "--swarm-plan-json"],
    );
    assert!(
        shrunken.status.success(),
        "{}",
        String::from_utf8_lossy(&shrunken.stderr)
    );
    let shrunken: serde_json::Value = serde_json::from_slice(&shrunken.stdout).unwrap();
    assert_eq!(shrunken["check"]["matches_current_proposal"], true);
    assert_ne!(shrunken["plan_id"], id);
    for directory in ["base", "work", "check-reference"] {
        fs::write(
            workspace.join(directory).join("context.txt"),
            "shared context\n",
        )
        .unwrap();
    }

    for directory in ["base", "work", "check-reference"] {
        fs::write(
            workspace.join(directory).join("context.txt"),
            "rewritten context\n",
        )
        .unwrap();
    }
    fs::write(project.join("context.txt"), "rewritten context\n").unwrap();
    let rewritten = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace_arg, "--swarm-plan-json"],
    );
    assert!(
        rewritten.status.success(),
        "{}",
        String::from_utf8_lossy(&rewritten.stderr)
    );
    let rewritten: serde_json::Value = serde_json::from_slice(&rewritten.stdout).unwrap();
    assert_eq!(rewritten["check"]["matches_current_proposal"], true);
    assert_ne!(rewritten["plan_id"], id);
    let blocked = run(
        temp.path(),
        &project,
        &[
            "--swarm-apply",
            workspace_arg,
            "--swarm-plan-id",
            id,
            "--swarm-require-context-match",
        ],
    );
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("plan ID does not match"));
    assert_eq!(
        fs::read_to_string(project.join("file.txt")).unwrap(),
        "before\n"
    );
    assert!(!workspace.join("apply.jsonl").exists());
    for directory in ["base", "work", "check-reference"] {
        fs::write(
            workspace.join(directory).join("context.txt"),
            "shared context\n",
        )
        .unwrap();
    }
    fs::write(project.join("context.txt"), "shared context\n").unwrap();

    fs::write(project.join("context.txt"), "changed context\n").unwrap();
    let drift = run(temp.path(), &project, &context_args);
    assert!(
        drift.status.success(),
        "{}",
        String::from_utf8_lossy(&drift.stderr)
    );
    let drift: serde_json::Value = serde_json::from_slice(&drift.stdout).unwrap();
    assert_eq!(drift["plan_id"], id);
    assert_eq!(drift["status"], "different");
    assert_eq!(drift["different"], 1);
    let human_drift = run(
        temp.path(),
        &project,
        &["--swarm-plan", workspace_arg, "--swarm-compare-context"],
    );
    assert!(human_drift.status.success());
    let human_drift = String::from_utf8(human_drift.stdout).unwrap();
    let suggested = human_drift
        .lines()
        .find(|line| line.starts_with("After reviewing, from this project run:"))
        .unwrap();
    assert!(suggested.contains("--swarm-require-check-match"));
    assert!(suggested.contains("--swarm-require-context-match"));
    let blocked = run(
        temp.path(),
        &project,
        &[
            "--swarm-apply",
            workspace_arg,
            "--swarm-plan-id",
            id,
            "--swarm-require-context-match",
        ],
    );
    assert!(!blocked.status.success());
    assert!(
        String::from_utf8_lossy(&blocked.stderr)
            .contains("copied unchanged project context differs")
    );
    assert_eq!(
        fs::read_to_string(project.join("file.txt")).unwrap(),
        "before\n"
    );
    assert!(!workspace.join("apply.jsonl").exists());
    fs::write(project.join("context.txt"), "shared context\n").unwrap();
    let apply_args = [
        "--swarm-apply",
        workspace_arg,
        "--swarm-plan-id",
        id,
        "--swarm-require-check-match",
        "--swarm-require-context-match",
    ];

    fs::write(
        workspace.join("check-reference/file.txt"),
        "changed evidence\n",
    )
    .unwrap();
    let unchecked = run(temp.path(), &project, &["--swarm-plan", workspace_arg]);
    assert!(unchecked.status.success());
    let unchecked = String::from_utf8(unchecked.stdout).unwrap();
    let suggested = unchecked
        .lines()
        .find(|line| line.starts_with("After reviewing, from this project run:"))
        .unwrap();
    assert!(suggested.contains("--swarm-require-check-match"));
    let unchecked_id = unchecked
        .lines()
        .find_map(|line| line.strip_prefix("Plan ID: "))
        .unwrap();
    let refused = run(
        temp.path(),
        &project,
        &[
            "--swarm-apply",
            workspace_arg,
            "--swarm-plan-id",
            unchecked_id,
            "--swarm-require-check-match",
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("checked input differs"));
    assert!(!workspace.join("apply.jsonl").exists());
    let stale = run(temp.path(), &project, &apply_args);
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("plan ID does not match"));
    assert_eq!(
        fs::read_to_string(project.join("file.txt")).unwrap(),
        "before\n"
    );
    assert!(!workspace.join("apply.jsonl").exists());

    fs::write(workspace.join("check-reference/file.txt"), "checked\n").unwrap();
    let applied = run(temp.path(), &project, &apply_args);
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("file.txt")).unwrap(),
        "checked\n"
    );
    let inspect = run(
        temp.path(),
        &project,
        &["--swarm-inspect", workspace_arg, "--swarm-inspect-json"],
    );
    assert!(
        inspect.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect.stderr)
    );
    let inspect: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(inspect["application"]["complete"], true);
    assert_eq!(
        inspect["application"]["applied"],
        serde_json::json!(["file.txt"])
    );
}

#[test]
fn swarm_plan_and_apply_require_the_reviewed_contents_and_an_unchanged_project() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let workspace_parent = temp.path().join("room's space");
    fs::create_dir(&workspace_parent).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let run_swarm = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-dir",
            workspace_parent.to_str().unwrap(),
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(
        run_swarm.status.success(),
        "{}",
        String::from_utf8_lossy(&run_swarm.stderr)
    );
    let output = String::from_utf8(run_swarm.stdout).unwrap();
    let workspace = output
        .lines()
        .find_map(|line| line.strip_prefix("Workspace: "))
        .unwrap();
    let preview = run(temp.path(), &project, &["--swarm-plan", workspace]);
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let text = String::from_utf8(preview.stdout).unwrap();
    let id = text
        .lines()
        .find_map(|line| line.strip_prefix("Plan ID: "))
        .unwrap();
    let printed_command = text
        .lines()
        .find_map(|line| line.strip_prefix("After reviewing, from this project run: "))
        .unwrap();
    assert_eq!(id.len(), 64);
    assert!(text.contains("No check was requested"));
    assert!(text.contains("-before\n+after"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );

    let strict = run(
        temp.path(),
        &project,
        &[
            "--swarm-apply",
            workspace,
            "--swarm-plan-id",
            id,
            "--swarm-require-check-match",
        ],
    );
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("a passed check is required"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert!(!Path::new(workspace).join("apply.jsonl").exists());

    fs::write(project.join("hello.txt"), "local change\n").unwrap();
    let conflict = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!conflict.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "local change\n"
    );
    assert!(!Path::new(workspace).join("apply.jsonl").exists());

    fs::write(project.join("hello.txt"), "before\n").unwrap();
    fs::write(
        Path::new(workspace).join("work/hello.txt"),
        "other proposal\n",
    )
    .unwrap();
    let stale = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!stale.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
    assert!(!Path::new(workspace).join("apply.jsonl").exists());

    fs::write(Path::new(workspace).join("work/hello.txt"), "after\n").unwrap();
    let applied = Command::new("/bin/sh")
        .arg("-c")
        .arg(printed_command)
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "after\n"
    );
    let inspect = run(temp.path(), &project, &["--swarm-inspect", workspace]);
    assert!(inspect.status.success());
    assert!(
        String::from_utf8_lossy(&inspect.stdout).contains("application journal records completion")
    );
    let duplicate = run(
        temp.path(),
        &project,
        &["--swarm-apply", workspace, "--swarm-plan-id", id],
    );
    assert!(!duplicate.status.success());
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "after\n"
    );
}

#[test]
fn estimated_cost_guard_stops_before_a_second_model_request() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-demo.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "--max-reserved-micro-usd",
            "100",
            "--reserve-micro-usd-per-request",
            "100",
            "-x",
            "List the files",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cost reservations: 100/100"));
    assert!(stderr.contains("not a billing cap"));
    assert!(stderr.contains("cost reservation"));
}

#[test]
fn local_worker_batch_returns_all_results_without_a_model_or_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("notes.txt"), "hello from project\n").unwrap();
    fs::write(project.join(".env"), "API_TOKEN=abcdefghijklmnopqrstuvwx\n").unwrap();
    let batch = temp.path().join("batch.json");
    fs::write(&batch, r#"{"format":"recode-worker-batch@v1","calls":[
        {"id":"one","worker":"local-a","operation":{"type":"read_file","path":"notes.txt"}},
        {"id":"two","worker":"local-b","operation":{"type":"search_code","pattern":"hello","literal":true}},
        {"id":"secret","worker":"local-a","operation":{"type":"read_file","path":".env"}},
        {"id":"missing","worker":"away","operation":{"type":"list_files"}}
    ]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--worker-batch",
            batch.to_str().unwrap(),
            "--worker-parallelism",
            "2",
        ],
    );
    assert!(!output.status.success());
    let body = String::from_utf8(output.stdout).unwrap();
    assert!(!body.contains("abcdefghijklmnopqrstuvwx"));
    let report: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(report["format"], "recode-worker-report@v1");
    assert_eq!(report["workers"].as_array().unwrap().len(), 2);
    assert!(
        report["workers"][0]["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .all(|capability| capability != "find_files" && capability != "find_files_fuzzy")
    );
    assert_eq!(
        report["workers"][0]["snapshot_id"],
        report["workers"][1]["snapshot_id"]
    );
    assert_ne!(
        report["workers"][0]["instance_id"],
        report["workers"][1]["instance_id"]
    );
    assert_eq!(report["results"][0]["status"], "completed");
    assert_eq!(report["results"][1]["status"], "completed");
    assert_eq!(report["results"][2]["status"], "not_dispatched");
    assert_eq!(report["results"][3]["code"], "worker_not_attached");
    assert_eq!(
        fs::read_to_string(project.join("notes.txt")).unwrap(),
        "hello from project\n"
    );
    assert!(!temp.path().join("recode-home/data/recode.db").exists());
}

#[test]
fn local_worker_batch_finds_files_by_name_in_the_selected_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::create_dir_all(project.join("tests")).unwrap();
    fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn example() {}\n").unwrap();
    fs::write(project.join("src/ignored.rs"), "ignored\n").unwrap();
    fs::write(project.join("tests/check.rs"), "test\n").unwrap();
    fs::write(project.join(".gitignore"), "src/ignored.rs\n").unwrap();
    let batch = temp.path().join("batch.json");
    fs::write(
        &batch,
        r#"{"format":"recode-worker-batch@v2","calls":[
            {"id":"all","worker":"local-a","operation":{"type":"find_files","glob":"**/*.rs"}},
            {"id":"scoped","worker":"local-b","operation":{"type":"find_files","glob":"*.rs","path":"src","limit":1}}
        ]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--worker-batch", batch.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-worker-report@v2");
    for worker in report["workers"].as_array().unwrap() {
        assert!(
            worker["capabilities"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("find_files"))
        );
        assert!(
            !worker["capabilities"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("find_files_fuzzy"))
        );
    }
    let all = report["results"][0]["output"].as_str().unwrap();
    assert!(all.contains("src/main.rs"));
    assert!(all.contains("src/lib.rs"));
    assert!(all.contains("tests/check.rs"));
    assert!(!all.contains("ignored.rs"));
    let scoped = report["results"][1]["output"].as_str().unwrap();
    assert!(scoped.contains("src/"));
    assert!(!scoped.contains("tests/"));
    assert!(scoped.contains("incomplete"));
}

#[test]
fn local_worker_batch_ranks_files_on_both_workers() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a_mxxxxxxxxaxxxxxxxixxxxxxxn.rs"), "").unwrap();
    fs::write(project.join("zmain.rs"), "").unwrap();
    let batch = temp.path().join("batch.json");
    fs::write(
        &batch,
        r#"{"format":"recode-worker-batch@v3","calls":[
            {"id":"first","worker":"local-a","operation":{"type":"find_files","glob":"*.rs","query":"main","limit":1}},
            {"id":"second","worker":"local-b","operation":{"type":"find_files","glob":"*.rs","query":"main","limit":1}}
        ]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--worker-batch", batch.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["format"], "recode-worker-report@v3");
    for worker in report["workers"].as_array().unwrap() {
        assert!(
            worker["capabilities"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("find_files_fuzzy"))
        );
    }
    assert_eq!(
        report["workers"][0]["snapshot_id"],
        report["workers"][1]["snapshot_id"]
    );
    for result in report["results"].as_array().unwrap() {
        assert_eq!(result["status"], "completed");
        let text = result["output"].as_str().unwrap();
        assert_eq!(text.lines().next(), Some("\"zmain.rs\""));
        assert!(text.contains("incomplete"));
    }
}

#[test]
fn local_worker_batch_can_continue_a_long_line() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let line = format!("{}🦀the end", "x".repeat(1999));
    fs::write(project.join("notes.txt"), &line).unwrap();
    let batch = temp.path().join("batch.json");
    fs::write(
        &batch,
        r#"{"format":"recode-worker-batch@v2","calls":[
            {"id":"start","worker":"local-a","operation":{"type":"read_file","path":"notes.txt"}},
            {"id":"continue","worker":"local-b","operation":{"type":"read_file","path":"notes.txt","offset":1,"limit":1,"line_byte_offset":1999}}
        ]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--worker-batch", batch.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["results"][0]["output"]
            .as_str()
            .unwrap()
            .contains("line_byte_offset=1999")
    );
    assert!(
        report["results"][1]["output"]
            .as_str()
            .unwrap()
            .contains("1: 🦀the end")
    );
    assert_eq!(fs::read_to_string(project.join("notes.txt")).unwrap(), line);
}

#[test]
fn local_worker_batch_can_read_a_later_section_of_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let original = (1..=230)
        .map(|number| format!("line {number}\n"))
        .collect::<String>();
    fs::write(project.join("notes.txt"), &original).unwrap();
    let batch = temp.path().join("batch.json");
    fs::write(
        &batch,
        r#"{"format":"recode-worker-batch@v1","calls":[
            {"id":"later","worker":"local-a","operation":{"type":"read_file","path":"notes.txt","offset":218,"limit":3}}
        ]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &["--worker-batch", batch.to_str().unwrap()],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = report["results"][0]["output"].as_str().unwrap();
    assert!(text.contains("218: line 218"));
    assert!(text.contains("220: line 220"));
    assert!(!text.contains("221: line 221"));
    assert!(text.contains("offset=221"));
    assert_eq!(
        fs::read_to_string(project.join("notes.txt")).unwrap(),
        original
    );
}

#[test]
fn review_repair_displays_incremental_changes_and_does_not_recheck_silently() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm-repair.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--swarm-review-repair",
            "--swarm-check",
            "true",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Change hello.txt to after",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("First review"));
    assert!(stdout.contains("-middle\n+after"));
    if output.status.success() {
        assert!(stdout.contains("Initial check before repair"));
        assert!(stderr.contains("Rechecking the repaired copy"));
        assert!(stdout.contains("Check command exited successfully"));
    } else {
        assert!(stdout.contains("after this check") || stdout.contains("changed afterward"));
    }
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn swarm_request_limit_is_shared_and_reported_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("hello.txt"), "before\n").unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-swarm.json");
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--swarm",
            "--max-requests",
            "2",
            "--mock",
            script.to_str().unwrap(),
            "-x",
            "Update hello.txt",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("model requests admitted: 2"));
    assert!(stderr.contains("model request limit of 2 has been reached"));
    assert_eq!(
        fs::read_to_string(project.join("hello.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn evaluation_reports_infrastructure_errors_in_json_and_exits_unsuccessfully() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("empty.json");
    fs::write(&script, r#"{"format":"recode-mock@v1","steps":[]}"#).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--eval",
            "--eval-json",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "offline",
        ],
    );
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["outcome"] == "errored")
    );
    assert!(report["attempts"][0]["cost_micro_usd"].is_null());
}
#[test]
fn doctor_reports_provider_readiness_without_revealing_key_values() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let key = "fake-key-for-local-test";
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .args([
            "--doctor",
            "--provider",
            "openai",
            "--model",
            "configured-model",
        ])
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("RECODE_HOME", temp.path().join("recode-home"))
        .env("PATH", "/usr/bin:/bin")
        .env("OPENAI_API_KEY", key)
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Provider: OpenAI"));
    assert!(text.contains("OPENAI_API_KEY: configured"));
    assert!(text.contains("Model: configured"));
    assert!(text.contains("not verified"));
    assert!(!text.contains(key));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(key));

    let missing = run(temp.path(), &project, &["--doctor", "--provider", "openai"]);
    assert!(missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stdout).contains("OPENAI_API_KEY: missing"));
}

#[test]
fn doctor_recognizes_the_offline_mock_without_requiring_a_key() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/mock-demo.json");
    let output = run(
        temp.path(),
        &project,
        &["--doctor", "--mock", script.to_str().unwrap()],
    );
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Provider: scripted mock"));
    assert!(text.contains("no API key"));
    assert!(text.contains("script format was not checked"));
}

#[test]
fn doctor_recognizes_the_anthropic_token_alias_without_revealing_it() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let token = "fictional-local-test-token";
    let output = Command::new(env!("CARGO_BIN_EXE_recode"))
        .arg("--doctor")
        .current_dir(&project)
        .env_clear()
        .env("HOME", temp.path())
        .env("PATH", "/usr/bin:/bin")
        .env("ANTHROPIC_API_KEY", "   ")
        .env("ANTHROPIC_AUTH_TOKEN", token)
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("Provider: Anthropic"));
    assert!(text.contains("Anthropic credential: configured"));
    assert!(!text.contains(token));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(token));
}

#[test]
fn doctor_reports_sandbox_capabilities_without_a_model() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let output = run(temp.path(), &project, &["--doctor"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Command sandbox:"));
    assert!(stdout.contains("Write confinement:"));
    assert!(stdout.contains("VM checks require an explicit --swarm-vm"));
}

#[test]
fn doctor_reports_cli_version_and_warns_on_mac_app_mismatch() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let app_contents = temp.path().join("Applications/Recodeing.app/Contents");
    fs::create_dir_all(&app_contents).unwrap();
    fs::write(
        app_contents.join("Info.plist"),
        "<plist><dict><key>CFBundleShortVersionString</key><string>0.0.1-old</string></dict></plist>",
    )
    .unwrap();
    let output = run(temp.path(), &project, &["--doctor"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Recode CLI: v"));
    #[cfg(target_os = "macos")]
    {
        assert!(stdout.contains("Mac app: Recodeing.app v0.0.1-old"));
        assert!(stdout.contains("Warning: CLI"));
    }
}

#[test]
fn dev_gate_allows_safe_commands_and_hard_denies_secret_reads() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join(".env"), "TOP_SECRET_TOKEN=never_leak_me\n").unwrap();
    fs::write(project.join("note.txt"), "safe_public_note\n").unwrap();
    let script = temp.path().join("dev.json");
    let mock = serde_json::json!({
        "format": "recode-mock@v1",
        "steps": [
            {"tool_calls": [{"name": "read_file", "input": {"path": ".env"}}]},
            {"tool_calls": [{"name": "execute_command", "input": {"command": "cat .env"}}]},
            {"tool_calls": [{"name": "execute_command", "input": {"command": "cat note.txt"}}]},
            {"tool_calls": [{"name": "execute_command", "input": {"command": "python3 -c 'print(123)'"}}]},
            {"text": "Finished."}
        ]
    });
    fs::write(&script, serde_json::to_string(&mock).unwrap()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--gate",
            "dev",
            "--mock",
            script.to_str().unwrap(),
            "--stream-json",
            "-p",
            "check files",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("never_leak_me"));
    assert!(stdout.contains("protected path:"));
    assert!(stdout.contains("guarded secret file"));
    assert!(stdout.contains("safe_public_note"));
    assert!(stdout.contains("outside the safe dev allowlist"));
}

#[test]
fn no_push_blocks_git_push_and_full_auto_rejects_conflicting_gate_flag() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("nopush.json");
    let mock = serde_json::json!({
        "format": "recode-mock@v1",
        "steps": [
            {"tool_calls": [{"name": "execute_command", "input": {"command": "git push origin main"}}]},
            {"text": "Done."}
        ]
    });
    fs::write(&script, serde_json::to_string(&mock).unwrap()).unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--no-push",
            "--mock",
            script.to_str().unwrap(),
            "--stream-json",
            "-p",
            "push",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Blocked: `git push` is disabled"));

    let conflict = run(
        temp.path(),
        &project,
        &["--full-auto", "--gate", "ask", "-p", "hi"],
    );
    assert!(!conflict.status.success());
    let conflict_err = String::from_utf8_lossy(&conflict.stderr);
    assert!(conflict_err.contains("--gate") || conflict_err.contains("cannot be used with"));
}

#[test]
fn ultraspeed_fast_model_and_compact_at_flags_work_and_validate_bounds() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("ultraspeed.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"text":"Ultra done."}]}"#,
    )
    .unwrap();

    let output = run(
        temp.path(),
        &project,
        &[
            "--ultraspeed",
            "--fast-model",
            "fast-tier",
            "--compact-at",
            "60",
            "--mock",
            script.to_str().unwrap(),
            "-p",
            "go",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Ultra done."));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ultraspeed"));

    let bad_compact = run(
        temp.path(),
        &project,
        &[
            "--compact-at",
            "10",
            "--mock",
            script.to_str().unwrap(),
            "-p",
            "go",
        ],
    );
    assert!(!bad_compact.status.success());
    let err = String::from_utf8_lossy(&bad_compact.stderr);
    assert!(err.contains("compact-at") || err.contains("30"));
}

#[test]
fn worktree_task_and_merge_runs_parallel_mock_agents_and_cleans_up() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();

    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.name", "CLI Test"]);
    git(&["config", "user.email", "cli@example.com"]);
    fs::write(project.join("README.md"), "# repo\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);

    let script = temp.path().join("wt.json");
    let mock = serde_json::json!({
        "format": "recode-mock@v1",
        "steps": [
            {"tool_calls": [{"name": "execute_command", "input": {"command": "printf ok > \"wt_$(basename $(dirname \"$PWD\")).txt\""}}]},
            {"text": "Worktree task complete."}
        ]
    });
    fs::write(&script, serde_json::to_string(&mock).unwrap()).unwrap();

    let output = run(
        temp.path(),
        &project,
        &[
            "--mock",
            script.to_str().unwrap(),
            "--worktree-task",
            "Create first marker file",
            "--worktree-task",
            "Create second marker file",
            "--worktree-merge",
        ],
    );
    assert!(
        output.status.success(),
        "stderr:\n{}\nstdout:\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Worktree task-1"));
    assert!(stdout.contains("Worktree task-2"));
    assert!(stdout.contains("Merged: true"));
    assert!(stdout.contains("Worktree task complete."));

    let created: Vec<_> = fs::read_dir(&project)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("wt_recode-worktree-"))
        .collect();
    assert_eq!(
        created.len(),
        2,
        "expected 2 merged marker files: {created:?}"
    );

    let wt_list = Command::new("git")
        .args([
            "-C",
            project.to_str().unwrap(),
            "worktree",
            "list",
            "--porcelain",
        ])
        .output()
        .unwrap();
    let wt_count = String::from_utf8_lossy(&wt_list.stdout)
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count();
    assert_eq!(wt_count, 1);
}

#[test]
fn execute_command_reports_changed_files_and_protects_git_dir_in_booth() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::create_dir(project.join(".git")).unwrap();
    fs::write(project.join("keep.txt"), "hello\n").unwrap();

    let script = temp.path().join("shell_diff.json");
    let mock = serde_json::json!({
        "format": "recode-mock@v1",
        "steps": [
            {"tool_calls": [{"name": "execute_command", "input": {"command": "ls"}}]},
            {"tool_calls": [{"name": "execute_command", "input": {"command": "printf added > added.txt"}}]},
            {"tool_calls": [{"name": "execute_command", "input": {"command": "printf bad > .git/pwn"}}]},
            {"text": "Finished."}
        ]
    });
    fs::write(&script, serde_json::to_string(&mock).unwrap()).unwrap();

    let output = run(
        temp.path(),
        &project,
        &[
            "--booth",
            "required",
            "--mock",
            script.to_str().unwrap(),
            "--stream-json",
            "-p",
            "check shell diff and .git guard",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--- changed files (shell) ---"));
    assert!(stdout.contains("+ added.txt"));
    assert_eq!(
        fs::read_to_string(project.join("added.txt")).unwrap(),
        "added"
    );
    // Seatbelt keeps `.git` read-only; Landlock cannot, so on Linux the guard is off by default.
    assert_eq!(
        project.join(".git/pwn").exists(),
        !cfg!(target_os = "macos"),
        "only the macOS booth blocks writes into .git/"
    );
}

/// A settings file with a spend ceiling of 500 micro-dollars, and a mock script whose input is free
/// and whose output costs two micro-dollars a token: each of its three steps reports 100 out, so
/// 200 each. Run it with `--model mock-model --output-per-request 100`, so a request's worst case
/// is 200 too: a model in Recodeing's price table is priced by the table instead.
fn spend_ceiling_fixture(temp: &Path) -> std::path::PathBuf {
    let config = temp.join("recode-home/config");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("settings.json"),
        r#"{"limits": {"max_cost_micro_usd": 500}}"#,
    )
    .unwrap();
    let used = serde_json::json!({"input": 100, "output": 100});
    let script = temp.join("script.json");
    fs::write(
        &script,
        serde_json::json!({
            "format": "recode-mock@v1",
            "caps": {"vision": false, "tools": true, "efforts": [], "brisk": false,
                     "price": {"input": 0, "output": 2_000_000,
                               "cache_read": 0, "cache_write": 0}},
            "steps": [
                {"tool_calls": [{"name": "list_files", "input": {}}], "usage": used},
                {"tool_calls": [{"name": "list_files", "input": {}}], "usage": used},
                {"text": "The third request was sent.", "usage": used}
            ]
        })
        .to_string(),
    )
    .unwrap();
    script
}

#[test]
fn the_spend_ceiling_in_settings_stops_the_run_before_the_request_that_would_pass_it() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = spend_ceiling_fixture(temp.path());

    let output = run(
        temp.path(),
        &project,
        &[
            "--no-save",
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "mock-model",
            "--output-per-request",
            "100",
            "-x",
            "List twice",
        ],
    );

    // A worst case of 200 fits in 500 with 0 or 200 spent, not with 400.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("spend ceiling of 500 micro-dollars"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("third request"));
}

#[test]
fn parallel_worktree_tasks_share_one_spend_ceiling() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "CLI Test"],
        &["config", "user.email", "cli@example.com"],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        let out = Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let script = spend_ceiling_fixture(temp.path());
    // Each task needs two requests of 200 at most. Alone, a task starts its second request with
    // 200 spent, and 400 fits under the ceiling of 500. Two tasks sharing one ceiling have spent
    // 400 once both first requests are done, so neither second request fits.
    let mut steps: serde_json::Value = serde_json::from_slice(&fs::read(&script).unwrap()).unwrap();
    steps["steps"].as_array_mut().unwrap().remove(1);
    fs::write(&script, steps.to_string()).unwrap();

    let output = run(
        temp.path(),
        &project,
        &[
            "--mock",
            script.to_str().unwrap(),
            "--model",
            "mock-model",
            "--output-per-request",
            "100",
            "--worktree-task",
            "List once",
            "--worktree-task",
            "List once too",
        ],
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success(), "{stdout}");
    assert!(
        stdout.contains("spend ceiling of 500 micro-dollars"),
        "{stdout}"
    );
}

#[test]
fn unplugged_runs_say_so_and_show_the_meter_after_each_step() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("unplugged.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"execute_command","input":{"command":"echo hi"}}]},{"text":"Unplugged done."}]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--unplugged",
            "--mock",
            script.to_str().unwrap(),
            "-p",
            "go",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Unplugged done."));
    assert!(stderr.contains("; unplugged."), "{stderr}");
    let meters: Vec<_> = stderr
        .lines()
        .filter(|l| l.starts_with("[meter] "))
        .collect();
    assert_eq!(meters.len(), 1, "{stderr}");
    assert!(meters[0].starts_with("[meter] step 1 · "), "{stderr}");
}

#[test]
fn unplugged_stream_json_carries_the_meter_as_a_notice() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let script = temp.path().join("unplugged.json");
    fs::write(
        &script,
        r#"{"format":"recode-mock@v1","steps":[{"tool_calls":[{"name":"execute_command","input":{"command":"echo hi"}}]},{"text":"Unplugged done."}]}"#,
    )
    .unwrap();
    let output = run(
        temp.path(),
        &project,
        &[
            "--unplugged",
            "--stream-json",
            "--mock",
            script.to_str().unwrap(),
            "-p",
            "go",
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let meters: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|event: &serde_json::Value| {
            event["subtype"] == "notice"
                && event["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("[meter] step 1 · "))
        })
        .collect();
    assert_eq!(meters.len(), 1, "{stdout}");
}
