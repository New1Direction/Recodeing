//! The browser's way back from a ChatGPT sign-in: a listener on `127.0.0.1`, open only while a
//! sign-in waits. The dashboard and `recode setup` both use it.
//!
//! It answers `GET /auth/callback` and nothing else. A request whose `state` is not the one this
//! sign-in made is refused and changes nothing, so another page on the machine can neither finish
//! nor fail the sign-in. After one finished attempt, or ten minutes, it closes.
//!
//! # Limits
//!
//! - The first sign-in needs port 1455 free.
//! - The browser must be on this machine.

use super::{
    Attempt, CALLBACK_PATH, CALLBACK_PORT, CallbackParams, ChatGptAuth, ChatGptError, Endpoints,
};
use crate::HttpOptions;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// How long a sign-in may wait for the browser.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
/// Longest wait for one browser request to arrive.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for OpenAI while finishing a sign-in.
const COMPLETE_TIMEOUT: Duration = Duration::from_secs(90);
/// Largest browser request that is read.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Plain words for the person, for each way a sign-in or a model-list read can fail.
pub fn plain_message(error: &ChatGptError) -> String {
    match error {
        ChatGptError::Declined { code } if code == "access_denied" => {
            "The sign-in was declined in ChatGPT. Nothing was connected.".into()
        }
        ChatGptError::Declined { code } => {
            format!("ChatGPT did not finish the sign-in ({code}). Nothing was connected.")
        }
        ChatGptError::ScopeMissing => "ChatGPT signed you in but did not allow plan usage for this app. The plan may not be eligible, or plan usage was not approved.".into(),
        ChatGptError::AccountMismatch => "A different ChatGPT account signed in. Disconnect the current account first, then sign in again.".into(),
        ChatGptError::IdToken(_) => "OpenAI's sign-in reply failed a security check, so it was not used. Try again.".into(),
        ChatGptError::Network { .. } => "Could not reach OpenAI. Check the connection and try again.".into(),
        ChatGptError::SignInEnded { .. } => "The ChatGPT sign-in has ended. Sign in again.".into(),
        ChatGptError::NotSignedIn => "Not signed in to ChatGPT.".into(),
        ChatGptError::StateMismatch => "This sign-in link does not belong to the sign-in that Recodeing started.".into(),
        ChatGptError::Client { .. }
        | ChatGptError::Protocol(_)
        | ChatGptError::Http { .. }
        | ChatGptError::Store { .. }
        | ChatGptError::Settings(_)
        | ChatGptError::Random => {
            let text = error.to_string();
            let mut chars = text.chars();
            match chars.next() {
                Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
                None => "The sign-in failed.".into(),
            }
        }
    }
}

fn escape_html(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            other => other.to_string(),
        })
        .collect()
}

/// The small page the browser tab shows. It holds a heading and one sentence, and nothing from
/// the sign-in itself.
fn page(heading: &str, message: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Recodeing</title><style>body{{font:16px/1.5 system-ui,sans-serif;margin:0;min-height:100vh;\
display:grid;place-items:center;background:#111;color:#eee}}main{{max-width:28rem;padding:2rem}}\
h1{{font-size:1.25rem;margin:0 0 .5rem}}p{{margin:0;color:#bbb}}</style></head><body><main>\
<h1>{}</h1><p>{} You can close this tab.</p></main></body></html>",
        escape_html(heading),
        escape_html(message)
    )
}

async fn write_page(socket: &mut TcpStream, status: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\n\
cache-control: no-store\r\nreferrer-policy: no-referrer\r\nx-content-type-options: nosniff\r\n\
content-security-policy: default-src 'none'; style-src 'unsafe-inline'\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(body.as_bytes()).await;
    let _ = socket.shutdown().await;
}

/// The request line's target when the request is `GET <target> HTTP/1.x`, read with a size and
/// a time limit.
async fn read_get_target(socket: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 2048];
    let read = async {
        loop {
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                return Some(());
            }
            if buffer.len() > MAX_REQUEST_BYTES {
                return None;
            }
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => return None,
                Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            }
        }
    };
    tokio::time::timeout(REQUEST_READ_TIMEOUT, read)
        .await
        .ok()??;
    let head = String::from_utf8_lossy(&buffer);
    let mut parts = head.lines().next()?.split(' ');
    match (parts.next()?, parts.next()?, parts.next()?) {
        ("GET", target, version) if version.starts_with("HTTP/1.") => Some(target.to_string()),
        _ => None,
    }
}

fn callback_params(query: &str) -> CallbackParams {
    let mut params = CallbackParams::default();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let value = Some(value.into_owned());
        match name.as_ref() {
            "state" => params.state = value,
            "code" => params.code = value,
            "error" => params.error = value,
            "client_id" => params.client_id = value,
            _ => {}
        }
    }
    params
}

