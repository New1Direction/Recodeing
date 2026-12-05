//! The ACP connection: the handshake, sessions, prompts and cancel.

use crate::error::AcpError;
use crate::session::{self, Running, SessionHandle, rpc_error};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, AuthMethod, AuthMethodAgent, AuthMethodTerminal, AuthenticateRequest,
    AuthenticateResponse, CancelNotification, Implementation, InitializeRequest,
    InitializeResponse, NewSessionRequest, NewSessionResponse, PromptRequest, PromptResponse,
    SessionId,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent as AcpAgent, Client, ConnectTo, Error, ErrorCode, Stdio};
use recode_agent::Agent;
use recode_core::Coded;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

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
}

/// A session's agent, ready for its first prompt.
pub struct OpenedSession {
    pub agent: Agent,
    /// The project root, canonical, as the agent uses it.
    pub root: PathBuf,
    /// The saved take's id, or the in-memory id when nothing is saved.
    pub session_id: String,
}

/// Why a session could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// No model is set up. The client is told to authenticate, which runs the setup.
    #[error("no model is set up: {0}")]
    NoModel(String),
    /// Anything else, with Recodeing's error code.
    #[error("{message}")]
    Failed { code: &'static str, message: String },
}

impl Coded for OpenError {
    fn code(&self) -> &'static str {
        match self {
            Self::NoModel(_) => "no_model",
            Self::Failed { code, .. } => code,
        }
    }
}

struct Server {
    factory: Arc<dyn SessionFactory>,
    version: String,
    sessions: Mutex<HashMap<SessionId, Arc<SessionHandle>>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

/// Serve one ACP connection on stdin and stdout until stdin closes. Nothing else is written to
/// stdout; diagnostics go to stderr.
pub async fn serve_stdio(factory: Arc<dyn SessionFactory>, version: &str) -> Result<(), AcpError> {
    serve(factory, version, Stdio::new()).await
}

async fn serve(
    factory: Arc<dyn SessionFactory>,
    version: &str,
    transport: impl ConnectTo<AcpAgent> + 'static,
) -> Result<(), AcpError> {
    let server = Arc::new(Server {
        factory,
        version: version.to_owned(),
        sessions: Mutex::new(HashMap::new()),
        workers: Mutex::new(Vec::new()),
    });
    let (initialize, authenticate, new_session, prompt, cancel) = (
        server.clone(),
        server.clone(),
        server.clone(),
        server.clone(),
        server.clone(),
    );
    let result = AcpAgent
        .v1()
        .name("recodeing")
        .on_receive_request(
            async move |request: InitializeRequest, responder: Responder<InitializeResponse>, _| {
                responder.respond(initialize.initialize(&request))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: AuthenticateRequest,
                        responder: Responder<AuthenticateResponse>,
                        _| { authenticate.authenticate(&request, responder) },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest,
                        responder: Responder<NewSessionResponse>,
                        connection: ConnectionTo<Client>| {
                new_session.new_session(request, responder, connection)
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
        .connect_to(transport)
        .await;
    server.shutdown().await;
    result.map_err(|error| AcpError::Connection(error.to_string()))
}

impl Server {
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
            .agent_capabilities(AgentCapabilities::new())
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
        if !request.cwd.is_absolute() {
            return responder.respond_with_error(rpc_error(
                ErrorCode::INVALID_PARAMS,
                "cwd_not_absolute",
                "the session's cwd must be an absolute path",
            ));
        }
        if !request.mcp_servers.is_empty() {
            eprintln!(
                "[acp: the client passed {} MCP server(s); Recodeing does not start client MCP servers yet, so they are not used]",
                request.mcp_servers.len()
            );
        }
        if !request.additional_directories.is_empty() {
            eprintln!(
                "[acp: the client passed {} additional directories; only the session's cwd is used]",
                request.additional_directories.len()
            );
        }
        let server = self.clone();
        let worker = tokio::spawn(async move {
            let opened = server.factory.open(request.cwd).await;
            let sent = match opened {
                Ok(opened) => {
                    let id = server.start_session(opened, connection);
                    responder.respond(NewSessionResponse::new(id))
                }
                Err(OpenError::NoModel(missing)) => {
                    responder.respond_with_error(no_model(&missing))
                }
                Err(error) => responder.respond_with_error(rpc_error(
                    ErrorCode::INTERNAL_ERROR,
                    error.code(),
                    error.to_string(),
                )),
            };
            if sent.is_err() {
                eprintln!("[acp: the answer to session/new could not be sent]");
            }
        });
        self.keep(worker);
        Ok(())
    }

    fn start_session(&self, opened: OpenedSession, connection: ConnectionTo<Client>) -> SessionId {
        let OpenedSession {
            agent,
            root,
            session_id,
        } = opened;
        let id = SessionId::new(session_id);
        let (jobs, receiver) = mpsc::unbounded_channel();
        let running = Arc::new(Running::default());
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id.clone(),
                Arc::new(SessionHandle::new(jobs, running.clone())),
            );
        let worker = tokio::spawn(session::run(
            agent,
            root,
            id.clone(),
            connection,
            running,
            receiver,
        ));
        self.keep(worker);
        id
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

fn no_model(missing: &str) -> Error {
    rpc_error(
        ErrorCode::AUTH_REQUIRED,
        "no_model",
        format!("No model is set up. {missing}"),
    )
}
