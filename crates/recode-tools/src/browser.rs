//! A headless browser that looks at one page: start it, open a page in it, run scripts there, take
//! pictures. For `verify_ui`, for the riff tool `check_page` and for the page check of the
//! dashboard.
//!
//! It runs outside the command sandbox, and a command can have written the page. So it is kept,
//! from its start on, from what the sandbox keeps from a command:
//!
//! - It opens no file by itself. What any window, frame or worker asks for is read by [`PageFiles`]
//!   and handed over, or refused.
//! - It saves no file. A page could have it do that without anybody asking.
//! - It is told what to do through two pipes that nobody else has, and not through a port.
//! - Its profile is a new folder in one that no command can write to. The temporary folder is not
//!   such a one.
//!
//! The browser and the processes it starts are killed when [`Browser`] is dropped, and when Recodeing
//! ends.
//!
//! # Limits
//!
//! - A page can load from the network and send to it, as any page can.
//! - A file of more than 64 MiB is refused: the browser takes no larger answer.
//! - A Chromium that was installed as a snap cannot use the folder of its profile, and does not start.
//! - It works on macOS and Linux only.

mod error;
mod find;
mod pipes;

pub use error::BrowserError;
pub use find::{address_of, find_headless_browser, project_page};

use crate::page_files::{NoFile, PageFiles};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use pipes::Pipes;
use recode_gate::programs::Program;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{ChildStderr, Command};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};
use url::Url;

/// The first start after an update can take long.
const LONGEST_START: Duration = Duration::from_secs(20);
const LONGEST_CALL: Duration = Duration::from_secs(15);
/// A dev server may have to build a page first.
const LONGEST_ANSWER: Duration = Duration::from_secs(15);
/// How often a page is asked whether it has loaded.
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// A page is drawn a little after it has loaded.
const SETTLED: Duration = Duration::from_millis(120);
/// The browser reads no more than 100 MB in one message, where a file takes up a third more.
const MOST_OF_A_FILE: usize = 64 << 20;
/// A page can have this many characters. A longer one is not read: what is looked for could be in the part that is left
/// out.
const MOST_OF_A_PAGE: usize = 32 << 20;
/// Of what goes wrong in a page, this much is kept.
const MOST_ERRORS: usize = 16;
const PROFILE: &str = "recode-browser-";
/// `--remote-debugging-pipe` has the browser read from descriptor 3 and write to 4.
const ON_PIPES: &str = r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null"#;

/// A running browser and its one page.
pub struct Browser {
    /// What went wrong in the page, and which files it did not get.
    pub errors: Vec<String>,
    pipes: Pipes,
    files: PageFiles,
    /// What names the page to the browser. Without it, the browser itself is meant.
    page: Option<String>,
    last_id: u64,
    stderr: Option<tokio::task::JoinHandle<String>>,
    // Dropped last, and the program before its folder.
    program: Program,
    _profile: tempfile::TempDir,
}

impl Browser {
    /// Starts `bin` for a page of `project`. Its profile is made in `profiles`, where no command may
    /// write: [`recode_core::paths::Dirs::browser_profiles`].
    pub async fn open(
        bin: &Path,
        project: &Path,
        profiles: &Path,
        (width, height): (u32, u32),
    ) -> Result<Browser, BrowserError> {
        if cfg!(not(unix)) {
            let why = "a browser looks at pages on macOS and Linux only";
            return Err(BrowserError::NotStarted(why.into()));
        }
        let files =
            PageFiles::of(project).map_err(|why| BrowserError::NotStarted(why.to_string()))?;
        let profile = private_folder(profiles)?;
        let mut its_folder = OsString::from("--user-data-dir=");
        its_folder.push(profile.path());
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", ON_PIPES])
            .arg(bin)
            .args([
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                "--no-first-run",
                "--no-default-browser-check",
                "--remote-debugging-pipe",
                // On a Mac, it would leave a copy of itself behind when it is killed.
                "--disable-features=MacAppCodeSignClone",
                // The first page is made when all is set up for it.
                "--no-startup-window",
                &format!("--window-size={width},{height}"),
            ])
            .arg(its_folder)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut program = Program::start(&mut command, Stdio::piped())
            .map_err(|error| {
                BrowserError::NotStarted(format!("cannot start the browser: {error}"))
            })?
            .killed_at_once();
        let (Some(to), Some(from)) = (program.take_stdin(), program.take_stdout()) else {
            return Err(BrowserError::Lost("cannot talk to the browser".into()));
        };
        let stderr = program
            .take_stderr()
            .map(|stream| tokio::spawn(drain_stderr(stream)));
        let mut browser = Browser {
            errors: Vec::new(),
            pipes: Pipes::new(to, from),
            files,
            page: None,
            last_id: 0,
            stderr,
            program,
            _profile: profile,
        };
        browser.set_up().await?;
        Ok(browser)
    }

