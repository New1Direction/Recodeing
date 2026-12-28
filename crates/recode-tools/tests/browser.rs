//! The browser that looks at pages: what it is kept from, what a page gets, and that it ends.
//!
//! A script plays the browser, which shows exactly what one is told. A real one, if `RECODE_CHROME_BIN` names it, looks
//! at the pages in `recode-agent/tests/page_files.rs`, and is seen to save nothing here.
#![cfg(unix)]

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use recode_core::Coded;
use recode_tools::browser::{Browser, BrowserError};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Notes all that it is told in `told`. When a page is opened, it says what is in `events` before it answers, and what is
/// in `later` afterwards, each as many `times` as it says. What is in `answers` it gives in place of its own answer.
/// `writes` has files that it changes before it goes on.
const PLAYED: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
here = os.path.dirname(os.path.abspath(__file__))
def there(name, other):
    try: return json.load(open(os.path.join(here, name)))
    except FileNotFoundError: return other
events, answers = there("events", []), there("answers", {})
notes = open(os.path.join(here, "told"), "a", buffering=1)
notes.write(json.dumps({"arguments": sys.argv[1:]}) + "\n")
def say(message):
    times = message.pop("times", 1)
    text = (json.dumps(message).encode() + b"\0") * times
    while text: text = text[os.write(4, text):]
rest = b""
while True:
    part = os.read(3, there("reads", 65536))
    if not part: break
    time.sleep(there("rests", 0))
    rest += part
    while b"\0" in rest:
        text, rest = rest.split(b"\0", 1)
        message = json.loads(text)
        notes.write(json.dumps(message) + "\n")
        method = message["method"]
        if method == "Page.navigate":
            for event in events: say(event)
            for path, text in there("writes", {}).items():
                time.sleep(0.3)
                open(path, "w").write(text)
        answer = answers.get(method, {"result": {
            "Target.createTarget": {"targetId": "its-page"},
            "Target.attachToTarget": {"sessionId": "its-session"},
            "Runtime.evaluate": {"result": {"value": "complete"}},
        }.get(method, {})})
        if answer == "ends": sys.exit(3)
        say({"id": message["id"], **answer})
        if method == "Page.navigate":
            for event in there("later", []): say(event)
"#;

struct Place {
    _temp: tempfile::TempDir,
    top: PathBuf,
    project: PathBuf,
    profiles: PathBuf,
}

fn place() -> Place {
    let temp = tempfile::tempdir().unwrap();
    let top = temp.path().canonicalize().unwrap();
    let project = top.join("project");
    fs::create_dir(&project).unwrap();
    program(&top.join("browser"), PLAYED);
    Place {
        _temp: temp,
        project,
        profiles: top.join("data/browser"),
        top,
    }
}

fn program(at: &Path, text: &str) {
    fs::write(at, text).unwrap();
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Place {
    fn has(&self, name: &str, content: impl AsRef<[u8]>) -> &Place {
        let path = self.project.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
        self
    }

    /// What the played browser does otherwise.
    fn set(&self, name: &str, value: &Value) -> &Place {
        fs::write(self.top.join(name), value.to_string()).unwrap();
        self
    }

    /// How it asks for files: for one of the project by its name, or for one with a whole address.
    fn asking(&self, asked: &[(&str, Value)]) -> Value {
        let events = asked.iter().map(|(file, headers)| {
            let address = match file.contains(':') {
                true => (*file).to_owned(),
                false => format!("file://{}/{file}", self.project.display()),
            };
            let kind = if file.ends_with(".ico") { "Other" } else { "Image" };
            json!({"method": "Fetch.requestPaused", "params": {
                "requestId": file, "resourceType": kind, "request": {"url": address, "headers": headers},
            }})
        });
        events.collect()
    }

    async fn open(&self) -> Result<Browser, BrowserError> {
        let bin = self.top.join("browser");
        Browser::open(&bin, &self.project, &self.profiles, (800, 600)).await
    }

    /// Opens a page, and gives the browser when all that it asked for meanwhile is answered.
    async fn visit(&self) -> Browser {
        let mut browser = self.open().await.unwrap();
        let address = "file:///any.html";
        browser.go(address, Duration::from_secs(5)).await.unwrap();
        browser.eval_js("1").await.unwrap();
        browser
    }

    fn told(&self) -> Vec<Value> {
        let told = fs::read_to_string(self.top.join("told")).unwrap();
        told.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// What it was told about a file that it asked for.
    fn answer_for(&self, file: &str) -> Value {
        let mut told = self.told().into_iter();
        told.find(|told| told["params"]["requestId"] == file)
            .unwrap_or_else(|| panic!("no answer for {file}"))
    }
}

fn body_of(answer: &Value) -> Vec<u8> {
    assert_eq!(answer["method"], "Fetch.fulfillRequest", "{answer}");
    STANDARD
        .decode(answer["params"]["body"].as_str().unwrap())
        .unwrap()
}

fn header<'a>(answer: &'a Value, name: &str) -> Option<&'a str> {
    let headers = answer["params"]["responseHeaders"].as_array()?;
    let header = headers.iter().find(|header| header["name"] == name)?;
    header["value"].as_str()
}

