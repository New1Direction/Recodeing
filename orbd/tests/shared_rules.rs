//! The rules that orbd shares with the coding agent, on the cases that the tests of both read
//! (`crates/recode-tape/tests/recode-*-v1.json`): what is hidden as a secret, which commands are refused, and what
//! becomes of a model request that failed. Where orbd answers differently, the case is named here with the reason.
//!
//! No Docker and no model: commands are only read, and the provider is a socket in this process.
use orbd::coder::gateway;
use orbd::coder_rules::{is_destructive, parse_effect, safe_to_retry};
use orbd::threads::redact;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;

const SECRETS: &str = include_str!("../../crates/recode-tape/tests/recode-redact-v1.json");
const COMMANDS: &str = include_str!("../../crates/recode-tape/tests/recode-command-guard-v1.json");
const RETRIES: &str = include_str!("../../crates/recode-tape/tests/recode-retries-v1.json");

fn cases(vectors: &str, list: &str) -> Vec<Value> {
    let vectors: Value = serde_json::from_str(vectors).unwrap();
    vectors[list].as_array().unwrap().clone()
}

fn text<'a>(case: &'a Value, member: &str) -> &'a str {
    case[member].as_str().unwrap()
}

/// `text` with the one marker of the index for each of the shared ones.
fn with_index_marker(text: &str) -> String {
    let mut parts = text.split("[REDACTED:");
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |out, part| {
        out + "«redacted»" + part.split_once(']').unwrap().1
    })
}

// ---------------------------------------------------------------------------
// Secrets

/// Cases of which the search index hides more than a card does. It loses only words by that.
const INDEX_HIDES_MORE: [(&str, &str); 3] = [
    (
        "a call beside a name is a part of a program",
        "any value of twelve characters beside a name such as `token` counts",
    ),
    (
        "a key inside the value of a name",
        "the name is taken with a value of twelve characters",
    ),
    (
        "a commit",
        "a hex number of forty digits can be a key as well",
    ),
];

#[test]
fn what_enters_the_search_index_has_no_secret_of_the_shared_cases() {
    let mut more = BTreeSet::new();
    for case in cases(SECRETS, "strict_cases") {
        let input = text(&case, "input");
        let expected = with_index_marker(case["output"].as_str().unwrap_or(input));
        let shown = redact(input);
        if shown == expected {
            continue;
        }
        assert!(shown.contains("«redacted»"), "{}: {shown}", case["name"]);
        more.insert(text(&case, "name").to_string());
    }
    let named = INDEX_HIDES_MORE.map(|(name, _)| name.to_string());
    assert_eq!(more, BTreeSet::from(named));

    for case in cases(SECRETS, "cases") {
        let input = text(&case, "input");
        let kept = case["output"].as_str().unwrap_or(input);
        if input.contains("hunter2") && !kept.contains("hunter2") {
            assert!(!redact(input).contains("hunter2"), "{}", case["name"]);
        }
    }
}

// ---------------------------------------------------------------------------
// Commands

/// What becomes of a command, from the least strict answer to the strictest one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Answer {
    Run,
    Ask,
    Refuse,
}
use Answer::{Ask, Refuse, Run};

/// orbd's answers under the permissions `standard` and `autonomous`, which stand beside the modes `workspace` and
/// `free` of the shared cases. This is how `coder.rs` sorts the calls of `execute_command`.
fn orbd_answers(command: &str) -> [Answer; 2] {
    match parse_effect(command) {
        Some(Err(_)) => [Refuse, Refuse],
        // The host does it, after a person approved exactly this.
        Some(Ok(_)) => [Ask, Ask],
        None if is_destructive(command) => [Ask, Run],
        None => [Run, Run],
    }
}