    /// First what holds for every page, and only then a page.
    async fn set_up(&mut self) -> Result<(), BrowserError> {
        let every_file = json!({"patterns": [{"urlPattern": "file://*"}]});
        self.call_within("Fetch.enable", every_file, LONGEST_START)
            .await?;
        // Chrome answers `Fetch.enable` before the new profile finishes initializing, so the
        // first profile-touching and target-creating calls also need the startup budget.
        self.call_within(
            "Browser.setDownloadBehavior",
            json!({"behavior": "deny"}),
            LONGEST_START,
        )
        .await?;
        let made = self
            .call_within(
                "Target.createTarget",
                json!({"url": "about:blank"}),
                LONGEST_START,
            )
            .await?;
        let which = json!({"targetId": made["targetId"], "flatten": true});
        let joined = self
            .call_within("Target.attachToTarget", which, LONGEST_START)
            .await?;
        let page = joined["sessionId"]
            .as_str()
            .ok_or_else(|| BrowserError::Failed("there is no page".into()))?;
        self.page = Some(page.to_owned());
        for events in ["Page.enable", "Runtime.enable", "Network.enable"] {
            self.call(events, json!({})).await?;
        }
        Ok(())
    }

    /// Sets the size of the page and the pixels per CSS pixel.
    pub async fn set_view(
        &mut self,
        (width, height): (u32, u32),
        mobile: bool,
        scale: f64,
    ) -> Result<(), BrowserError> {
        let view =
            json!({"width": width, "height": height, "deviceScaleFactor": scale, "mobile": mobile});
        self.call("Emulation.setDeviceMetricsOverride", view)
            .await
            .map(|_| ())
    }

    /// Opens `address` and waits until the page has loaded, or for `longest`.
    pub async fn go(&mut self, address: &str, longest: Duration) -> Result<(), BrowserError> {
        let went = self
            .call_within("Page.navigate", json!({"url": address}), LONGEST_ANSWER)
            .await?;
        // Otherwise the browser's own error page would be measured in its place.
        if let Some(error) = went["errorText"].as_str().filter(|text| !text.is_empty()) {
            return Err(BrowserError::Failed(format!(
                "cannot open {address}: {error}"
            )));
        }
        let end = Instant::now() + longest;
        while Instant::now() < end {
            let state = self.eval_js("document.readyState").await;
            if state.is_ok_and(|state| state == "complete") {
                break;
            }
            self.wait(LOOK_AGAIN).await;
        }
        self.wait(SETTLED).await;
        Ok(())
    }

    /// Lets the page run for `time`, answering what it asks for meanwhile.
    pub async fn wait(&mut self, time: Duration) {
        let end = Instant::now() + time;
        let answering = async {
            while let Ok(message) = self.pipes.next().await {
                self.heed(&message);
            }
        };
        if timeout_at(end, answering).await.is_ok() {
            // The browser is gone.
            sleep_until(end).await;
        }
    }

    /// What `expression` comes to in the page.
    pub async fn eval_js(&mut self, expression: &str) -> Result<Value, BrowserError> {
        let how = json!({"expression": expression, "returnByValue": true, "awaitPromise": true});
        let mut answer = self.call("Runtime.evaluate", how).await?;
        if let Some(thrown) = answer.get("exceptionDetails") {
            let why = first_line(told(thrown).unwrap_or("the script failed"));
            return Err(BrowserError::Failed(why));
        }
        Ok(answer["result"]["value"].take())
    }

    /// The page as it is now, in HTML.
    pub async fn text(&mut self) -> Result<String, BrowserError> {
        let all = format!(
            "(() => {{ const all = document.documentElement?.outerHTML ?? ''; return all.length > {MOST_OF_A_PAGE} ? null : all; }})()"
        );
        match self.eval_js(&all).await? {
            Value::String(all) => Ok(all),
            _ => Err(BrowserError::Failed(
                "the page is too long to be read whole".into(),
            )),
        }
    }

    /// What is in view, as a PNG.
    pub async fn picture(&mut self) -> Result<Vec<u8>, BrowserError> {
        let taken = self
            .call("Page.captureScreenshot", json!({"format": "png"}))
            .await?;
        let picture = STANDARD.decode(taken["data"].as_str().unwrap_or_default());
        picture
            .ok()
            .filter(|picture| !picture.is_empty())
            .ok_or_else(|| BrowserError::Failed("the browser took no picture".into()))
    }

