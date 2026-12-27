//! The ACP connection: the handshake, sessions, prompts and cancel. Opening a saved session again
//! is in `load.rs`.

use crate::commands;
use crate::error::AcpError;
use crate::mapping::ToolCalls;
use crate::session::{self, Running, Session, SessionHandle, rpc_error};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, AuthMethod, AuthMethodAgent, AuthMethodTerminal, AuthenticateRequest,
    AuthenticateResponse, CancelNotification, Implementation, InitializeRequest,
    InitializeResponse, LoadSessionRequest, LoadSessionResponse, NewSessionRequest,
    NewSessionResponse, PromptRequest, PromptResponse, SessionId, SessionNotification,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent as AcpAgent, Client, ConnectTo, Error, ErrorCode, Stdio};
use recode_agent::Agent;
use recode_core::{Coded, Message};
use recode_gate::end_signals::EndSignals;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

mod load;

/// A boxed future that can move between threads.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// The id of the one authentication method: setting up a model.
pub const SETUP_METHOD_ID: &str = "setup";
/// What the client appends to the configured agent command to run the setup in a terminal.
pub const SETUP_FLAG: &str = "--setup";

/// How long a closing connection waits for running turns to stop after cancelling them.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(10);

/// Builds the agent for each session. The `recode` binary implements this with the person's
/// settings and flags, so an ACP session runs like a terminal one.
pub trait SessionFactory: Send + Sync + 'static {
    /// Whether a model is set up, checked without contacting it. The error says what is
    /// missing.
    fn model_ready(&self) -> Result<(), String>;

    /// Build an agent for a session whose project root is `cwd`, an absolute path.
    fn open(&self, cwd: PathBuf) -> BoxFuture<Result<OpenedSession, OpenError>>;

    /// Whether sessions are saved, so that one can be opened again.
    fn can_load(&self) -> bool;

    /// Build an agent that goes on in the saved session `id`, in the project at `cwd`. Nothing
    /// is sent to a model.
    fn load(&self, cwd: PathBuf, id: String) -> BoxFuture<Result<ReopenedSession, OpenError>>;
}

/// A session's agent, ready for its first prompt.
pub struct OpenedSession {
    pub agent: Agent,
    /// The project root, canonical, as the agent uses it.
    pub root: PathBuf,
    /// The saved take's id, or the in-memory id when nothing is saved.
    pub session_id: String,
}

/// A saved session, ready for its next prompt.
pub struct ReopenedSession {
    pub session: OpenedSession,
    /// The conversation so far, as the person saw it.
    pub messages: Vec<Message>,
}

/// Why a session could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// No model is set up. The client is told to authenticate, which runs the setup.
    #[error("no model is set up: {0}")]
    NoModel(String),
    /// No saved session has the ID.
    #[error("{0}")]
    Unknown(String),
    /// The saved session is there and cannot go on here, for the reason that the code names.
    #[error("{message}")]
    Refused { code: &'static str, message: String },
    /// Anything else, with Recodeing's error code.
    #[error("{message}")]
    Failed { code: &'static str, message: String },
}

impl Coded for OpenError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoModel(_) => "no_model",
            Self::Unknown(_) => "unknown_session",
            Self::Refused { code, .. } | Self::Failed { code, .. } => code,
        }
    }
}

/// How the client is told.
fn open_error(error: &OpenError) -> Error {
    let kind = match error {
        OpenError::NoModel(missing) => return no_model(missing),
        OpenError::Unknown(_) => ErrorCode::RESOURCE_NOT_FOUND,
        OpenError::Refused { .. } => ErrorCode::INVALID_REQUEST,
        OpenError::Failed { .. } => ErrorCode::INTERNAL_ERROR,
    };
    rpc_error(kind, error.code(), error.to_string())
}