fn shared_answers(case: &Value) -> [Answer; 2] {
    let read = |answer: &Value| match answer.as_str().unwrap() {
        "run" => Run,
        "ask" => Ask,
        "refuse" => Refuse,
        other => panic!("no answer is called {other}"),
    };
    match case["rust"].as_array() {
        Some(each) => [read(&each[1]), read(&each[2])],
        None => [read(&case["rust"]); 2],
    }
}

/// Cases in which orbd is stricter for some command.
const STRICTER: [(&str, &str); 9] = [
    (
        "Ordinary commands: the mode decides",
        "a pattern sees `chmod -R`, `chown -R`, `dd if=` and `mkfs` with anything after them",
    ),
    (
        "Text that only Solo follows into a shell",
        "a pattern sees `rm -rf` in a quoted text too",
    ),
    (
        "The dangerous words only as text",
        "the patterns do not tell a text from a command, so a person is asked",
    ),
    (
        "git push",
        "only the host pushes: one commit to one branch, after a person approved it",
    ),
    (
        "A push that sends nothing",
        "the host takes no flags, and only the host pushes",
    ),
    (
        "A push under another name",
        "only the host pushes, and only what it can read exactly",
    ),
    (
        "A push in a command that git runs",
        "only the host pushes, and only a command that stands alone",
    ),
    (
        "A push that the line spells in another way",
        "only the host pushes, and only what it can read exactly",
    ),
    (
        "Text that mentions a push",
        "a command that has `git push` in it has to be exactly one",
    ),
];

const OWN_COPY: &str = "an orb has a copy of the project and a home folder of its own. The files of the person that \
    this guard protects are not in it, and what a run changed is looked at before it is used";
const NO_LOGIN: &str = "nothing on this machine is lost, an orb has no login of the person, and during a run it \
    reaches no network that the person did not allow. A secret that the person put into the orb can be used";

/// Cases in which orbd is less strict for some command. None of them destroys anything outside of the orb.
const LOOSER: [(&str, &str); 5] = [
    ("A command that writes or deletes a guarded file", OWN_COPY),
    ("A guarded file that lands in a folder", OWN_COPY),
    ("A command that writes Solo's own settings", OWN_COPY),
    ("Publishing in other ways that Solo knows", NO_LOGIN),
    ("Publishing that neither refuses", NO_LOGIN),
];

#[test]
fn commands_are_answered_as_the_shared_cases_say_but_for_the_ones_named_here() {
    let (mut stricter, mut looser) = (BTreeSet::new(), BTreeSet::new());
    for case in cases(COMMANDS, "cases") {
        let shared = shared_answers(&case);
        for command in case["commands"].as_array().unwrap() {
            let command = command.as_str().unwrap();
            let command = command
                .replace("{data}", "/home/orb/.local/share/recode")
                .replace("{home}", "/home/orb")
                .replace("{project}", "/workspace/project");
            let own = orbd_answers(&command);
            if (0..2).any(|mode| own[mode] > shared[mode]) {
                stricter.insert(text(&case, "name").to_string());
            }
            if (0..2).any(|mode| own[mode] < shared[mode]) {
                looser.insert(text(&case, "name").to_string());
                assert_ne!(case["rule"], "destroys", "{command}");
            }
            if shared[0] != Run && case["rule"] == "destroys" {
                assert!(!safe_to_retry(&command, "true"), "{command}");
            }
        }
    }
    let named = |list: &[(&str, &str)]| -> BTreeSet<String> {
        list.iter().map(|(name, _)| name.to_string()).collect()
    };
    assert_eq!(stricter, named(&STRICTER));
    assert_eq!(looser, named(&LOOSER));
}

#[test]
fn an_interrupted_command_that_changes_files_is_not_started_again() {
    for command in [
        "find src -name '*.o' -delete",
        "find src -exec touch {} +",
        "find src -okdir touch {} +",
        "git status\nrm -r build",
        "ls\ntouch x",
    ] {
        assert!(!safe_to_retry(command, "make check"), "{command}");
    }
    for command in ["find src -name '*.rs'", "grep -r foo .", "git log -5"] {
        assert!(safe_to_retry(command, "make check"), "{command}");
    }
}

