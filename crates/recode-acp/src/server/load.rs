//! `session/load`: a saved conversation opened again. The client gets all of it as session
//! updates, then the answer, and the next prompt goes on from there. No model is asked.
//!
//! # Limits
//!
//! - The whole conversation is sent at once, however long it is.
//! - A session that another process has open and idle is not seen: the one that writes first goes
//!   on, and the other's next prompt is refused until the session is loaded again.

use super::{OpenedSession, Server, offer_commands, open_error, say_unused, unusable};
use crate::commands;
use crate::mapping::ToolCalls;
use crate::replay;
use crate::session::{SessionHandle, rpc_error};
use agent_client_protocol::v1::schema::{
    LoadSessionRequest, LoadSessionResponse, SessionId, SessionNotification,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Client, Error, ErrorCode};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

impl Server {
    pub(super) fn load_session(
        self: &Arc<Self>,
        request: LoadSessionRequest,
        responder: Responder<LoadSessionResponse>,
        connection: ConnectionTo<Client>,
    ) -> Result<(), Error> {
        if let Some(error) = unusable(&request.cwd) {
            return responder.respond_with_error(error);
        }
        say_unused(
            request.mcp_servers.len(),
            request.additional_directories.len(),
        );
        let id = request.session_id;
        let before = match self.set_aside(&id) {
            Ok(before) => before,
            Err(error) => return responder.respond_with_error(error),
        };
        let server = self.clone();
        let worker = tokio::spawn(async move {
            let sent = match server.reopen(request.cwd, &id, &connection).await {
                Ok((opened, calls)) => {
                    server.start_session(opened, id.clone(), connection.clone(), calls);
                    let sent = responder.respond(LoadSessionResponse::new());
                    sent.and_then(|()| offer_commands(&connection, id))
                }
                Err(error) => {
                    if let Some(before) = before {
                        server.put_back(id, before);
                    }
                    responder.respond_with_error(error)
                }
            };
            if sent.is_err() {
                eprintln!("[acp: the answer to session/load could not be sent]");
            }
        });
        self.keep(worker);
        Ok(())
    }

    /// An editor may close a thread and open it again on one connection. The session that was
    /// open takes no prompt while the saved one is read, so the two cannot part. It is refused
    /// while a prompt runs: what it writes would be missing from what is sent.
    fn set_aside(&self, id: &SessionId) -> Result<Option<Arc<SessionHandle>>, Error> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if sessions.get(id).is_some_and(|open| open.is_running()) {
            return Err(rpc_error(
                ErrorCode::INVALID_REQUEST,
                "prompt_running",
                "a prompt is running in this session; wait for it or cancel it, then load it again",
            ));
        }
        Ok(sessions.remove(id))
    }

    /// The session could not be loaded, so the one that was open goes on.
    fn put_back(&self, id: SessionId, before: Arc<SessionHandle>) {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.entry(id).or_insert(before);
    }

    /// Opens the saved session and shows it to the client.
    async fn reopen(
        &self,
        cwd: PathBuf,
        id: &SessionId,
        connection: &ConnectionTo<Client>,
    ) -> Result<(OpenedSession, ToolCalls), Error> {
        let loaded = self.factory.load(cwd, id.0.to_string()).await;
        let loaded = loaded.map_err(|error| open_error(&error))?;
        let mut opened = loaded.session;
        let mut calls = ToolCalls::default();
        let told = replay::updates(&loaded.messages, &mut calls, &opened.root);
        // What a crash left unknown is for the person to read before the next prompt.
        let notice = opened.agent.take_reopened_notice();
        let notice = notice.map(|notice| commands::say(&notice));
        for update in told.into_iter().chain(notice) {
            connection.send_notification(SessionNotification::new(id.clone(), update))?;
        }
        Ok((opened, calls))
    }
}
