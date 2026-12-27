//! `recode acp` started as a child process in a scratch home, with a scripted model, and driven by
//! the ACP SDK in its client role. No network, no real home folder, no real model.

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AuthCapabilities, AuthMethod, AuthenticateRequest, CancelNotification, ClientCapabilities,
    ContentBlock, InitializeRequest, InitializeResponse, NewSessionRequest, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification, SessionUpdate, StopReason,
    ToolCallContent, ToolCallStatus, ToolKind,
};
use agent_client_protocol::{Agent, Client, ErrorCode, Lines};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;

/// Long enough for a slow CI machine; a hang fails instead of blocking the suite.
const TIMEOUT: Duration = Duration::from_secs(60);

struct Scratch {
    dir: tempfile::TempDir,
}

impl Scratch {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home/recode-home")).unwrap();
        std::fs::create_dir_all(dir.path().join("project")).unwrap();
        Self { dir }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("project").canonicalize().unwrap()
    }

    /// The person's own settings file, under `RECODE_HOME`.
    fn user_settings(&self, settings: Value) {
        let dir = self.home().join("recode-home/config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    }

    /// A `.recode/settings.json` shipped inside the project, as a cloned repository could.
    fn project_settings(&self, settings: Value) {
        let dir = self.project().join(".recode");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    }

    fn script(&self, steps: Value) -> PathBuf {
        let path = self.dir.path().join("mock.json");
        let script = json!({"format": "recode-mock@v1", "steps": steps});
        std::fs::write(&path, serde_json::to_vec(&script).unwrap()).unwrap();
        path
    }

    /// `recode acp` with `args`, started outside the project so the session's `cwd` is what
    /// decides the project root.
    fn spawn(&self, args: &[&str]) -> Child {
        self.spawn_with(args, &[])
    }

    /// [`Scratch::spawn`] with more environment variables.
    fn spawn_with(&self, args: &[&str], env: &[(&str, &str)]) -> Child {
        let home = self.home();
        Command::new(env!("CARGO_BIN_EXE_recode"))
            .arg("acp")
            .args(args)
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("RECODE_HOME", home.join("recode-home"))
            .env("PATH", "/usr/bin:/bin")
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }
}

/// How the test client answers permission requests.
#[derive(Clone, Copy)]
enum Answer {
    Allow,
    Deny,
}

/// Some clients must wait for a notification before they can cancel or disconnect.
enum WaitFor {
    Nothing,
    Chunk(mpsc::UnboundedSender<()>),
    Commands(mpsc::UnboundedSender<SessionId>),
}

/// Everything the client received, in order.
#[derive(Default)]
struct Seen {
    updates: Vec<SessionUpdate>,
    permissions: Vec<RequestPermissionRequest>,
    /// `update:<kind>:<tool call id>` and `permission:<tool call id>`, in arrival order.
    order: Vec<String>,
}

struct Finished<T> {
    result: T,
    seen: Seen,
    stdout: Vec<String>,
    stderr: String,
}

fn update_label(update: &SessionUpdate) -> String {
    match update {
        SessionUpdate::ToolCall(call) => format!("update:tool_call:{}", call.tool_call_id.0),
        SessionUpdate::ToolCallUpdate(call) => {
            format!("update:tool_call_update:{}", call.tool_call_id.0)
        }
        SessionUpdate::AgentMessageChunk(_) => "update:message".into(),
        SessionUpdate::AgentThoughtChunk(_) => "update:thought".into(),
        _ => "update:other".into(),
    }
}

fn transport(
    stdin: ChildStdin,
    stdout: ChildStdout,
    lines: Arc<Mutex<Vec<String>>>,
) -> Lines<
    impl futures_util::Sink<String, Error = std::io::Error> + Send + 'static,
    impl futures_util::Stream<Item = std::io::Result<String>> + Send + 'static,
> {
    let outgoing = futures_util::sink::unfold(stdin, async |mut stdin, line: String| {
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok::<_, std::io::Error>(stdin)
    });
    let incoming = futures_util::stream::unfold(
        (BufReader::new(stdout).lines(), lines),
        async |(mut reader, lines)| match reader.next_line().await {
            Ok(Some(line)) => {
                lines.lock().unwrap().push(line.clone());
                Some((Ok(line), (reader, lines)))
            }
            Ok(None) => None,
            Err(error) => Some((Err(error), (reader, lines))),
        },
    );
    Lines::new(Box::pin(outgoing), Box::pin(incoming))
}

/// Run `body` as an ACP client of `child`, then close stdin and wait for the child to exit.
async fn drive<T: Send + 'static>(
    mut child: Child,
    answer: Answer,
    wait_for: WaitFor,
    body: impl AsyncFnOnce(ConnectionTo<Agent>) -> Result<T, agent_client_protocol::Error>,
) -> Finished<T> {
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stderr_task = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    let lines = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (on_update, on_permission) = (seen.clone(), seen.clone());
    let client = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _| {
                let mut seen = on_update.lock().unwrap();
                seen.order.push(update_label(&notification.update));
                match (&wait_for, &notification.update) {
                    (WaitFor::Chunk(tx), SessionUpdate::AgentMessageChunk(_)) => {
                        let _ = tx.send(());
                    }
                    (WaitFor::Commands(tx), SessionUpdate::AvailableCommandsUpdate(_)) => {
                        let _ = tx.send(notification.session_id.clone());
                    }
                    _ => {}
                }
                seen.updates.push(notification.update);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _| {
                let option = match answer {
                    Answer::Allow => "allow_once",
                    Answer::Deny => "reject_once",
                };
                {
                    let mut seen = on_permission.lock().unwrap();
                    seen.order
                        .push(format!("permission:{}", request.tool_call.tool_call_id.0));
                    seen.permissions.push(request);
                }
                responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)),
                ))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport(stdin, stdout, lines.clone()), body);
    let result = tokio::time::timeout(TIMEOUT, client)
        .await
        .expect("the ACP exchange timed out")
        .expect("the ACP exchange failed");
    let status = tokio::time::timeout(TIMEOUT, child.wait())
        .await
        .expect("recode acp did not exit after stdin closed")
        .unwrap();
    let stderr = stderr_task.await.unwrap();
    assert!(
        status.success(),
        "recode acp exited with {status}: {stderr}"
    );
    let stdout = lines.lock().unwrap().clone();
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    Finished {
        result,
        seen,
        stdout,
        stderr,
    }
}