/// What one browser request meant for the sign-in.
enum Outcome {
    /// Not the callback, or not this sign-in's. It was answered and the wait goes on.
    Ignored,
    /// The sign-in is over: connected, or failed with these words.
    Finished(Result<(), String>),
}

async fn handle_callback(socket: &mut TcpStream, attempt: &Attempt, auth: &ChatGptAuth) -> Outcome {
    let target = read_get_target(socket).await;
    let query = target.as_deref().and_then(|target| {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        (path == CALLBACK_PATH).then_some(query)
    });
    let Some(query) = query else {
        write_page(
            socket,
            "404 Not Found",
            &page(
                "Nothing here",
                "This address only finishes a ChatGPT sign-in.",
            ),
        )
        .await;
        return Outcome::Ignored;
    };
    let params = callback_params(query);
    let result = tokio::time::timeout(COMPLETE_TIMEOUT, auth.complete_sign_in(attempt, &params))
        .await
        .unwrap_or_else(|_| {
            Err(ChatGptError::Network {
                action: "finish the sign-in".into(),
                message: "no answer in time".into(),
            })
        });
    match result {
        Ok(_) => {
            write_page(
                socket,
                "200 OK",
                &page(
                    "Signed in",
                    "Recodeing is now connected to your ChatGPT plan.",
                ),
            )
            .await;
            Outcome::Finished(Ok(()))
        }
        Err(ChatGptError::StateMismatch) => {
            write_page(
                socket,
                "400 Bad Request",
                &page(
                    "Sign-in not finished",
                    &plain_message(&ChatGptError::StateMismatch),
                ),
            )
            .await;
            Outcome::Ignored
        }
        Err(error) => {
            let message = plain_message(&error);
            write_page(socket, "200 OK", &page("Sign-in not finished", &message)).await;
            Outcome::Finished(Err(message))
        }
    }
}

/// Answers the browser until `attempt` is over: signed in, or failed with these words. `None` when
/// that did not happen in time. The listener is closed then, and the sign-in is saved by `auth`.
pub async fn wait_for_browser(
    listener: TcpListener,
    attempt: &Attempt,
    auth: &ChatGptAuth,
    timeout: Duration,
) -> Option<Result<(), String>> {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        // An answer that came in time is finished, however long OpenAI takes for it: its code
        // works only once.
        let accepted = tokio::select! {
            () = &mut deadline => return None,
            accepted = listener.accept() => accepted,
        };
        let Ok((mut socket, peer)) = accepted else {
            continue;
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        if let Outcome::Finished(result) = handle_callback(&mut socket, attempt, auth).await {
            return Some(result);
        }
    }
}

/// What a sign-in from a terminal ended with: the account's email when OpenAI named one, and
/// the plan's models in the server's order (empty when the list could not be read).
#[derive(Debug)]
pub struct TerminalSignIn {
    pub account: Option<String>,
    pub models: Vec<String>,
}

/// "Continue with ChatGPT" from a terminal (`recode setup`), through the same loopback callback
/// as the dashboard. `show` gets the address to open in the browser. Waits up to ten minutes.
/// The sign-in is saved to `store`, the file the ChatGPT connection reads.
pub async fn sign_in_from_terminal(
    store: PathBuf,
    api_base_url: Option<&str>,
    show: impl FnOnce(&str),
) -> Result<TerminalSignIn, String> {
    let endpoints = match api_base_url {
        Some(url) => Endpoints::openai()
            .with_api_base_url(url)
            .map_err(|error| plain_message(&error))?,
        None => Endpoints::openai(),
    };
    terminal_sign_in(endpoints, CALLBACK_PORT, SIGN_IN_TIMEOUT, store, show).await
}