#[tokio::test]
async fn a_browser_is_kept_from_files_before_it_has_a_page() {
    let place = place();
    place.visit().await;
    let told = place.told();
    let methods: Vec<&str> = (told.iter().skip(1))
        .map(|told| told["method"].as_str().unwrap())
        .collect();
    let first = [
        "Fetch.enable",
        "Browser.setDownloadBehavior",
        "Target.createTarget",
        "Target.attachToTarget",
    ];
    assert_eq!(methods[..4], first);
    assert_eq!(told[1]["params"]["patterns"][0]["urlPattern"], "file://*");
    assert_eq!(told[2]["params"]["behavior"], "deny");
    // Said to the browser itself, these hold for every page.
    assert!(told[1..3].iter().all(|told| told["sessionId"].is_null()));
    assert_eq!(told[3]["params"]["url"], "about:blank");
    assert_eq!(told[5]["sessionId"], "its-session");
    // Whoever knows the port of a browser can have it do anything.
    let arguments = told[0]["arguments"].to_string();
    assert!(arguments.contains("--remote-debugging-pipe"), "{arguments}");
    assert!(!arguments.contains("-port"), "{arguments}");
}

#[tokio::test]
async fn a_browser_that_cannot_be_kept_from_files_gets_no_page() {
    for method in ["Fetch.enable", "Browser.setDownloadBehavior"] {
        let place = place();
        place.set(
            "answers",
            &json!({method: {"error": {"message": "no such method"}}}),
        );
        let error = place.open().await.map(|_| ()).unwrap_err();
        assert_eq!(error.code(), "browser_failed");
        let error = error.to_string();
        assert!(error.contains(method), "{error}");
        assert!(error.contains("no such method"), "{error}");
        let told = place.told();
        let has_page = (told.iter()).any(|told| told["method"] == "Target.createTarget");
        assert!(!has_page, "{told:?}");
    }
}

#[tokio::test]
async fn a_page_gets_the_files_of_its_project_and_no_others() {
    let place = place();
    fs::write(place.top.join("key.txt"), "private").unwrap();
    symlink("..", place.project.join("up")).unwrap();
    place
        .has("a b#c.svg", "<svg/>")
        .has("data.unknown", "own")
        .has(".env", "private");
    let asked = [
        "a%20b%23c.svg?p=1",
        "data.unknown",
        "none.png",
        "up/key.txt",
        ".env",
        "file://elsewhere/key.txt",
        "file:///icon.ico",
    ];
    let asked = place.asking(&asked.map(|file| (file, json!({}))));
    let browser = place.set("events", &asked).visit().await;
    let own = place.answer_for("a%20b%23c.svg?p=1");
    assert_eq!(body_of(&own), b"<svg/>");
    assert_eq!(header(&own, "Content-Type"), Some("image/svg+xml"));
    assert_eq!(header(&own, "Content-Length"), Some("6"));
    let unknown = place.answer_for("data.unknown");
    assert_eq!(body_of(&unknown), b"own");
    assert_eq!(header(&unknown, "Content-Type"), None);
    for (file, reason) in [
        ("none.png", "Failed"),
        ("up/key.txt", "AccessDenied"),
        (".env", "AccessDenied"),
        ("file://elsewhere/key.txt", "AccessDenied"),
        ("file:///icon.ico", "AccessDenied"),
    ] {
        let answer = place.answer_for(file);
        assert_eq!(answer["method"], "Fetch.failRequest", "{answer}");
        assert_eq!(answer["params"]["errorReason"], reason, "{file}");
    }
    // The browser opens nothing by itself: by then something else could be there.
    let told = place.told();
    assert!(
        !told
            .iter()
            .any(|told| told["method"] == "Fetch.continueRequest")
    );
    let errors = browser.errors.join("\n");
    assert_eq!(browser.errors.len(), 3, "{errors}");
    assert!(errors.contains("not opened, because it is outside the project"));
    assert!(errors.contains("not opened, because its name says that it holds a secret"));
    // A page shows by itself what is missing, and an icon is not part of what it shows.
    assert!(!errors.contains("none.png"), "{errors}");
    assert!(!errors.contains("icon.ico"), "{errors}");
}