struct Server {
    factory: Arc<dyn SessionFactory>,
    version: String,
    sessions: Mutex<HashMap<SessionId, Arc<SessionHandle>>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

/// Serve one ACP connection on stdin and stdout until stdin closes or this program is asked to end. Nothing else is
/// written to stdout; diagnostics go to stderr.
pub async fn serve_stdio(factory: Arc<dyn SessionFactory>, version: &str) -> Result<(), AcpError> {
    let mut ends = EndSignals::listen().map_err(|error| AcpError::Connection(error.to_string()))?;
    let asked = async move {
        ends.next().await;
    };
    serve(factory, version, Stdio::new(), asked).await
}

async fn serve(
    factory: Arc<dyn SessionFactory>,
    version: &str,
    transport: impl ConnectTo<AcpAgent> + 'static,
    asked_to_end: impl Future<Output = ()>,
) -> Result<(), AcpError> {
    let server = Arc::new(Server::new(factory, version));
    let [init, auth, new, load, prompt, cancel] = std::array::from_fn(|_| server.clone());
    let connection = AcpAgent
        .v1()
        .name("recodeing")
        .on_receive_request(
            async move |request: InitializeRequest, responder: Responder<InitializeResponse>, _| {
                responder.respond(init.initialize(&request))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: AuthenticateRequest,
                        responder: Responder<AuthenticateResponse>,
                        _| { auth.authenticate(&request, responder) },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest,
                        responder: Responder<NewSessionResponse>,
                        connection: ConnectionTo<Client>| {
                new.new_session(request, responder, connection)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: LoadSessionRequest,
                        responder: Responder<LoadSessionResponse>,
                        connection: ConnectionTo<Client>| {
                load.load_session(request, responder, connection)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, _| prompt.prompt(request, responder),
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |notification: CancelNotification, _| {
                cancel.cancel(&notification.session_id);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(transport);
    let result = tokio::select! {
        ended = connection => ended,
        () = asked_to_end => Ok(()),
    };
    server.shutdown().await;
    result.map_err(|error| AcpError::Connection(error.to_string()))
}

impl Server {
    fn new(factory: Arc<dyn SessionFactory>, version: &str) -> Self {
        Self {
            factory,
            version: version.to_owned(),
            sessions: Mutex::new(HashMap::new()),
            workers: Mutex::new(Vec::new()),
        }
    }

    fn initialize(&self, request: &InitializeRequest) -> InitializeResponse {
        // A terminal method may only be offered to a client that said it can run one; others
        // get a method whose `authenticate` checks again after the person ran the setup.
        let method = if request.client_capabilities.auth.terminal {
            AuthMethod::Terminal(
                AuthMethodTerminal::new(SETUP_METHOD_ID, "Set up a model")
                    .description("Runs `recode setup` to choose a provider and save its key.")
                    .args(vec![SETUP_FLAG.to_owned()]),
            )
        } else {
            AuthMethod::Agent(
                AuthMethodAgent::new(SETUP_METHOD_ID, "Set up a model").description(
                    "Run `recode setup` in a terminal, then choose this to check again.",
                ),
            )
        };
        InitializeResponse::new(ProtocolVersion::V1)
            .agent_capabilities(AgentCapabilities::new().load_session(self.factory.can_load()))
            .auth_methods(vec![method])
            .agent_info(Implementation::new("recodeing", self.version.clone()).title("Recodeing"))
    }

    fn authenticate(
        &self,
        request: &AuthenticateRequest,
        responder: Responder<AuthenticateResponse>,
    ) -> Result<(), Error> {
        if &*request.method_id.0 != SETUP_METHOD_ID {
            return responder.respond_with_error(rpc_error(
                ErrorCode::INVALID_PARAMS,
                "unknown_auth_method",
                format!("unknown authentication method `{}`", request.method_id.0),
            ));
        }
        match self.factory.model_ready() {
            Ok(()) => responder.respond(AuthenticateResponse::new()),
            Err(missing) => responder.respond_with_error(no_model(&missing)),
        }
    }

    fn new_session(
        self: &Arc<Self>,
        request: NewSessionRequest,
        responder: Responder<NewSessionResponse>,
        connection: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        if let Some(error) = unusable(&request.cwd) {
            return responder.respond_with_error(error);
        }
        say_unused(
            request.mcp_servers.len(),
            request.additional_directories.len(),
        );
        let server = self.clone();
        let worker = tokio::spawn(async move {
            let sent = match server.factory.open(request.cwd).await {
                Ok(opened) => {
                    let id = SessionId::new(opened.session_id.clone());
                    server.start_session(
                        opened,
                        id.clone(),
                        connection.clone(),
                        ToolCalls::default(),
                    );
                    let sent = responder.respond(NewSessionResponse::new(id.clone()));
                    sent.and_then(|()| offer_commands(&connection, id))
                }
                Err(error) => responder.respond_with_error(open_error(&error)),
            };
            if sent.is_err() {
                eprintln!("[acp: the answer to session/new could not be sent]");
            }
        });
        self.keep(worker);
        Ok(())
    }

    /// Start taking prompts for a session that the client knows, or is about to know, as `id`.
    fn start_session(
        &self,
        opened: OpenedSession,
        id: SessionId,
        connection: ConnectionTo<Client>,
        calls: ToolCalls,
    ) {
        let (jobs, receiver) = mpsc::unbounded_channel();
        let running = Arc::new(Running::default());
        let handle = Arc::new(SessionHandle::new(jobs, running.clone()));
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), handle);
        let session = Session {
            agent: opened.agent,
            root: opened.root,
            id,
            connection,
            calls,
        };
        self.keep(tokio::spawn(session::run(session, running, receiver)));
    }

    fn prompt(
        &self,
        request: PromptRequest,
        responder: Responder<PromptResponse>,
    ) -> Result<(), Error> {
        let handle = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&request.session_id)
            .cloned();
        match handle {
            Some(handle) => handle.submit(request.prompt, responder),
            None => responder.respond_with_error(rpc_error(
                ErrorCode::RESOURCE_NOT_FOUND,
                "unknown_session",
                format!("no session `{}` in this connection", request.session_id),
            )),
        }
    }

    fn cancel(&self, id: &SessionId) {
        if let Some(handle) = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
        {
            handle.cancel();
        }
    }

    fn keep(&self, worker: JoinHandle<()>) {
        let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
        workers.retain(|worker| !worker.is_finished());
        workers.push(worker);
    }

    /// Cancel every running turn and give the turns a bounded time to stop, so a command is
    /// not left running and a saved take is not left mid-turn when stdin closes.
    async fn shutdown(&self) {
        let sessions: Vec<_> = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, handle)| handle)
            .collect();
        for handle in &sessions {
            handle.cancel();
        }
        drop(sessions);
        let workers: Vec<_> = self
            .workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        let all = futures_util::future::join_all(workers);
        if tokio::time::timeout(SHUTDOWN_WAIT, all).await.is_err() {
            eprintln!("[acp: a turn did not stop within 10 seconds of the connection closing]");
        }
    }
}

/// Why a session cannot be in the folder `cwd`, before anything is opened.
fn unusable(cwd: &Path) -> Option<Error> {
    (!cwd.is_absolute()).then(|| {
        rpc_error(
            ErrorCode::INVALID_PARAMS,
            "cwd_not_absolute",
            "the session's cwd must be an absolute path",
        )
    })
}

/// What the client passed for a session and Recodeing does not use goes to stderr.
fn say_unused(mcp_servers: usize, directories: usize) {
    if mcp_servers > 0 {
        eprintln!(
            "[acp: the client passed {mcp_servers} MCP server(s); Recodeing does not start client MCP servers yet, so they are not used]"
        );
    }
    if directories > 0 {
        eprintln!(
            "[acp: the client passed {directories} additional directories; only the session's cwd is used]"
        );
    }
}

/// Sent once the client knows the session.
fn offer_commands(connection: &ConnectionTo<Client>, id: SessionId) -> Result<(), Error> {
    connection.send_notification(SessionNotification::new(id, commands::offered()))
}

fn no_model(missing: &str) -> Error {
    rpc_error(
        ErrorCode::AUTH_REQUIRED,
        "no_model",
        format!("No model is set up. {missing}"),
    )
}
