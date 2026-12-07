//! Local Unix domain socket bridge allowing `recode mcp serve --attach` to inspect and
//! drive a running interactive Recode TUI session cleanly.

use crate::headless::{CellInfo, TuiActResult, TuiAction, TuiSnapshot};
use recode_core::checklist::ChecklistStatus;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::sync::{mpsc, oneshot};

/// Request sent from an external MCP server process to a live `recode` TUI loop.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BridgeRequest {
    Snapshot,
    Act {
        steps: Vec<TuiAction>,
    },
    Find {
        text: String,
    },
    Cell {
        x: u16,
        y: u16,
    },
    ChecklistRead,
    ChecklistUpdate {
        id: String,
        status: ChecklistStatus,
        evidence: Option<String>,
    },
}

/// Response returned by the live TUI runtime loop.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BridgeResponse {
    Ok { data: serde_json::Value },
    Err { error: String },
}

impl BridgeResponse {
    pub fn ok<T: Serialize>(value: &T) -> Self {
        match serde_json::to_value(value) {
            Ok(data) => Self::Ok { data },
            Err(err) => Self::Err {
                error: format!("failed to encode response: {err}"),
            },
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self::Err { error: msg.into() }
    }
}

/// Typed envelope delivered into `runtime::run`'s `tokio::select!` loop.
pub struct BridgeEnvelope {
    pub request: BridgeRequest,
    pub reply: oneshot::Sender<BridgeResponse>,
}

/// Client helper for calling a running TUI bridge socket.
pub struct BridgeClient;

#[cfg(unix)]
mod unix_impl {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    const MAX_LINE_BYTES: usize = 512 * 1024;
    const CALL_TIMEOUT_SECS: u64 = 10;

    /// Active Unix domain socket listener that forwards requests to the live TUI loop.
    pub struct BridgeServer {
        socket_path: PathBuf,
        shutdown: Option<oneshot::Sender<()>>,
        join: Option<tokio::task::JoinHandle<()>>,
    }

    impl BridgeServer {
        pub fn bind(
            socket_path: PathBuf,
        ) -> Result<(Self, mpsc::Receiver<BridgeEnvelope>), String> {
            let parent = socket_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create socket dir {}: {err}", parent.display()))?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            if socket_path.exists() {
                let _ = std::fs::remove_file(&socket_path);
            }

            let listener = UnixListener::bind(&socket_path).map_err(|err| {
                format!(
                    "cannot bind TUI MCP socket {}: {err}",
                    socket_path.display()
                )
            })?;
            let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));

            let (req_tx, req_rx) = mpsc::channel::<BridgeEnvelope>(32);
            let (shut_tx, mut shut_rx) = oneshot::channel::<()>();