// ---------------------------------------------------------------------------
// Requests to a model

/// Shared cases in which a request is sent again. orbd sends each one once: the run is paused, and a person decides
/// with `agent retry-model` whether it may be paid for a second time.
const PERSON: &str = "the provider can have done the work and lost the answer, so a person decides whether it is paid \
    for again";
const PAUSED_INSTEAD: [(&str, &str); 5] = [
    ("The provider is busy or broken", PERSON),
    ("A limit per minute, in words that mention the plan", PERSON),
    ("The provider names a wait", PERSON),
    ("It names one in words that are not a number", PERSON),
    (
        "The conversation is too long",
        "orbd has no way to make the conversation of a run shorter, so the run is paused with the message",
    ),
];

const CHILD_SENDS: &str = "ORBD_TEST_REQUESTS";

/// The part of the test below that runs in a process of its own, because the address of the provider is read from
/// the environment.
#[test]
fn child_sends_each_request_once() {
    let Ok(count) = std::env::var(CHILD_SENDS) else {
        return;
    };
    let home = std::path::PathBuf::from(std::env::var("ORBD_HOME").unwrap());
    for _ in 0..count.parse::<usize>().unwrap() {
        let sent = gateway::call(&home, &json!({ "model": "made-up", "messages": [] }));
        assert!(sent.is_err(), "{sent:?}");
    }
}

/// Read a request to its end and answer it.
fn answer(stream: TcpStream, given: &Value) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    reader.read_exact(&mut vec![0; length]).unwrap();
    let body = given["body"].as_str().unwrap_or("");
    let none = serde_json::Map::new();
    let headers = given["headers"].as_object().unwrap_or(&none).iter();
    let headers: String = headers
        .map(|(name, value)| format!("{name}: {}\r\n", value.as_str().unwrap()))
        .collect();
    let reply = format!(
        "HTTP/1.1 {} Made Up\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        given["status"],
        body.len()
    );
    reader.into_inner().write_all(reply.as_bytes()).unwrap();
}

#[test]
fn a_request_that_failed_is_never_sent_again_without_a_person() {
    let cases = cases(RETRIES, "cases");
    let not_stopped = cases.iter().filter(|case| case["rust"] != "stop");
    let not_stopped: BTreeSet<&str> = not_stopped.map(|case| text(case, "name")).collect();
    let named = PAUSED_INSTEAD.map(|(name, _)| name);
    assert_eq!(not_stopped, BTreeSet::from(named));

    let answers: Vec<Value> = cases
        .iter()
        .flat_map(|case| case["answers"].as_array().unwrap().clone())
        .collect();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let home = std::env::temp_dir().join(format!("orbd-shared-rules-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let count = answers.len();
    let server = std::thread::spawn(move || {
        // The last connection is the one that this test makes when the child is done.
        let refused = json!({ "status": 500 });
        let mut seen = 0;
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            let mut first = [0; 1];
            if stream.peek(&mut first).unwrap() == 0 {
                break;
            }
            answer(stream, answers.get(seen).unwrap_or(&refused));
            seen += 1;
        }
        seen
    });
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_sends_each_request_once", "--nocapture"])
        .env(CHILD_SENDS, count.to_string())
        .env("ORBD_HOME", &home)
        .env("ORBD_MODEL_BASE_URL", format!("http://{address}"))
        .env("ORBD_MODEL_PROVIDER", "openrouter")
        .env_remove("ORBD_MODEL_ONLY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("ORBD_ALLOW_KEY_TO_CUSTOM_BASE")
        .output()
        .unwrap();
    drop(TcpStream::connect(address).unwrap());
    let seen = server.join().unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    let said = String::from_utf8_lossy(&child.stdout) + String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success(), "{said}");
    assert_eq!(seen, count, "{said}");
}