async fn terminal_sign_in(
    endpoints: Endpoints,
    port: u16,
    timeout: Duration,
    store: PathBuf,
    show: impl FnOnce(&str),
) -> Result<TerminalSignIn, String> {
    let auth = ChatGptAuth::new(endpoints, store, &HttpOptions::default())
        .map_err(|error| plain_message(&error))?;
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(format!(
                "Port {port} on this computer is in use, and the ChatGPT sign-in needs it. Close the program that is using it, then try again."
            ));
        }
        Err(_) => {
            return Err(
                "Could not open the local address that the ChatGPT sign-in comes back to.".into(),
            );
        }
    };
    let address = listener.local_addr().map_err(|_| {
        "Could not read the local address that the ChatGPT sign-in comes back to.".to_string()
    })?;
    // 127.0.0.1, never `localhost`: OpenAI accepts only the literal address.
    let redirect_uri = format!("http://127.0.0.1:{}{CALLBACK_PATH}", address.port());
    let (attempt, authorize_url) = auth
        .begin_sign_in(&redirect_uri)
        .await
        .map_err(|error| plain_message(&error))?;
    show(&authorize_url);
    wait_for_browser(listener, &attempt, &auth, timeout)
        .await
        .unwrap_or_else(|| {
            Err("The sign-in timed out after ten minutes. Run `recode setup` to try again.".into())
        })?;
    let account = auth.account().ok().flatten();
    let models = tokio::time::timeout(COMPLETE_TIMEOUT, auth.models())
        .await
        .ok()
        .and_then(Result::ok)
        .map(|models| models.into_iter().map(|model| model.slug).collect())
        .unwrap_or_default();
    Ok(TerminalSignIn { account, models })
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{FakeOpenAi, follow_authorize};
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_browser_page_escapes_its_text_and_says_the_tab_can_close() {
        let html = page("Sign-in not finished", "ChatGPT said <b>\"no\"</b> & left.");
        assert!(html.contains("&lt;b&gt;&quot;no&quot;&lt;/b&gt; &amp; left."));
        assert!(html.contains("You can close this tab."));
        assert!(!html.contains("<script"));
    }

    #[test]
    fn callback_queries_keep_only_the_four_known_fields() {
        let params = callback_params("code=abc&state=s%201&client_id=oaiapp_x&scope=a+b&other=1");
        assert_eq!(params.code.as_deref(), Some("abc"));
        assert_eq!(params.state.as_deref(), Some("s 1"));
        assert_eq!(params.client_id.as_deref(), Some("oaiapp_x"));
        assert_eq!(params.error, None);
    }

    /// Do what the browser does: sign in at `url` and come back.
    fn visit(url: &str) {
        let url = url.to_string();
        tokio::spawn(async move {
            let callback = follow_authorize(&url).await;
            let browser = reqwest::Client::builder().no_proxy().build().unwrap();
            browser.get(&callback).send().await.unwrap();
        });
    }

    #[tokio::test]
    async fn terminal_sign_in_saves_the_account_and_reads_the_plan_models() {
        let fake = FakeOpenAi::start().await;
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("chatgpt-auth.json");
        let shown = Arc::new(Mutex::new(None::<String>));
        let seen = shown.clone();
        let signed = terminal_sign_in(
            fake.endpoints(),
            0,
            SIGN_IN_TIMEOUT,
            store.clone(),
            move |url| {
                *seen.lock().unwrap() = Some(url.to_string());
                visit(url);
            },
        )
        .await
        .expect("the sign-in finishes");
        let url = shown.lock().unwrap().clone().unwrap();
        assert!(url.starts_with(&format!("{}/api/accounts/authorize?", fake.base_url())));
        assert!(store.is_file());
        assert!(!signed.models.is_empty(), "{signed:?}");
        let address = url::Url::parse(&url).unwrap();
        let (_, back) = address
            .query_pairs()
            .find(|(name, _)| name == "redirect_uri")
            .unwrap();
        let port = url::Url::parse(&back).unwrap().port().unwrap();
        let again = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await;
        assert!(again.is_err(), "the listener is still open");
    }

    #[tokio::test]
    async fn an_answer_in_time_is_finished_after_the_time_is_up() {
        const TIMEOUT: Duration = Duration::from_secs(2);
        let fake = FakeOpenAi::start().await;
        fake.with(|state| state.code_delay = TIMEOUT + Duration::from_secs(1));
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("a.json");
        terminal_sign_in(fake.endpoints(), 0, TIMEOUT, store.clone(), visit)
            .await
            .expect("the code was exchanged");
        assert!(store.is_file());
    }

    #[tokio::test]
    async fn a_sign_in_nobody_finishes_times_out() {
        let fake = FakeOpenAi::start().await;
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("a.json");
        let wait = Duration::from_millis(50);
        let error = terminal_sign_in(fake.endpoints(), 0, wait, store.clone(), |_| {})
            .await
            .unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        // The number of this installation is saved before the browser opens, and an account is not.
        let auth = ChatGptAuth::new(fake.endpoints(), store, &HttpOptions::default()).unwrap();
        assert_eq!(auth.account().unwrap_err(), ChatGptError::NotSignedIn);
    }

    #[tokio::test]
    async fn terminal_sign_in_names_a_busy_port() {
        let fake = FakeOpenAi::start().await;
        let dir = tempfile::tempdir().unwrap();
        let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = held.local_addr().unwrap().port();
        let error = terminal_sign_in(
            fake.endpoints(),
            port,
            SIGN_IN_TIMEOUT,
            dir.path().join("a.json"),
            |_| panic!("no address is shown when the port is busy"),
        )
        .await
        .unwrap_err();
        assert!(error.contains(&format!("Port {port}")), "{error}");
        assert!(!dir.path().join("a.json").exists());
    }
}