    /// Has the browser do something with the page.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, BrowserError> {
        self.call_within(method, params, LONGEST_CALL).await
    }

    async fn call_within(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, BrowserError> {
        let page = self.page.clone();
        let id = self.tell(method, params, page.as_deref());
        let answer = async {
            loop {
                let message = self.pipes.next().await?;
                if message["id"] == id {
                    return std::io::Result::Ok(message);
                }
                self.heed(&message);
            }
        };
        let mut message = match timeout(limit, answer).await {
            Ok(Ok(message)) => message,
            Ok(Err(error)) => return Err(self.lost(&error).await),
            Err(_) => {
                let seconds = limit.as_secs();
                return Err(BrowserError::Lost(format!(
                    "the browser did not answer `{method}` within {seconds} seconds"
                )));
            }
        };
        match message.get("error") {
            Some(error) => Err(BrowserError::Failed(format!(
                "the browser refused `{method}`: {error}"
            ))),
            None => Ok(message["result"].take()),
        }
    }

    /// Has a message sent, and gives the number that its answer will have.
    fn tell(&mut self, method: &str, params: Value, page: Option<&str>) -> u64 {
        self.last_id += 1;
        let mut message = json!({"id": self.last_id, "method": method, "params": params});
        if let Some(page) = page {
            message["sessionId"] = page.into();
        }
        self.pipes.send(&message);
        self.last_id
    }

    /// Why the browser cannot be talked to any more.
    async fn lost(&mut self, error: &std::io::Error) -> BrowserError {
        let how = timeout(Duration::from_secs(1), self.program.wait()).await;
        let detail = self.stderr_summary().await;
        BrowserError::Lost(match how {
            Ok(Ok(how)) if !detail.is_empty() => format!("the browser has ended ({how}): {detail}"),
            Ok(Ok(how)) => format!("the browser has ended ({how})"),
            _ if !detail.is_empty() => format!("cannot talk to the browser: {error}: {detail}"),
            _ => format!("cannot talk to the browser: {error}"),
        })
    }

    /// A short line from the browser's stderr after it has ended, or empty if none arrived quickly.
    async fn stderr_summary(&mut self) -> String {
        let Some(mut handle) = self.stderr.take() else {
            return String::new();
        };
        tokio::select! {
            res = &mut handle => res.unwrap_or_default(),
            () = tokio::time::sleep(Duration::from_millis(200)) => {
                handle.abort();
                String::new()
            }
        }
    }

    /// Does what the browser waits for, and keeps what it says about the page.
    fn heed(&mut self, message: &Value) {
        let page = message["sessionId"].as_str();
        let (method, params) = match message["method"].as_str() {
            Some("Fetch.requestPaused") => self.answer(&message["params"]),
            // The page waits for somebody to answer `alert`, and so does whoever asks it something.
            Some("Page.javascriptDialogOpening") => {
                ("Page.handleJavaScriptDialog", json!({"accept": true}))
            }
            _ => {
                if let Some(error) = error_in(message) {
                    self.note(error);
                }
                return;
            }
        };
        self.tell(method, params, page);
    }

    /// Hands over the file that a page asks for, or refuses it. The browser is never told to open it:
    /// by then a command could have put something else in its place.
    fn answer(&mut self, asked: &Value) -> (&'static str, Value) {
        let which = &asked["requestId"];
        let address = asked["request"]["url"].as_str().unwrap_or_default();
        let path = Url::parse(address)
            .ok()
            .and_then(|at| at.to_file_path().ok());
        let content = match &path {
            Some(path) => self.files.read(path, MOST_OF_A_FILE),
            None => Err(NoFile::Outside),
        };
        let why = match &content {
            Ok(content) => {
                if let Some(part) = part_of(content, &asked["request"]["headers"]) {
                    let kind = path.as_deref().and_then(media_type);
                    let headers = [("Content-Length", part.len().to_string())]
                        .into_iter()
                        .chain(kind.map(|kind| ("Content-Type", kind.to_owned())))
                        .map(|(name, value)| json!({"name": name, "value": value}));
                    let answer = json!({
                        "requestId": which,
                        "responseCode": 200,
                        "responseHeaders": headers.collect::<Vec<_>>(),
                        "body": STANDARD.encode(part),
                    });
                    return ("Fetch.fulfillRequest", answer);
                }
                "Failed"
            }
            // The page sees that there is none.
            Err(NoFile::Missing) => "Failed",
            Err(why) => {
                // An icon or a manifest is not part of what the page shows.
                if asked["resourceType"] != "Other" {
                    let address = first_line(address);
                    self.note(format!("not opened, because {why}: {address}"));
                }
                "AccessDenied"
            }
        };
        let refusal = json!({"requestId": which, "errorReason": why});
        ("Fetch.failRequest", refusal)
    }

    fn note(&mut self, error: String) {
        if self.errors.len() < MOST_ERRORS && !self.errors.contains(&error) {
            self.errors.push(error);
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if let Some(handle) = self.stderr.take() {
            handle.abort();
        }
    }
}

/// A new folder in `profiles`, where no command can write.
pub fn private_folder(profiles: &Path) -> Result<tempfile::TempDir, BrowserError> {
    recode_gate::work_folder(profiles, PROFILE).map_err(|error| {
        let folder = profiles.display();
        BrowserError::NotStarted(format!(
            "cannot make a folder for the browser in {folder}: {error}"
        ))
    })
}

/// The part of a file that is asked for, as for a film that is played from the middle.
fn part_of<'a>(content: &'a [u8], headers: &Value) -> Option<&'a [u8]> {
    let range = headers.as_object().and_then(|headers| {
        let mut named = headers.iter();
        named.find(|(name, _)| name.eq_ignore_ascii_case("range"))
    });
    let range = range
        .and_then(|(_, range)| range.as_str()?.strip_prefix("bytes=")?.split_once('-'))
        .and_then(|(from, to)| Some((from.parse::<usize>().ok()?, to.parse::<usize>().ok())));
    let Some((from, to)) = range else {
        return Some(content);
    };
    let end = to.map_or(content.len(), |to| to.saturating_add(1).min(content.len()));
    content.get(from..end)
}

