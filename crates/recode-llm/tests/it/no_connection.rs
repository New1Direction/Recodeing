//! What is certain about a request when there is no connection, and how a long run finds that out in time.

use crate::common::read_request;
use crate::http_retry::post;
use recode_core::config::ConnectionKind;
use recode_core::{
    CancellationToken, Channel, Coded, Effort, LlmError, Message, ModelRequest, Provider,
};
use recode_llm::http::{RetryPolicy, Transport};
use recode_llm::{ConnectionSpec, HttpOptions, OpenAiResponsesProvider, drain};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::JoinHandle;

const ANSWER: &str = r#"{"status":"completed","model":"gpt-6.3-astra","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Hi."}]}],"usage":{"input_tokens":1,"output_tokens":1}}"#;

/// A provider that leaves its connections open, except after an error. After its last answer it is gone: it reads
/// nothing more, and nobody listens in its place.
struct Line {
    address: SocketAddr,
    connections: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    task: JoinHandle<()>,
    /// Keeps the port, so that no other test is handed it.
    _port: TcpSocket,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn on_the_port(address: SocketAddr) -> TcpSocket {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_reuseport(true).unwrap();
    socket.bind(address).unwrap();
    socket
}

/// Answers one request, and says whether there was one.
async fn answer(socket: &mut TcpStream, status: u16) -> bool {
    if !matches!(read_request(socket).await, Ok(Some(_))) {
        return false;
    }
    let length = ANSWER.len();
    let connection = if status == 200 { "keep-alive" } else { "close" };
    let head = format!(
        "HTTP/1.1 {status} Any\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: {connection}\r\n\r\n"
    );
    let reply = format!("{head}{ANSWER}");
    socket.write_all(reply.as_bytes()).await.is_ok()
}

impl Line {
    async fn answering(times: usize, status: u16) -> Self {
        let port = on_the_port("127.0.0.1:0".parse().unwrap());
        let address = port.local_addr().unwrap();
        let listener = on_the_port(address).listen(8).unwrap();
        let (connections, requests) =
            (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (opened, answered) = (connections.clone(), requests.clone());
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                opened.fetch_add(1, Ordering::SeqCst);
                while answer(&mut socket, status).await {
                    if answered.fetch_add(1, Ordering::SeqCst) + 1 == times {
                        drop(listener);
                        let _open = (status == 200).then_some(socket);
                        return std::future::pending().await;
                    }
                }
            }
        });
        Self {
            address,
            connections,
            requests,
            task,
            _port: port,
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    fn seen(&self) -> (usize, usize) {
        let count = |of: &AtomicUsize| of.load(Ordering::SeqCst);
        (count(&self.requests), count(&self.connections))
    }
}

fn once() -> HttpOptions {
    HttpOptions {
        // Where nobody listens, one system says so and another says nothing.
        connect_timeout: Duration::from_millis(100),
        idle_timeout: Duration::from_millis(400),
        retry: RetryPolicy::none(),
        ..HttpOptions::default()
    }
}

fn openai(line: &Line, options: &HttpOptions) -> OpenAiResponsesProvider {
    let spec = ConnectionSpec::new("openai", ConnectionKind::OpenaiResponses, line.url())
        .with_key("OPENAI_API_KEY", Some("test-key"));
    OpenAiResponsesProvider::new(spec, options).unwrap()
}

async fn ask(provider: &OpenAiResponsesProvider, effort: Effort) -> Result<(), LlmError> {
    let messages = vec![Message::user("hi")];
    let mut request = ModelRequest::simple("gpt-6.3-astra", Channel::Main, "help", messages);
    request.effort = Some(effort);
    let events = provider.stream(request, CancellationToken::new()).await?;
    drain(events).await.map(|_| ())
}

#[tokio::test]
async fn in_the_persistent_mode_each_request_makes_its_own_connection() {
    for (effort, connections) in [(Effort::High, 1), (Effort::Persistent, 3)] {
        let line = Line::answering(9, 200).await;
        let provider = openai(&line, &once());
        for _ in 0..3 {
            ask(&provider, effort).await.unwrap();
        }
        assert_eq!(line.seen(), (3, connections), "{effort:?}");
    }
}

/// The network can go while a command runs. The connection from before looks as if it were still there, and nobody can
/// say whether what is written into it arrives.
#[tokio::test]
async fn a_long_run_finds_out_that_the_network_is_gone_before_it_sends_anything() {
    let line = Line::answering(1, 200).await;
    let provider = openai(&line, &once());
    ask(&provider, Effort::Persistent).await.unwrap();
    let error = ask(&provider, Effort::Persistent).await.unwrap_err();
    assert_eq!(error.code(), "network_error", "{error}");
    assert_eq!(error.failure_cost_micro_usd(), Some(0), "{error}");
}

/// The first try got an answer, so it is not true that nothing was sent, and what it cost is not known.
#[tokio::test]
async fn what_an_earlier_try_was_answered_with_is_not_forgotten() {
    let line = Line::answering(1, 500).await;
    let mut options = once();
    options.retry = RetryPolicy {
        max_retries: 2,
        base_delay: Duration::from_millis(5),
        ..RetryPolicy::default()
    };
    let transport = Transport::new("test", &line.url(), &options).unwrap();
    let asked = post(&transport, &line.url(), &CancellationToken::new()).await;
    let error = asked.unwrap_err();
    assert!(
        matches!(error, LlmError::Server { status: 500, .. }),
        "{error:?}"
    );
    assert_eq!(error.failure_cost_micro_usd(), None);
}
