//! A tiny scripted HTTP/1.1 server for adapter tests. It listens on 127.0.0.1, answers each
//! connection with the next scripted reply, records every request, and can misbehave on purpose:
//! stream slowly, cut the body off, hang, or hang up without answering.
//!
//! Every test module in this directory can use it as `crate::common`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// One request as the server received it.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    /// Header names are lowercased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("request body is JSON")
    }
}

/// How a streamed reply ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The chunked body is terminated properly.
    Clean,
    /// The socket is closed without the terminating chunk.
    Cut,
    /// Nothing more is sent for this long, then the socket is closed.
    Hang(Duration),
}

/// What the server does with one connection.
#[derive(Clone, Debug)]
pub enum Reply {
    /// A whole response with a `content-length`.
    Full {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    /// A chunked response. Each element of `chunks` is written as one chunk and flushed.
    Stream {
        status: u16,
        headers: Vec<(String, String)>,
        chunks: Vec<Vec<u8>>,
        /// Pause before each chunk.
        delay: Duration,
        end: End,
    },
    /// Read the request, then close the socket without a response.
    HangUp,
    /// Read the request, send nothing for this long, then close.
    Silent(Duration),
}

/// What was written to the cache for five minutes, the only time that Recodeing asks the Messages API for.
pub fn kept_short(tokens: u64) -> Option<recode_core::model::CacheCreation> {
    Some(recode_core::model::CacheCreation {
        ephemeral_5m_input_tokens: tokens,
        ephemeral_1h_input_tokens: 0,
    })
}

impl Reply {
    /// A JSON error response.
    pub fn json(status: u16, body: &str) -> Reply {
        Reply::Full {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// Add a header to a `Full` or `Stream` reply.
    pub fn with_header(mut self, name: &str, value: &str) -> Reply {
        match &mut self {
            Reply::Full { headers, .. } | Reply::Stream { headers, .. } => {
                headers.push((name.to_string(), value.to_string()));
            }
            Reply::HangUp | Reply::Silent(_) => {}
        }
        self
    }

    /// A 200 event stream sent in pieces of `piece` bytes, ending cleanly.
    pub fn sse(body: &[u8], piece: usize) -> Reply {
        Reply::Stream {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            chunks: body.chunks(piece.max(1)).map(<[u8]>::to_vec).collect(),
            delay: Duration::ZERO,
            end: End::Clean,
        }
    }

    /// Change how a `Stream` reply ends.
    pub fn ending(mut self, how: End) -> Reply {
        if let Reply::Stream { end, .. } = &mut self {
            *end = how;
        }
        self
    }

    /// Pause before each chunk of a `Stream` reply.
    pub fn paced(mut self, pause: Duration) -> Reply {
        if let Reply::Stream { delay, .. } = &mut self {
            *delay = pause;
        }
        self
    }
}

#[derive(Default)]
struct State {
    replies: Vec<Reply>,
    next: usize,
    requests: Vec<Recorded>,
    connections: usize,
}

/// The running server. Dropping it stops it.
pub struct TestServer {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    /// Start a server that answers with `replies`, in order. A request beyond the script gets a
    /// 500 saying so.
    pub async fn start(replies: Vec<Reply>) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(Mutex::new(State {
            replies,
            ..State::default()
        }));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                shared.lock().unwrap().connections += 1;
                let shared = shared.clone();
                tokio::spawn(async move {
                    let _ = serve(socket, shared).await;
                });
            }
        });
        TestServer { addr, state, task }
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<Recorded> {
        self.state.lock().unwrap().requests.clone()
    }

    /// How many requests were received.
    pub fn hits(&self) -> usize {
        self.state.lock().unwrap().requests.len()
    }

    /// How many TCP connections were accepted.
    pub fn connections(&self) -> usize {
        self.state.lock().unwrap().connections
    }
}

/// An address on this machine where nobody answers. A port that was just given back will not do: the next test can be
/// handed it, and then gets the request.
pub const NOBODY: &str = "http://127.0.0.1:1";

async fn read_request(socket: &mut TcpStream) -> std::io::Result<Option<Recorded>> {
    let mut buffer = Vec::new();
    let head_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let mut chunk = [0u8; 4096];
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or("").split(' ');
    let method = request_line.next().unwrap_or("").to_string();
    let path = request_line.next().unwrap_or("").to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[head_end..].to_vec();
    while body.len() < length {
        let mut chunk = [0u8; 4096];
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok(Some(Recorded {
        method,
        path,
        headers,
        body,
    }))
}

fn head(status: u16, headers: &[(String, String)], framing: &str) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} Scripted\r\nconnection: close\r\n{framing}\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    out.into_bytes()
}

async fn serve(mut socket: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let Some(request) = read_request(&mut socket).await? else {
        return Ok(());
    };
    let reply = {
        let mut state = state.lock().unwrap();
        state.requests.push(request);
        let reply = state.replies.get(state.next).cloned();
        state.next += 1;
        reply
    };
    let reply = reply.unwrap_or_else(|| Reply::json(500, r#"{"error":"the test script ran out"}"#));
    match reply {
        Reply::HangUp => {}
        Reply::Silent(wait) => tokio::time::sleep(wait).await,
        Reply::Full {
            status,
            headers,
            body,
        } => {
            let framing = format!("content-length: {}", body.len());
            socket.write_all(&head(status, &headers, &framing)).await?;
            socket.write_all(&body).await?;
            socket.flush().await?;
        }
        Reply::Stream {
            status,
            headers,
            chunks,
            delay,
            end,
        } => {
            socket
                .write_all(&head(status, &headers, "transfer-encoding: chunked"))
                .await?;
            socket.flush().await?;
            for chunk in chunks {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                socket
                    .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                    .await?;
                socket.write_all(&chunk).await?;
                socket.write_all(b"\r\n").await?;
                socket.flush().await?;
            }
            match end {
                End::Clean => {
                    socket.write_all(b"0\r\n\r\n").await?;
                    socket.flush().await?;
                }
                End::Cut => {}
                End::Hang(wait) => tokio::time::sleep(wait).await,
            }
        }
    }
    socket.shutdown().await.ok();
    Ok(())
}