/// What a file is for the browser. Of one that is not listed, it finds out by itself. A text says in
/// itself how it is encoded.
fn media_type(path: &Path) -> Option<&'static str> {
    let ending = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ending.as_str() {
        "html" | "htm" => "text/html",
        "xhtml" => "application/xhtml+xml",
        "xml" => "text/xml",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" | "map" => "application/json",
        "txt" | "md" | "csv" => "text/plain",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "vtt" => "text/vtt",
        _ => return None,
    })
}

/// What a message of the browser says went wrong in the page, if it does.
fn error_in(message: &Value) -> Option<String> {
    let about = &message["params"];
    match message["method"].as_str()? {
        "Runtime.exceptionThrown" => {
            let text = told(&about["exceptionDetails"]).unwrap_or("of an unknown kind");
            Some(format!("Uncaught exception: {}", first_line(text)))
        }
        "Runtime.consoleAPICalled" if about["type"] == "error" => {
            let said: Vec<&str> = (about["args"].as_array()?.iter())
                .filter_map(|part| part["value"].as_str().or(part["description"].as_str()))
                .collect();
            let said = said.join(" ");
            (!said.trim().is_empty()).then(|| format!("console.error: {}", first_line(&said)))
        }
        "Network.responseReceived" => {
            let code = about["response"]["status"]
                .as_u64()
                .filter(|code| *code >= 400)?;
            let address = about["response"]["url"].as_str().unwrap_or_default();
            let is_icon = address.ends_with("favicon.ico");
            (!is_icon).then(|| format!("HTTP {code} on {}", first_line(address)))
        }
        _ => None,
    }
}

/// How the browser describes what a script threw.
fn told(thrown: &Value) -> Option<&str> {
    let described = thrown["exception"]["description"].as_str();
    described.or(thrown["text"].as_str())
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    line.chars().take(180).collect()
}

/// Drains the browser's stderr so it can never block, keeping a concise reason if it crashes.
async fn drain_stderr(mut stream: ChildStderr) -> String {
    const MAX_LINE: usize = 512;
    let mut partial = Vec::new();
    let mut fatal: Option<String> = None;
    let mut last = String::new();
    let mut record = |raw: &[u8]| {
        let line = String::from_utf8_lossy(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if fatal.is_none() && (trimmed.contains("FATAL:") || trimmed.contains("Check failed")) {
            fatal = Some(trimmed.chars().take(240).collect());
        }
        last = trimmed.chars().take(240).collect();
    };
    let mut buf = [0u8; 1024];
    loop {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for &byte in &buf[..n] {
                    if byte == b'\n' {
                        record(&partial);
                        partial.clear();
                    } else if partial.len() < MAX_LINE {
                        partial.push(byte);
                    }
                }
            }
        }
    }
    if !partial.is_empty() {
        record(&partial);
    }
    fatal.unwrap_or(last)
}