/// A film that is played from the middle.
#[tokio::test]
async fn a_part_of_a_file_can_be_asked_for() {
    let place = place();
    let parts = [
        ("bytes=0-", "0123456789"),
        ("bytes=4-", "456789"),
        ("bytes=2-5", "2345"),
        ("bytes=8-99", "89"),
    ];
    let names: Vec<String> = (0..=parts.len()).map(|at| format!("{at}.mp4")).collect();
    let mut asked = Vec::new();
    for (name, (range, _)) in names.iter().zip(parts) {
        place.has(name, "0123456789");
        asked.push((name.as_str(), json!({"range": range})));
    }
    let last = names.last().unwrap();
    place.has(last, "0123456789");
    asked.push((last, json!({"Range": "bytes=11-"})));
    place.set("events", &place.asking(&asked)).visit().await;
    for (name, (range, part)) in names.iter().zip(parts) {
        let answer = place.answer_for(name);
        assert_eq!(body_of(&answer), part.as_bytes(), "{range}");
        assert_eq!(header(&answer, "Content-Type"), Some("video/mp4"));
    }
    let after_the_end = place.answer_for(last);
    assert_eq!(after_the_end["method"], "Fetch.failRequest");
}

/// `alert` holds up the page, and so whatever is asked of it, until somebody answers.
#[tokio::test]
async fn a_dialog_of_a_page_is_answered() {
    let place = place();
    let opened =
        json!({"method": "Page.javascriptDialogOpening", "sessionId": "its-session", "params": {}});
    place.set("events", &json!([opened])).visit().await;
    let told = place.told();
    let answer = (told.iter()).find(|told| told["method"] == "Page.handleJavaScriptDialog");
    let answer = answer.expect("no answer");
    assert_eq!(answer["params"]["accept"], true);
    assert_eq!(answer["sessionId"], "its-session");
}

#[tokio::test]
async fn what_goes_wrong_in_a_page_is_kept_once() {
    let place = place();
    let event = |method: &str, params: Value| json!({"method": method, "params": params});
    let thrown = event(
        "Runtime.exceptionThrown",
        json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": "TypeError: x\n    at y"}}}),
    );
    let said = |kind: &str, text: &str| {
        let args = json!([{"value": text}, {"description": "Error: z"}]);
        event(
            "Runtime.consoleAPICalled",
            json!({"type": kind, "args": args}),
        )
    };
    let got = |code: u16, address: &str| {
        let response = json!({"status": code, "url": address});
        event("Network.responseReceived", json!({"response": response}))
    };
    place.set(
        "events",
        &json!([
            thrown,
            thrown,
            said("error", "broken:"),
            said("log", "an error, in a way"),
            got(404, "http://127.0.0.1:1/a.js"),
            got(200, "http://127.0.0.1:1/b.js"),
            got(404, "http://127.0.0.1:1/favicon.ico"),
        ]),
    );
    let browser = place.visit().await;
    assert_eq!(
        browser.errors,
        [
            "Uncaught exception: TypeError: x",
            "console.error: broken: Error: z",
            "HTTP 404 on http://127.0.0.1:1/a.js",
        ]
    );
}

#[tokio::test]
async fn a_page_with_no_end_of_errors_is_not_listened_to_for_ever() {
    let place = place();
    let said = (0..40).map(|at| {
        let args = json!([{"value": format!("broken {at}\n{}", "x".repeat(999))}]);
        json!({"method": "Runtime.consoleAPICalled", "params": {"type": "error", "args": args}})
    });
    place.set("events", &said.collect());
    let browser = place.visit().await;
    assert_eq!(browser.errors.len(), 16);
    assert_eq!(browser.errors[0], "console.error: broken 0");
}

/// A film takes the browser longer to read than whoever waits has time.
#[tokio::test]
async fn a_large_file_is_handed_over_whole_while_others_wait() {
    let place = place();
    let film: Vec<u8> = (0..6 << 20).map(|at: usize| (at % 251) as u8).collect();
    let asked = place.asking(&["film.webm", "late.css"].map(|file| (file, json!({}))));
    place
        .has("film.webm", &film)
        .has("late.css", "own")
        .set("rests", &json!(0.002))
        .set("later", &asked);
    let mut browser = place.open().await.unwrap();
    let address = "file:///any.html";
    browser.go(address, Duration::ZERO).await.unwrap();
    for _ in 0..20 {
        browser.wait(Duration::from_millis(5)).await;
    }
    browser.eval_js("1").await.unwrap();
    assert!(
        body_of(&place.answer_for("film.webm")) == film,
        "it differs"
    );
    assert_eq!(body_of(&place.answer_for("late.css")), b"own");
}