            let join = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut shut_rx => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _addr)) = accepted else {
                                continue;
                            };
                            let tx = req_tx.clone();
                            tokio::spawn(async move {
                                let _ = handle_connection(stream, tx).await;
                            });
                        }
                    }
                }
            });

            Ok((
                Self {
                    socket_path,
                    shutdown: Some(shut_tx),
                    join: Some(join),
                },
                req_rx,
            ))
        }

        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }
    }

    impl Drop for BridgeServer {
        fn drop(&mut self) {
            if let Some(tx) = self.shutdown.take() {
                let _ = tx.send(());
            }
            if let Some(join) = self.join.take() {
                join.abort();
            }
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }

    async fn read_bounded_line<R: tokio::io::AsyncRead + Unpin>(
        reader: &mut BufReader<R>,
    ) -> Result<String, String> {
        let mut buf = Vec::new();
        let mut limited = reader.take((MAX_LINE_BYTES + 1) as u64);
        let n = limited
            .read_until(b'\n', &mut buf)
            .await
            .map_err(|err| format!("socket read failed: {err}"))?;
        if n == 0 {
            return Err("unexpected EOF".into());
        }
        if buf.len() > MAX_LINE_BYTES {
            return Err("message exceeds maximum line size".into());
        }
        String::from_utf8(buf).map_err(|_| "invalid UTF-8 line".into())
    }

    async fn handle_connection(
        stream: UnixStream,
        req_tx: mpsc::Sender<BridgeEnvelope>,
    ) -> Result<(), String> {
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let line = read_bounded_line(&mut reader).await?;
        let resp = match serde_json::from_str::<BridgeRequest>(line.trim()) {
            Ok(request) => {
                let (reply_tx, reply_rx) = oneshot::channel();
                if req_tx
                    .send(BridgeEnvelope {
                        request,
                        reply: reply_tx,
                    })
                    .await
                    .is_err()
                {
                    BridgeResponse::err("TUI session has closed")
                } else {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(CALL_TIMEOUT_SECS),
                        reply_rx,
                    )
                    .await
                    {
                        Ok(Ok(r)) => r,
                        Ok(Err(_)) => BridgeResponse::err("TUI dropped request"),
                        Err(_) => BridgeResponse::err("timed out waiting for TUI"),
                    }
                }
            }
            Err(err) => BridgeResponse::err(format!("invalid bridge request: {err}")),
        };
        let encoded = serde_json::to_string(&resp)
            .unwrap_or_else(|e| format!("{{\"status\":\"err\",\"error\":\"{e}\"}}"));
        write_half
            .write_all(format!("{encoded}\n").as_bytes())
            .await
            .map_err(|err| format!("socket write failed: {err}"))?;
        Ok(())
    }

    impl BridgeClient {
        pub async fn call(
            socket_path: &Path,
            request: &BridgeRequest,
        ) -> Result<serde_json::Value, String> {
            let fut = async {
                let stream = UnixStream::connect(socket_path).await.map_err(|err| {
                    format!(
                        "cannot connect to TUI socket {}: {err}",
                        socket_path.display()
                    )
                })?;
                let (read_half, mut write_half) = stream.into_split();
                let payload = serde_json::to_string(request)
                    .map_err(|err| format!("failed to serialize request: {err}"))?;
                write_half
                    .write_all(format!("{payload}\n").as_bytes())
                    .await
                    .map_err(|err| format!("failed writing request: {err}"))?;
                let mut reader = BufReader::new(read_half);
                let line = read_bounded_line(&mut reader).await?;
                let resp: BridgeResponse = serde_json::from_str(line.trim())
                    .map_err(|err| format!("invalid response JSON: {err}"))?;
                match resp {
                    BridgeResponse::Ok { data } => Ok(data),
                    BridgeResponse::Err { error } => Err(error),
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(CALL_TIMEOUT_SECS), fut)
                .await
                .map_err(|_| "timed out talking to live TUI bridge".to_string())?
        }

        pub async fn snapshot(socket_path: &Path) -> Result<TuiSnapshot, String> {
            let val = Self::call(socket_path, &BridgeRequest::Snapshot).await?;
            serde_json::from_value(val).map_err(|e| format!("bad snapshot response: {e}"))
        }

        pub async fn act(
            socket_path: &Path,
            steps: Vec<TuiAction>,
        ) -> Result<TuiActResult, String> {
            let val = Self::call(socket_path, &BridgeRequest::Act { steps }).await?;
            serde_json::from_value(val).map_err(|e| format!("bad act response: {e}"))
        }

        pub async fn find(socket_path: &Path, text: String) -> Result<Vec<(u16, u16)>, String> {
            let val = Self::call(socket_path, &BridgeRequest::Find { text }).await?;
            serde_json::from_value(val).map_err(|e| format!("bad find response: {e}"))
        }

        pub async fn cell(socket_path: &Path, x: u16, y: u16) -> Result<Option<CellInfo>, String> {
            let val = Self::call(socket_path, &BridgeRequest::Cell { x, y }).await?;
            serde_json::from_value(val).map_err(|e| format!("bad cell response: {e}"))
        }
    }
}

#[cfg(unix)]
pub use unix_impl::BridgeServer;

#[cfg(not(unix))]
pub struct BridgeServer;

#[cfg(not(unix))]
impl BridgeServer {
    pub fn bind(
        _socket_path: std::path::PathBuf,
    ) -> Result<(Self, mpsc::Receiver<BridgeEnvelope>), String> {
        Err("live TUI Unix socket bridge requires a Unix platform".into())
    }
}

#[cfg(not(unix))]
impl BridgeClient {
    pub async fn call(
        _socket_path: &Path,
        _request: &BridgeRequest,
    ) -> Result<serde_json::Value, String> {
        Err("live TUI Unix socket bridge requires a Unix platform".into())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn bridge_server_and_client_roundtrip_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("recode-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tui.sock");
        let (server, mut rx) = BridgeServer::bind(sock.clone()).unwrap();
        assert!(sock.exists());

        let responder = tokio::spawn(async move {
            if let Some(env) = rx.recv().await {
                assert!(matches!(env.request, BridgeRequest::ChecklistRead));
                let _ = env.reply.send(BridgeResponse::ok(&json!({ "ok": true })));
            }
        });

        let data = BridgeClient::call(&sock, &BridgeRequest::ChecklistRead)
            .await
            .unwrap();
        assert_eq!(data, json!({ "ok": true }));
        responder.await.unwrap();

        drop(server);
        assert!(!sock.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