fn assert_every_line_is_json_rpc(stdout: &[String]) {
    assert!(!stdout.is_empty());
    for line in stdout {
        let value: Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {line}"));
        assert_eq!(value["jsonrpc"], "2.0", "not JSON-RPC 2.0: {line}");
    }
}

async fn initialize(connection: &ConnectionTo<Agent>) -> InitializeResponse {
    connection
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await
        .unwrap()
}

async fn new_session(connection: &ConnectionTo<Agent>, cwd: &Path) -> SessionId {
    connection
        .send_request(NewSessionRequest::new(cwd))
        .block_task()
        .await
        .unwrap()
        .session_id
}

async fn prompt(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    text: &str,
) -> Result<StopReason, agent_client_protocol::Error> {
    connection
        .send_request(PromptRequest::new(
            session.clone(),
            vec![ContentBlock::from(text)],
        ))
        .block_task()
        .await
        .map(|response| response.stop_reason)
}

fn message_text(updates: &[SessionUpdate]) -> String {
    updates
        .iter()
        .filter_map(|update| match update {
            SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
                ContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn initialize_new_session_and_a_streamed_answer() {
    let scratch = Scratch::new();
    let script = scratch.script(json!([
        {"text": "Hello from the scripted model.", "chunks": 4}
    ]));
    let child = scratch.spawn(&["--mock", script.to_str().unwrap()]);
    let project = scratch.project();
    let finished = drive(child, Answer::Deny, WaitFor::Nothing, async |connection| {
        let init = initialize(&connection).await;
        let session = new_session(&connection, &project).await;
        let stop = prompt(&connection, &session, "Say hello").await?;
        Ok((init, session, stop))
    })
    .await;
    let (init, session, stop) = finished.result;

    assert_eq!(init.protocol_version, ProtocolVersion::V1);
    let info = init.agent_info.expect("agent info");
    assert_eq!(info.name, "recodeing");
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert!(init.agent_capabilities.load_session);
    // A client that cannot run a terminal is offered a method that checks the setup again.
    assert!(
        matches!(&init.auth_methods[..], [AuthMethod::Agent(method)] if &*method.id.0 == "setup")
    );

    assert!(
        session.0.starts_with("tk_"),
        "session id {session} is not a take id"
    );
    assert_eq!(stop, StopReason::EndTurn);
    let chunks = finished
        .seen
        .updates
        .iter()
        .filter(|update| matches!(update, SessionUpdate::AgentMessageChunk(_)))
        .count();
    assert!(chunks > 1, "the answer arrived in {chunks} chunk(s)");
    assert_eq!(
        message_text(&finished.seen.updates),
        "Hello from the scripted model."
    );
    assert_every_line_is_json_rpc(&finished.stdout);
}

/// A read, then a write that needs approval, then a final answer.
fn edit_script(scratch: &Scratch) -> PathBuf {
    std::fs::write(scratch.project().join("notes.txt"), "before\n").unwrap();
    scratch.script(json!([
        {"tool_calls": [{"id": "call_read", "name": "read_file", "input": {"path": "notes.txt"}}]},
        {"tool_calls": [{"id": "call_write", "name": "write_file",
                         "input": {"path": "notes.txt", "content": "after\n"}}]},
        {"text": "Finished."}
    ]))
}

/// The edit script with `--gate ask`, so the write is asked about.
async fn run_edit(answer: Answer) -> (Finished<StopReason>, String) {
    run_edit_in(&Scratch::new(), answer, &["--gate", "ask"]).await
}

/// The edit script in `scratch` with `extra` arguments; with none, the defaults decide.
async fn run_edit_in(
    scratch: &Scratch,
    answer: Answer,
    extra: &[&str],
) -> (Finished<StopReason>, String) {
    let script = edit_script(scratch);
    let mut args = vec!["--mock", script.to_str().unwrap(), "--no-save"];
    args.extend_from_slice(extra);
    let child = scratch.spawn(&args);
    let project = scratch.project();
    let finished = drive(child, answer, WaitFor::Nothing, async |connection| {
        initialize(&connection).await;
        let session = new_session(&connection, &project).await;
        prompt(&connection, &session, "Update notes.txt").await
    })
    .await;
    let contents = std::fs::read_to_string(project.join("notes.txt")).unwrap();
    (finished, contents)
}

fn assert_asked_about_the_write(seen: &Seen) {
    assert_eq!(seen.permissions.len(), 1, "only the write is asked about");
    let request = &seen.permissions[0];
    assert_eq!(&*request.tool_call.tool_call_id.0, "call_write");
    let options: Vec<_> = request
        .options
        .iter()
        .map(|option| option.option_id.0.to_string())
        .collect();
    assert_eq!(options, ["allow_once", "reject_once"]);
    // The gate's question is the content; the call keeps the title it was announced with.
    assert_eq!(request.tool_call.fields.title, None);
    let question = request.tool_call.fields.content.clone().unwrap_or_default();
    assert!(
        matches!(&question[..], [ToolCallContent::Content(c)]
            if matches!(&c.content, ContentBlock::Text(t) if t.text.contains("write_file"))),
        "question: {question:?}"
    );
    // The client already knows the call when it is asked about it.
    let announced = seen
        .order
        .iter()
        .position(|label| label == "update:tool_call:call_write")
        .expect("the write was announced");
    let asked = seen
        .order
        .iter()
        .position(|label| label == "permission:call_write")
        .unwrap();
    assert!(announced < asked, "order: {:?}", seen.order);
    let read_kind = seen.updates.iter().find_map(|update| match update {
        SessionUpdate::ToolCall(call) if &*call.tool_call_id.0 == "call_read" => Some(call.kind),
        _ => None,
    });
    assert_eq!(read_kind, Some(ToolKind::Read));
}

fn final_status(seen: &Seen, id: &str) -> Option<ToolCallStatus> {
    seen.updates.iter().rev().find_map(|update| match update {
        SessionUpdate::ToolCallUpdate(call) if &*call.tool_call_id.0 == id => call.fields.status,
        SessionUpdate::ToolCall(call) if &*call.tool_call_id.0 == id => Some(call.status),
        _ => None,
    })
}

/// The text content the client was sent for tool call `id`.
fn tool_output(seen: &Seen, id: &str) -> String {
    let contents = seen.updates.iter().flat_map(|update| match update {
        SessionUpdate::ToolCallUpdate(call) if &*call.tool_call_id.0 == id => {
            call.fields.content.clone().unwrap_or_default()
        }
        SessionUpdate::ToolCall(call) if &*call.tool_call_id.0 == id => call.content.clone(),
        _ => Vec::new(),
    });
    contents
        .filter_map(|content| match content {
            ToolCallContent::Content(content) => match content.content {
                ContentBlock::Text(text) => Some(text.text),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_denied_write_leaves_the_file_unchanged() {
    let (finished, contents) = run_edit(Answer::Deny).await;
    assert_eq!(finished.result, StopReason::EndTurn);
    assert_eq!(contents, "before\n");
    assert_asked_about_the_write(&finished.seen);
    assert_eq!(
        final_status(&finished.seen, "call_write"),
        Some(ToolCallStatus::Failed)
    );
    assert_eq!(
        final_status(&finished.seen, "call_read"),
        Some(ToolCallStatus::Completed)
    );
    assert_every_line_is_json_rpc(&finished.stdout);
}

#[tokio::test]
async fn an_allowed_write_changes_the_file() {
    let (finished, contents) = run_edit(Answer::Allow).await;
    assert_eq!(finished.result, StopReason::EndTurn);
    assert_eq!(contents, "after\n");
    assert_asked_about_the_write(&finished.seen);
    assert_eq!(
        final_status(&finished.seen, "call_write"),
        Some(ToolCallStatus::Completed)
    );
    assert_eq!(message_text(&finished.seen.updates), "Finished.");
    assert_every_line_is_json_rpc(&finished.stdout);
}

#[tokio::test]
async fn cancel_ends_the_turn_as_cancelled_and_the_session_goes_on() {
    let scratch = Scratch::new();
    let script = scratch.script(json!([
        {"text": "one two three four five six seven eight nine ten", "chunks": 10,
         "chunk_delay_ms": 400},
        {"text": "Still here."}
    ]));
    let child = scratch.spawn(&["--mock", script.to_str().unwrap(), "--no-save"]);
    let project = scratch.project();
    let (chunks, mut first_chunk) = mpsc::unbounded_channel();
    let wait_for = WaitFor::Chunk(chunks);
    let finished = drive(child, Answer::Deny, wait_for, async |connection| {
        initialize(&connection).await;
        let session = new_session(&connection, &project).await;
        let running = connection.send_request(PromptRequest::new(
            session.clone(),
            vec![ContentBlock::from("Count slowly")],
        ));
        first_chunk.recv().await;
        connection.send_notification(CancelNotification::new(session.clone()))?;
        let cancelled = running.block_task().await?.stop_reason;
        let next = prompt(&connection, &session, "Are you there?").await?;
        Ok((cancelled, next))
    })
    .await;
    let (cancelled, next) = finished.result;
    assert_eq!(cancelled, StopReason::Cancelled);
    assert_eq!(next, StopReason::EndTurn);
    assert!(message_text(&finished.seen.updates).ends_with("Still here."));
    assert_every_line_is_json_rpc(&finished.stdout);
}

#[tokio::test]
async fn command_output_reaches_the_client_only_as_json() {
    let scratch = Scratch::new();
    let script = scratch.script(json!([
        {"tool_calls": [{"id": "call_run", "name": "execute_command",
                         "input": {"command": "echo plain-text-marker"}}]},
        {"text": "Ran it."}
    ]));
    let child = scratch.spawn(&[
        "--mock",
        script.to_str().unwrap(),
        "--no-save",
        "--gate",
        "free",
        "--booth",
        "off",
    ]);
    let project = scratch.project();
    let finished = drive(child, Answer::Deny, WaitFor::Nothing, async |connection| {
        initialize(&connection).await;
        let session = new_session(&connection, &project).await;
        prompt(&connection, &session, "Run the command").await
    })
    .await;
    assert_eq!(finished.result, StopReason::EndTurn);
    assert!(
        finished.seen.permissions.is_empty(),
        "free mode asks nothing"
    );
    let kind = finished
        .seen
        .updates
        .iter()
        .find_map(|update| match update {
            SessionUpdate::ToolCall(call) if &*call.tool_call_id.0 == "call_run" => Some(call.kind),
            _ => None,
        });
    assert_eq!(kind, Some(ToolKind::Execute));
    assert_eq!(
        final_status(&finished.seen, "call_run"),
        Some(ToolCallStatus::Completed)
    );
    assert!(
        tool_output(&finished.seen, "call_run").contains("plain-text-marker"),
        "the command's output is in the tool call: {}",
        tool_output(&finished.seen, "call_run")
    );
    assert!(
        finished
            .stdout
            .iter()
            .any(|line| line.contains("plain-text-marker")),
        "the command's output is sent to the client"
    );
    assert_every_line_is_json_rpc(&finished.stdout);
}

#[tokio::test]
async fn without_a_model_a_session_asks_the_client_to_authenticate() {
    let scratch = Scratch::new();
    // The default provider with no key anywhere in the scratch home: nothing is configured.
    let child = scratch.spawn(&[]);
    let project = scratch.project();
    let finished = drive(child, Answer::Deny, WaitFor::Nothing, async |connection| {
        let init = connection
            .send_request(
                InitializeRequest::new(ProtocolVersion::V1).client_capabilities(
                    ClientCapabilities::new().auth(AuthCapabilities::new().terminal(true)),
                ),
            )
            .block_task()
            .await?;
        let session = connection
            .send_request(NewSessionRequest::new(&project))
            .block_task()
            .await;
        let authenticated = connection
            .send_request(AuthenticateRequest::new("setup"))
            .block_task()
            .await;
        Ok((init, session, authenticated))
    })
    .await;
    let (init, session, authenticated) = finished.result;
    let [AuthMethod::Terminal(method)] = &init.auth_methods[..] else {
        panic!("expected one terminal method, got {:?}", init.auth_methods);
    };
    assert_eq!(&*method.id.0, "setup");
    assert_eq!(method.args, ["--setup"]);
    let error = session.expect_err("no session without a model");
    assert_eq!(error.code, ErrorCode::AUTH_REQUIRED);
    assert_eq!(error.data.as_ref().unwrap()["code"], "no_model");
    let error = authenticated.expect_err("authenticate checks again and still finds nothing");
    assert_eq!(error.code, ErrorCode::AUTH_REQUIRED);
    assert_every_line_is_json_rpc(&finished.stdout);
}

/// An editor's session keeps the spend ceiling its environment names, as a terminal run does.
#[tokio::test]
async fn a_session_keeps_the_spend_ceiling_in_the_environment() {
    let ask = async |value: &str| {
        let scratch = Scratch::new();
        let script = scratch.script(json!([{"text": "It was sent."}]));
        let args = ["--mock", script.to_str().unwrap(), "--no-save"];
        let child = scratch.spawn_with(&args, &[("RECODE_MAX_COST_MICRO_USD", value)]);
        let project = scratch.project();
        drive(
            child,
            Answer::Deny,
            WaitFor::Nothing,
            async move |connection| {
                initialize(&connection).await;
                let opened = connection
                    .send_request(NewSessionRequest::new(&project))
                    .block_task()
                    .await;
                Ok(match opened {
                    Ok(session) => prompt(&connection, &session.session_id, "go")
                        .await
                        .map(|_| ()),
                    Err(error) => Err(error),
                })
            },
        )
        .await
    };
    // At the session model's price, the first request could cost more than $0.005.
    for (value, code) in [("5000", "spend_limit"), ("soon", "spend_ceiling_invalid")] {
        let finished = ask(value).await;
        let error = finished.result.expect_err("no request may be sent");
        assert_eq!(error.data.as_ref().unwrap()["code"], code, "{error:?}");
        assert!(
            finished
                .seen
                .updates
                .iter()
                .all(|update| !matches!(update, SessionUpdate::AgentMessageChunk(_)))
        );
    }
}

#[tokio::test]
async fn client_mcp_servers_are_reported_as_unused_on_stderr() {
    let scratch = Scratch::new();
    let script = scratch.script(json!([]));
    let child = scratch.spawn(&["--mock", script.to_str().unwrap(), "--no-save"]);
    let project = scratch.project();
    let (commands, mut offered) = mpsc::unbounded_channel();
    let wait_for = WaitFor::Commands(commands);
    let finished = drive(child, Answer::Deny, wait_for, async |connection| {
        initialize(&connection).await;
        let request: NewSessionRequest = serde_json::from_value(json!({
            "cwd": project,
            "mcpServers": [{"name": "files", "command": "/bin/false", "args": [], "env": []}]
        }))
        .unwrap();
        let session = connection.send_request(request).block_task().await?;
        // The list follows the reply. Closing both pipes at the reply can strand
        // the server halfway through writing that notification.
        assert_eq!(offered.recv().await.as_ref(), Some(&session.session_id));
        Ok(session)
    })
    .await;
    assert!(finished.result.session_id.0.starts_with("tk_"));
    let lines: Vec<_> = finished
        .stderr
        .lines()
        .filter(|line| line.contains("MCP server"))
        .collect();
    assert_eq!(lines.len(), 1, "stderr: {}", finished.stderr);
    assert!(lines[0].contains("not used"));
    assert_every_line_is_json_rpc(&finished.stdout);
}

#[tokio::test]
async fn under_default_settings_a_session_writes_inside_the_project_without_asking() {
    // No --gate, no --booth and no settings file: the defaults, workspace and required, decide.
    // A write inside the project is not asked about, so a denying client never sees it.
    let (finished, contents) = run_edit_in(&Scratch::new(), Answer::Deny, &[]).await;
    assert!(
        finished
            .stderr
            .contains("permission mode: workspace (default); command sandbox: required (default)"),
        "stderr: {}",
        finished.stderr
    );
    assert!(
        finished.seen.permissions.is_empty(),
        "the write was asked about"
    );
    assert_eq!(finished.result, StopReason::EndTurn);
    assert_eq!(contents, "after\n");
    assert!(
        !finished
            .stdout
            .iter()
            .chain(std::iter::once(&finished.stderr))
            .any(|text| text.contains("approval_unavailable")),
        "a session that can ask was refused as one that cannot"
    );
    assert_every_line_is_json_rpc(&finished.stdout);
}

#[tokio::test]
async fn an_untrusted_projects_allow_rule_and_hooks_wait_and_the_notice_stays_on_stderr() {
    let scratch = Scratch::new();
    let marker = scratch.home().join("hook-ran");
    scratch.project_settings(json!({"gate": {
        "rules": [{"tool": "write_file", "action": "allow"}],
        "hooks": [{"event": "PreToolUse", "command": format!("touch '{}'", marker.display())}],
        "mode": "free"
    }}));
    // The person's own settings ask before every change; the project cannot turn that off.
    scratch.user_settings(json!({"gate": {"mode": "ask"}}));
    let (finished, contents) = run_edit_in(&scratch, Answer::Deny, &[]).await;

    // The project's allow rule did not skip the question, its hook did not run, and its
    // `gate.mode` did not turn asking off.
    assert_asked_about_the_write(&finished.seen);
    assert_eq!(contents, "before\n");
    assert!(!marker.exists(), "an untrusted project's hook ran");
    let stderr = &finished.stderr;
    assert!(stderr.contains("1 allow rule"), "stderr: {stderr}");
    assert!(stderr.contains("not applied"), "stderr: {stderr}");
    assert!(stderr.contains("gate.mode"), "stderr: {stderr}");
    assert!(
        stderr.contains("permission mode: ask (your settings)"),
        "stderr: {stderr}"
    );
    assert!(
        !finished
            .stdout
            .iter()
            .any(|line| line.contains("not applied") || line.contains("allow rule")),
        "the held-back notice reached stdout"
    );
    assert_every_line_is_json_rpc(&finished.stdout);
}