#[tokio::test]
async fn a_browser_that_ends_is_not_waited_for() {
    let place = place();
    place.set("answers", &json!({"Page.navigate": "ends"}));
    let mut browser = place.open().await.unwrap();
    let begun = Instant::now();
    let error = browser.go("file:///any.html", Duration::from_secs(5)).await;
    let error = error.unwrap_err();
    assert_eq!(error.code(), "browser_lost");
    let error = error.to_string();
    assert!(error.contains("has ended"), "{error}");
    assert!(error.contains('3'), "{error}");
    assert!(begun.elapsed() < Duration::from_secs(4));
}

/// What a check looks for can be at the very end.
#[tokio::test]
async fn a_long_page_is_read_whole_or_not_at_all() {
    let place = place();
    let page = format!("<p>{}</p>the end", "\u{1}é".repeat(6 << 20));
    let says = |page: Value| json!({"Runtime.evaluate": {"result": {"result": {"value": page}}}});
    place.set("answers", &says(page.clone().into()));
    let mut browser = place.open().await.unwrap();
    assert!(browser.text().await.unwrap() == page, "it differs");
    // The page itself says so when it is longer than what is read.
    place.set("answers", &says(Value::Null));
    let mut browser = place.open().await.unwrap();
    let error = browser.text().await.unwrap_err().to_string();
    assert!(error.contains("too long"), "{error}");
}

/// A page that shortens a text can cut an emoji in two. The browser says a half as it is, which is no JSON for others.
#[tokio::test]
async fn half_of_a_character_does_not_end_a_check() {
    let place = place();
    let page = r#""\ud83d\ude80 a \ud83d b \ude80\ud83d c \\ud83d \\\ud83d""#;
    let answers =
        format!(r#"{{"Runtime.evaluate": {{"result": {{"result": {{"value": {page}}}}}}}}}"#);
    fs::write(place.top.join("answers"), answers).unwrap();
    let mut browser = place.open().await.unwrap();
    let text = browser.text().await.unwrap();
    assert_eq!(
        text,
        "🚀 a \u{fffd} b \u{fffd}\u{fffd} c \\ud83d \\\u{fffd}"
    );
    let place = self::place();
    let half = r#"{"method": "Runtime.consoleAPICalled", "params": {"type": "error", "args": [{"value": "half: \ud83d"}]}}"#;
    // Nested deeper than what is read here. It is passed over.
    let deep = format!(
        r#"{{"method": "any", "params": {}{}}}"#,
        "[".repeat(200),
        "]".repeat(200)
    );
    fs::write(place.top.join("events"), format!("[{deep}, {half}]")).unwrap();
    let browser = place.visit().await;
    assert_eq!(browser.errors, ["console.error: half: \u{fffd}"]);
}

/// When a page asks for many, they would all be in memory otherwise.
#[tokio::test]
async fn a_file_is_read_only_when_the_one_before_it_is_handed_over() {
    let place = place();
    place.has("large.bin", vec![b'x'; 4 << 20]);
    place.has("next.txt", "as it was when it was asked for");
    let asked = [("large.bin", json!({})), ("next.txt", json!({}))];
    place.set("events", &place.asking(&asked));
    // The browser does this before it takes the first.
    let next = place.project.join("next.txt");
    place.set(
        "writes",
        &json!({ (next.to_str().unwrap()): "as it is now" }),
    );
    place.visit().await;
    let answer = place.answer_for("next.txt");
    assert_eq!(body_of(&answer), b"as it is now");
}

/// What a page says without end, and a file that it asks for first: while that is sent, the rest piles up.
fn a_flood(place: &Place, times: usize) -> Value {
    place.has("large.bin", vec![b'x'; 4 << 20]);
    let mut flood = place.asking(&[("large.bin", json!({}))]);
    let said =
        json!({"method": "Runtime.consoleAPICalled", "params": {"type": "log"}, "times": times});
    flood.as_array_mut().unwrap().push(said);
    flood
}

#[tokio::test]
async fn a_page_that_says_much_is_still_answered() {
    let place = place();
    place.set("events", &a_flood(&place, 250_000));
    let begun = Instant::now();
    place.visit().await;
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(8), "{took:?}");
}

