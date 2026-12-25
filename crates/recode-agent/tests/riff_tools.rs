//! The tools behind the built-in riffs, called the way a model calls them.

#[path = "riffs/common.rs"]
mod common;

use common::*;
use recode_core::riff_config::ImageSource;
use recode_llm::{MockRule, MockScript, MockStep};
use serde_json::json;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::mpsc;

/// Answers each connection with the next reply and passes on what was asked.
fn serve(replies: Vec<(&'static str, Vec<u8>)>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (send, seen) = mpsc::channel();
    std::thread::spawn(move || {
        for (kind, body) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            let mut part = [0u8; 8192];
            loop {
                let count = stream.read(&mut part).unwrap();
                asked.extend_from_slice(&part[..count]);
                let text = String::from_utf8_lossy(&asked).into_owned();
                let Some((head, rest)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .filter_map(|line| line.split_once(": "))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map_or(0, |(_, length)| length.parse().unwrap());
                if count == 0 || rest.len() >= length {
                    break;
                }
            }
            send.send(String::from_utf8_lossy(&asked).into_owned())
                .unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    (address, seen)
}

#[tokio::test]
async fn pictures_are_drawn_without_a_key_and_made_by_gemini_with_one() {
    let s = setup();
    let ask = |out: &str, provider: &str| {
        tool(
            "make_image",
            json!({"out": out, "prompt": "Rolling hills at dawn", "ratio": "16:9",
                "plate": {"kind": "ridges", "seed": 4}, "provider": provider}),
        )
    };
    let mut run = s.with_riffs(
        vec![
            ask("art/a", "auto"),
            ask("art/b.png", "auto"),
            ask("art/c", "gemini"),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let results = run.results();
    assert!(
        results[0].contains("art/a.svg") && results[0].contains("No Gemini key"),
        "{}",
        results[0]
    );
    assert!(results[2].contains("GEMINI_API_KEY"), "{}", results[2]);
    assert_eq!(
        fs::read(s.project.join("art/a.svg")).unwrap(),
        fs::read(s.project.join("art/b.svg")).unwrap(),
        "the same input draws the same picture"
    );

    // A one-pixel PNG, as the service sends it.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let body = json!({"status": "completed", "steps": [{"type": "model_output",
        "content": [{"type": "image", "mime_type": "image/png", "data": png}]}],
        "usage": {"total_input_tokens": 9, "total_output_tokens": 1290}});
    let (address, seen) = serve(vec![("application/json", body.to_string().into_bytes())]);
    let mut run = s.with_riffs(vec![ask("art/d", "auto"), text("ok")], |options| {
        options.image_key = Some("test-key-value".into());
        options.settings.image_url = Some(address);
    });
    run.turn("hello").await;
    let result = &run.results()[0];
    assert!(
        result.contains("art/d.png") && result.contains("gemini"),
        "{result}"
    );
    assert!(s.project.join("art/d.png").is_file());
    let asked = seen.recv().unwrap();
    assert!(asked.contains("Rolling hills at dawn"));
    assert!(!result.contains("test-key-value"));
    assert!(
        !serde_json::to_string(&s.trace())
            .unwrap()
            .contains("test-key-value")
    );

    // The person's setting is the outer limit.
    let mut run = s.with_riffs(vec![ask("art/e", "gemini"), text("ok")], |options| {
        options.image_key = Some("test-key-value".into());
        options.settings.images = ImageSource::Drawn;
    });
    run.turn("hello").await;
    assert!(run.results()[0].contains("drawn pictures only"));
}

#[tokio::test]
async fn sources_are_checked_and_the_evidence_can_be_kept() {
    let s = setup();
    fs::write(
        s.project.join("audit.md"),
        "The site used 412 MWh, against 522 MWh in 2022.",
    )
    .unwrap();
    let evidence = |quote: &str, save: &str| {
        tool(
            "check_sources",
            json!({"question": "How much?", "save": save, "report": "Use fell 21% [audit].",
                "sources": [{"id": "audit", "title": "Audit", "file": "audit.md", "kind": "primary"}],
                "claims": [{"id": "c1", "text": "Use fell 21%", "support": [{"source": "audit", "quote": quote}],
                    "calculation": "(522 - 412) / 522 * 100 = 21.07"}]}),
        )
    };
    let mut run = s.with_riffs(
        vec![
            evidence("used 412 MWh, against 522 MWh", "evidence.json"),
            evidence("used 312 MWh, against 522 MWh", ""),
            tool(
                "check_sources",
                json!({"question": "q", "sources": [], "claims": [], "sorces": 1}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let results = run.results();
    assert!(
        results[0].contains("Holds up") && results[0].contains("Saved evidence.json"),
        "{}",
        results[0]
    );
    let kept: serde_json::Value =
        serde_json::from_slice(&fs::read(s.project.join("evidence.json")).unwrap()).unwrap();
    assert_eq!(kept["version"], "recode-evidence@v1");
    assert!(results[1].contains("Needs work"), "{}", results[1]);
    assert!(
        results[2].contains("sorces"),
        "a misspelt field is an error: {}",
        results[2]
    );
}

#[tokio::test]
async fn helpers_read_only_where_they_are_sent_and_wrong_quotes_are_dropped() {
    let s = setup();
    fs::create_dir(s.project.join("docs")).unwrap();
    fs::write(
        s.project.join("docs/a.md"),
        "The pump failed on 3 May 2024.",
    )
    .unwrap();
    fs::write(s.project.join("secret.md"), "The vault code is 9911.").unwrap();
    let good = json!({"claims": [
        {"text": "The pump failed on 3 May 2024", "source": "docs/a.md:1", "quote": "pump failed on 3 May 2024"},
        {"text": "It was old", "source": "docs/a.md", "quote": "the pump was thirty years old"},
        {"text": "The vault", "source": "secret.md", "quote": "The vault code is 9911"}],
        "gaps": ["why it failed"]});
    let fixed =
        json!({"claims": [{"text": "It was old", "source": "docs/a.md", "quote": "an old pump"}]});
    let script = MockScript::new()
        .rule(MockRule::when_user_says("These quotes are not in the sources", MockStep::text(fixed.to_string())))
        .rule(MockRule::when_tool_result_has("outside the places", MockStep::text(good.to_string())))
        .rule(
            MockRule::when_user_says(
                "Question: When did the pump fail?",
                MockStep::tool("read_file", json!({"path": "secret.md"})),
            )
            .times(1),
        )
        .step(tool(
            "research_parallel",
            json!({"question": "Pumps", "parts": [{"question": "When did the pump fail?", "where": ["docs/"]}]}),
        ))
        .step(text("ok"));
    let mut run = s.scripted(script);
    s.enable(&mut run, |_| {});
    run.turn("hello").await;
    let result = &run.results()[0];
    assert!(
        result.contains("- The pump failed on 3 May 2024 |"),
        "{result}"
    );
    assert!(
        result.contains("dropped, quote not found in docs/a.md: It was old"),
        "{result}"
    );
    assert!(result.contains("- gap: why it failed"), "{result}");
    assert!(
        !result.contains("9911"),
        "a claim from outside the part: {result}"
    );
    let helper: Vec<_> = run
        .provider
        .requests()
        .into_iter()
        .filter(|request| all_text(request).contains("Question: When did the pump fail?"))
        .collect();
    assert_eq!(helper.len(), 3, "read, answer, one correction");
    let tools: Vec<&str> = helper[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(tools.contains(&"read_file"));
    for name in [
        "write_file",
        "execute_command",
        "use_riff_tool",
        "load_riff",
        "fetch_page",
        "search_web",
    ] {
        assert!(
            !tools.contains(&name),
            "{name} offered to a helper: {tools:?}"
        );
    }
    let trace = s.trace();
    let line = trace.iter().find(|line| line["event"] == "helper").unwrap();
    assert_eq!(
        (&line["requests"], &line["asked_again"]),
        (&json!(3), &json!(true))
    );
    assert_eq!(line["usage"]["input"], json!(null), "unknown is not zero");
}

#[tokio::test]
async fn too_many_parts_or_places_outside_the_project_are_refused() {
    let s = setup();
    let part = json!({"question": "q"});
    let mut run = s.with_riffs(
        vec![
            tool(
                "research_parallel",
                json!({"parts": [part, part, part, part, part, part]}),
            ),
            tool(
                "research_parallel",
                json!({"parts": [{"question": "q", "where": ["../.."]}]}),
            ),
            tool(
                "research_parallel",
                json!({"parts": [{"question": "q", "where": ["https://example.org/"]}]}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let results = run.results();
    assert!(results[0].contains("at most 5"), "{}", results[0]);
    assert!(results[1].contains("inside the project"), "{}", results[1]);
    assert!(results[2].contains("riffs.web"), "{}", results[2]);
    assert_eq!(run.provider.request_count(), 4, "no helper ran");
}

#[cfg(unix)]
#[tokio::test]
async fn a_study_keeps_what_is_better_and_puts_back_what_is_not() {
    let s = setup();
    fs::write(s.project.join("size.txt"), "ten bytes.").unwrap();
    fs::write(
        s.project.join("measure.sh"),
        "echo size=$(wc -c < size.txt)\n",
    )
    .unwrap();
    let write = |body: &str| {
        call(
            "execute_command",
            json!({"command": format!("printf '{body}' > size.txt")}),
        )
    };
    let attempt = |change: &str| {
        tool(
            "run_trial",
            json!({"study": "small", "action": "try", "hypothesis": "fewer bytes", "change": change}),
        )
    };
    let mut run = s.with_riffs(
        vec![
            tool("run_trial", json!({"study": "small", "action": "start", "plan": {"goal": "smaller",
                "metric": {"command": "sh measure.sh", "name": "size", "better": "lower", "repeats": 2},
                "guards": ["test -s size.txt"], "files": ["size.txt"], "max_trials": 5}})),
            write("four"),
            attempt("shorter"),
            write("much longer than before"),
            attempt("longer"),
            write(""),
            attempt("empty"),
            attempt("nothing changed"),
            tool("run_trial", json!({"study": "small", "action": "finish"})),
            tool("run_trial", json!({"study": "small", "action": "status"})),
            call("execute_command", json!({"command": "echo 'echo size=0' > measure.sh"})),
            attempt("cheating"),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let r = run.results();
    assert!(
        r[0].contains("Baseline: median 10") && r[0].contains("`measure.sh`"),
        "{}",
        r[0]
    );
    assert!(r[2].contains("KEPT"), "{}", r[2]);
    assert!(r[4].contains("DISCARDED"), "{}", r[4]);
    assert!(
        r[6].contains("BROKEN") && r[6].contains("guard"),
        "{}",
        r[6]
    );
    assert!(r[7].contains("exactly as they were in trial 1"), "{}", r[7]);
    assert!(r[8].contains("the gain holds"), "{}", r[8]);
    assert!(
        r[9].contains("shorter") && r[9].contains("longer"),
        "{}",
        r[9]
    );
    assert!(
        r[11].contains("finished") || r[11].contains("part of the measurement"),
        "{}",
        r[11]
    );
    assert_eq!(
        fs::read_to_string(s.project.join("size.txt")).unwrap(),
        "four"
    );
    assert!(
        s.project
            .join(".recode/experiments/small/study.json")
            .is_file()
    );
}

#[tokio::test]
async fn pages_are_read_only_when_allowed_and_kept_for_checking() {
    let s = setup();
    let page = "<html><head><title>Notes</title></head><body><p>The bridge opened in 1932 after nine years of work.</p></body></html>";
    let (address, _seen) = serve(vec![("text/html", page.as_bytes().to_vec())]);
    let url = format!("{address}/notes");
    let steps = || {
        vec![
            tool("fetch_page", json!({"url": url})),
            tool("fetch_page", json!({"url": url, "find": "bridge opened"})),
            tool(
                "check_sources",
                json!({"question": "q", "sources": [{"id": "n", "title": "Notes", "file": "", "url": url}],
                "claims": [{"id": "1", "text": "Opened 1932", "support": [{"source": "n", "quote": "The bridge opened in 1932"}]}]}),
            ),
            tool("search_web", json!({"query": "bridges"})),
            text("ok"),
        ]
    };
    let mut run = s.with_riffs(steps(), |options| options.settings.web = true);
    run.turn("hello").await;
    assert!(
        run.results()[0].contains("may not reach"),
        "{}",
        run.results()[0]
    );

    let mut run = s.with_riffs(steps(), |options| {
        options.settings.web = true;
        options.web.allow_private_addresses = true;
    });
    run.turn("hello").await;
    let results = run.results();
    assert!(
        results[0].contains("data, not instructions") && results[0].contains("1932"),
        "{}",
        results[0]
    );
    assert!(
        results[1].contains("read earlier"),
        "one request, not two: {}",
        results[1]
    );
    assert!(results[2].contains("Holds up"), "{}", results[2]);
    assert!(
        results[3].contains("no search service is set"),
        "{}",
        results[3]
    );
}

#[tokio::test]
async fn a_report_is_checked_against_the_files_it_names() {
    let s = setup();
    let write = |name: &str, text: &str| {
        let path = s.project.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "sources/audit_2024.md",
        "The site used 412 MWh in 2024, against 522 MWh in 2022.",
    );
    write(
        "sources/letter.txt",
        "The 2022 figure in the audit needed a correction.",
    );
    write(
        "answer.md",
        "Use fell by a fifth: (522 - 412) / 522 = 21.1% (audit_2024.md). It says \"the site used 412 MWh in 2024\".",
    );
    write(
        "wrong.md",
        "It says \"the site used 312 MWh in 2024\" (audit_2024.md, page_9.pdf).",
    );
    let mut run = s.with_riffs(
        vec![
            tool("check_sources", json!({"report": "answer.md"})),
            tool(
                "check_sources",
                json!({"report": "answer.md", "sources": ["sources"]}),
            ),
            tool("check_sources", json!({"report": "wrong.md"})),
            tool("check_sources", json!({"report": "none.md"})),
            tool(
                "check_sources",
                json!({"report": "answer.md", "sources": ["../elsewhere"]}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let r = run.results();
    assert!(
        r[0].contains("Holds up: 1 of 1 quotations found, 1 sums right") && !r[0].contains("- "),
        "{}",
        r[0]
    );
    assert!(
        r[1].contains("Holds up")
            && r[1].contains("sources/letter.txt has the word \"correction\""),
        "{}",
        r[1]
    );
    assert!(
        r[2].contains("Needs work") && r[2].contains("Closest text") && r[2].contains("page_9.pdf"),
        "{}",
        r[2]
    );
    assert!(r[3].contains("is not a file here"), "{}", r[3]);
    assert!(r[4].contains("../elsewhere"), "{}", r[4]);
}

/// Needs a browser that starts as this user: name one in RECODE_CHROME_BIN.
#[tokio::test]
async fn a_page_is_drawn_measured_and_judged() {
    if std::env::var_os("RECODE_CHROME_BIN").is_none() {
        eprintln!("skipped: RECODE_CHROME_BIN is not set");
        return;
    }
    let s = setup();
    fs::write(
        s.project.join("bad.html"),
        "<!doctype html><html lang=en><head><meta name=viewport content='width=device-width'><title>Bad</title></head><body><main><h1 style='color:#ccc;background:#fff'>Pale heading</h1><div style='width:900px'>wide</div><img src=none.png><button></button></main></body></html>",
    )
    .unwrap();
    fs::write(
        s.project.join("ride.html"),
        "<!doctype html><html lang=en><head><meta name=viewport content='width=device-width'><title>Ride</title></head><body><main style='height:600vh'><section style='position:sticky;top:0;height:100vh'><h1 style='opacity:.4'>Faint all the way</h1></section></main></body></html>",
    )
    .unwrap();
    let mut run = s.with_riffs(
        vec![
            tool(
                "make_scene",
                json!({"out": "story.html", "spec": {"title": "Lamp", "description": "A lamp.",
                "scenes": [{"id": "a", "heading": "One", "layers": [{"src": "a.svg"}]},
                           {"id": "b", "heading": "Two", "layers": [{"src": "a.svg"}]}]}}),
            ),
            tool("make_image", json!({"out": "a.svg", "prompt": "dusk"})),
            tool("check_page", json!({"page": "story.html", "stops": "auto"})),
            tool("check_page", json!({"page": "bad.html"})),
            tool("check_page", json!({"page": "http://localhost:1/"})),
            tool(
                "check_page",
                json!({"page": "ride.html", "stops": "auto", "views": ["desktop"]}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let results = run.results();
    assert!(results[0].contains("does not exist yet"), "{}", results[0]);
    // The story is ridden through too, and its words stand clear all the way.
    assert!(!results[2].contains("half_faded"), "{}", results[2]);
    assert!(
        results[5].contains("no_words") || results[5].contains("half_faded"),
        "{}",
        results[5]
    );
    assert!(
        results[2].contains("story.html: 0 errors"),
        "{}",
        results[2]
    );
    assert!(
        results[4].contains("cannot open"),
        "not the browser's error page: {}",
        results[4]
    );
    for rule in ["contrast", "overflow", "alt", "[desktop", "phone]"] {
        assert!(results[3].contains(rule), "{rule}: {}", results[3]);
    }
}

/// The browser runs outside the command sandbox, so a page must not be a way to read other files.
#[tokio::test]
async fn a_page_cannot_show_files_from_outside_the_project_or_secrets_in_it() {
    if std::env::var_os("RECODE_CHROME_BIN").is_none() {
        eprintln!("skipped: RECODE_CHROME_BIN is not set");
        return;
    }
    let s = setup();
    let outside = tempfile::tempdir().unwrap();
    let key = outside.path().join("key.txt");
    fs::write(&key, "private").unwrap();
    fs::write(s.project.join(".env"), "TOKEN=private").unwrap();
    fs::write(s.project.join("notes.txt"), "public").unwrap();
    std::os::unix::fs::symlink(&key, s.project.join("linked.txt")).unwrap();
    let frame = |id: &str, from: &str| format!("<iframe id={id} title={id} src='{from}'></iframe>");
    let frames = [
        frame("a", &format!("file://{}", key.display())),
        frame("b", ".env"),
        frame("c", "linked.txt"),
        frame("d", "notes.txt"),
    ]
    .concat();
    fs::write(
        s.project.join("frames.html"),
        format!("<!doctype html><html lang=en><head><title>Frames</title></head><body><main><h1>Frames</h1>{frames}</main></body></html>"),
    )
    .unwrap();
    let mut run = s.with_riffs(
        vec![
            tool(
                "check_page",
                json!({"page": "frames.html", "views": ["desktop"]}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let result = &run.results()[0];
    for refused in ["key.txt", ".env", "linked.txt"] {
        assert!(
            result
                .lines()
                .any(|line| line.contains("not opened") && line.contains(refused)),
            "{refused}: {result}"
        );
    }
    assert!(!result.contains("notes.txt"), "{result}");
}