#[tokio::test]
async fn a_page_that_says_much_does_not_hold_up_a_time_limit() {
    let place = place();
    place.set("later", &a_flood(&place, 700_000));
    let mut browser = place.open().await.unwrap();
    browser.call("Page.navigate", json!({})).await.unwrap();
    let begun = Instant::now();
    browser.wait(Duration::from_millis(500)).await;
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// An address that leads nowhere, for example.
#[tokio::test]
async fn a_page_that_cannot_be_opened_is_an_error() {
    let place = place();
    let answer = json!({"result": {"errorText": "net::ERR_CONNECTION_REFUSED"}});
    place.set("answers", &json!({"Page.navigate": answer}));
    let mut browser = place.open().await.unwrap();
    let error = browser.go("http://127.0.0.1:1/", Duration::ZERO).await;
    let error = error.unwrap_err();
    assert_eq!(error.code(), "browser_failed");
    let error = error.to_string();
    assert!(error.contains("ERR_CONNECTION_REFUSED"), "{error}");
}

/// What is in it decides what the browser does.
#[tokio::test]
async fn a_profile_is_private_and_goes_with_its_browser() {
    let place = place();
    let made = |name: &str, age: u64| {
        let folder = place.profiles.join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Preferences"), "{}").unwrap();
        let at = std::time::SystemTime::now() - Duration::from_secs(age * 60 * 60);
        fs::File::open(&folder).unwrap().set_modified(at).unwrap();
        folder
    };
    let left_long_ago = made("recode-browser-old", 25);
    let of_another_run = made("recode-browser-new", 1);
    let of_somebody_else = made("notes", 25);
    let browser = place.open().await.unwrap();
    assert!(!left_long_ago.exists());
    assert!(of_another_run.exists() && of_somebody_else.exists());
    let arguments = place.told()[0]["arguments"].clone();
    let profile = (arguments.as_array().unwrap().iter())
        .find_map(|argument| argument.as_str()?.strip_prefix("--user-data-dir="))
        .map(PathBuf::from)
        .unwrap();
    assert_eq!(profile.parent(), Some(place.profiles.as_path()));
    let mode = fs::metadata(&profile).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    drop(browser);
    assert!(!profile.exists());
}

/// On a Mac, Chrome starts from a copy of itself. One that is killed leaves it behind, and browsers that start together
/// take each other's away.
#[tokio::test]
async fn a_browser_makes_no_copy_of_itself() {
    let place = place();
    let _browser = place.open().await.unwrap();
    let arguments = place.told()[0]["arguments"].clone();
    let is_told_so = |argument: &Value| argument == "--disable-features=MacAppCodeSignClone";
    assert!(arguments.as_array().unwrap().iter().any(is_told_so));
}

/// As a browser has its pages in processes of their own.
#[tokio::test]
async fn a_browser_is_stopped_with_what_it_started() {
    let place = place();
    let [begun, late] = ["begun", "late"].map(|name| place.top.join(name));
    let script = format!(
        "#!/bin/sh\nsh -c 'touch \"{}\"; sleep 3; touch \"{}\"'\n",
        begun.display(),
        late.display()
    );
    program(&place.top.join("browser"), &script);
    let opened = tokio::time::timeout(Duration::from_millis(1_500), place.open());
    assert!(opened.await.is_err(), "it opened");
    assert!(begun.exists());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!late.exists(), "it went on");
}

/// Without being told not to, a browser saves what a page gives it, and asks nobody.
#[tokio::test]
async fn a_page_saves_no_file() {
    let Some(real) = std::env::var_os("RECODE_CHROME_BIN") else {
        return;
    };
    let place = place();
    let downloads = place.top.join("downloads");
    fs::create_dir(&downloads).unwrap();
    // Not into the folder of the person who runs this, should it fail.
    let settings = json!({"download": {"default_directory": downloads}}).to_string();
    let script = format!(
        r#"#!/bin/sh
for one in "$@"; do case "$one" in --user-data-dir=*) profile="${{one#*=}}";; esac; done
mkdir "$profile/Default" && printf %s '{settings}' > "$profile/Default/Preferences"
exec '{}' "$@"
"#,
        Path::new(&real).display()
    );
    program(&place.top.join("browser"), &script);
    place.has(
        "index.html",
        "<a id=a download=saved.txt href='data:text/plain,saved'>a</a><script>a.click()</script>",
    );
    let mut browser = place.open().await.unwrap();
    let page = place.project.join("index.html");
    let address = recode_tools::browser::address_of(&page).unwrap();
    let longest = Duration::from_secs(10);
    browser.go(&address, longest).await.unwrap();
    assert_eq!(browser.eval_js("a.download").await.unwrap(), "saved.txt");
    browser.wait(Duration::from_secs(2)).await;
    let saved: Vec<_> = fs::read_dir(downloads).unwrap().collect();
    assert!(saved.is_empty(), "{saved:?}");
}
