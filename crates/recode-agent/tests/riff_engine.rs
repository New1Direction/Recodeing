//! Built-in riffs: what they add to a request, how their parts are loaded, and that none of it
//! goes around the gate.

#[path = "riffs/common.rs"]
mod common;

use common::*;
use recode_core::config::{GateMode, GateSettings};
use serde_json::json;
use std::fs;

#[tokio::test]
async fn off_leaves_every_request_as_it_was() {
    let s = setup();
    let prompt = "Build a landing page with a bar chart";
    let mut plain = s.agent(vec![text("ok")]);
    plain.agent.enable_riff_commands(s.dirs.clone(), Vec::new());
    plain.agent.turn(prompt, |_| {}).await.unwrap();
    let mut off = s.with_riffs(vec![text("ok")], |options| options.settings.builtin = false);
    off.agent.turn(prompt, |_| {}).await.unwrap();
    let (a, b) = (plain.first_request(), off.first_request());
    assert_eq!(
        serde_json::to_value(&a.tools).unwrap(),
        serde_json::to_value(&b.tools).unwrap()
    );
    assert_eq!(a.system, b.system);
    assert_eq!(a.messages.len(), b.messages.len());
    assert_eq!(a.max_output_tokens, b.max_output_tokens);
}

#[tokio::test]
async fn unused_riffs_cost_two_short_tools_and_nothing_else() {
    let s = setup();
    let prompt = "Fix the failing test in parser.rs";
    let mut off = s.with_riffs(vec![text("ok")], |options| options.settings.builtin = false);
    off.agent.turn(prompt, |_| {}).await.unwrap();
    let mut on = s.with_riffs(vec![text("ok")], |_| {});
    on.agent.turn(prompt, |_| {}).await.unwrap();
    let (off, on) = (off.first_request(), on.first_request());
    let extra: Vec<_> = on
        .tools
        .iter()
        .filter(|tool| !off.tools.iter().any(|old| old.name == tool.name))
        .collect();
    let names: Vec<&str> = extra.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["load_riff", "use_riff_tool"]);
    let bytes: usize = extra
        .iter()
        .map(|tool| serde_json::to_string(tool).unwrap().len())
        .sum();
    assert!(bytes < 1_500, "{bytes} bytes for riffs nobody uses");
    assert_eq!(on.messages.len(), off.messages.len());
    assert_eq!(on.system, off.system);
    assert_eq!(on.max_output_tokens, off.max_output_tokens);
}

#[tokio::test]
async fn a_fitting_request_gets_one_line_and_the_tools_never_change() {
    let s = setup();
    let mut run = s.with_riffs(
        vec![
            call(
                "load_riff",
                json!({"name": "visualize", "sections": ["charts"]}),
            ),
            text("ok"),
            text("ok"),
        ],
        |_| {},
    );
    let notices = run
        .turn("Make a bar chart of latency from results.csv")
        .await;
    assert!(
        notices.iter().any(|n| n.contains("visualize")),
        "{notices:?}"
    );
    run.turn("Make another bar chart from results.csv").await;
    let requests = run.provider.requests();
    let hint = all_text(&requests[0]);
    assert!(
        hint.contains("load_riff") && hint.contains("charts"),
        "{hint}"
    );
    let tools = |at: usize| serde_json::to_value(&requests[at].tools).unwrap();
    assert_eq!(tools(0), tools(1));
    assert_eq!(tools(0), tools(2));
    // The riff is in the conversation by the second turn, so it is not pointed out again.
    let last = all_text(&requests[2]);
    assert_eq!(last.matches("This request fits a riff").count(), 1);
    // More room for replies once a riff is in use, and not before.
    assert_eq!(requests[0].max_output_tokens, 8192);
    assert!(requests[1].max_output_tokens > 8192);
}

#[tokio::test]
async fn parts_load_once_and_bring_their_tools_with_them() {
    let s = setup();
    let mut run = s.with_riffs(
        vec![
            call(
                "load_riff",
                json!({"name": "visualize", "sections": ["charts"]}),
            ),
            call(
                "load_riff",
                json!({"name": "visualize", "sections": ["charts", "diagrams"]}),
            ),
            call("load_riff", json!({"name": "design/type"})),
            call("load_riff", json!({"name": "design", "sections": ["nope"]})),
            call("load_riff", json!({"name": "nope"})),
            call("load_riff", json!({})),
            call("load_riff", json!({"name": "cinematic"})),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let results = run.results();
    // The notes for this model bring in the scene tool's section, not the guide for larger ones.
    assert!(results[6].contains("<riff part=\"cinematic/scene-tool\" id="));
    assert!(results[6].contains("<tool name=\"make_scene\">"));
    assert!(results[6].contains("<riff part=\"cinematic/models\" id="));
    assert!(!results[6].contains("cinematic/by-hand"), "{}", results[6]);
    assert!(!results[6].contains("{{"), "{}", results[6]);
    assert!(results[0].contains("<riff part=\"visualize\" id="));
    assert!(results[0].contains("<tool name=\"make_chart\">"));
    assert!(!results[0].contains("{{tool:"), "{}", results[0]);
    assert!(
        !results[0].contains("make_diagram\">"),
        "a part nobody asked for"
    );
    assert!(results[1].contains("<riff part=\"visualize/charts\">Already in this conversation"));
    assert!(results[1].contains("<tool name=\"make_diagram\">"));
    assert!(
        !results[1].contains("<tool name=\"make_chart\">"),
        "described twice"
    );
    assert!(results[2].contains("part=\"design/type\""));
    assert!(
        results[3].contains("Not found: design/nope"),
        "{}",
        results[3]
    );
    assert!(results[4].contains("no riff is called `nope`"));
    assert!(
        results[5].contains("- cinematic (built-in)"),
        "{}",
        results[5]
    );
}

#[tokio::test]
async fn a_riff_can_be_run_by_name_and_a_project_one_only_by_the_person() {
    let s = setup();
    s.riff(".recode/riffs", "house", "House rules: $ARGUMENTS");
    s.riff(".recode/riffs", "design", "The project's own design rules.");
    let mut run = s.with_riffs(
        vec![
            text("ok"),
            text("ok"),
            call("load_riff", json!({"name": "house"})),
            text("ok"),
        ],
        |_| {},
    );
    let notices = run
        .turn("/research which report is right, with a cited brief")
        .await;
    assert!(
        notices
            .iter()
            .any(|n| n.contains("built-in riff `research`")),
        "{notices:?}"
    );
    let first = all_text(&run.provider.requests()[0]);
    assert!(first.contains("part=\"research\"") && first.contains("part=\"research/report\""));
    assert!(first.contains("cannot grant permissions"));
    let notices = run.turn("/design a page").await;
    assert!(
        notices
            .iter()
            .any(|n| n.contains(".recode/riffs/design/SKILL.md")),
        "{notices:?}"
    );
    let second = all_text(&run.provider.requests()[1]);
    assert!(second.contains("The project's own design rules."));
    // The model asks for a riff that came with the project: not without the person.
    run.turn("hello").await;
    assert!(run.results()[0].contains("no riff is called `house`"));
}

const STUDY: &str = "Tune the parameters in solver.py to maximize the score";

#[tokio::test]
async fn a_riff_only_the_person_may_start_is_told_to_them_and_not_to_the_model() {
    let s = setup();
    let mut off = s.with_riffs(vec![text("ok")], |options| options.settings.suggest = false);
    off.turn(STUDY).await;
    let mut run = s.with_riffs(
        vec![
            call("load_riff", json!({"name": "autoresearch"})),
            call("load_riff", json!({"name": "research/conflicts"})),
            call("load_riff", json!({})),
            text("ok"),
            text("ok"),
        ],
        |_| {},
    );
    let notices = run.turn(STUDY).await;
    let hint = "begin the request with /autoresearch";
    assert!(notices.iter().any(|n| n.contains(hint)), "{notices:?}");
    // The hint costs nothing: the request is the one that is sent without suggestions.
    let (plain, first) = (off.first_request(), run.first_request());
    assert_eq!(all_text(&plain), all_text(&first));
    let tools = serde_json::to_string(&first.tools).unwrap();
    assert!(!tools.contains("research"), "{tools}");
    // Once is enough.
    let notices = run.turn("Tune the parameters again, maximize it").await;
    assert!(!notices.iter().any(|n| n.contains(hint)), "{notices:?}");
    let results = run.results();
    assert!(results[0].contains("only when the person types /autoresearch"));
    assert!(results[1].contains("only when the person types /research"));
    assert!(results[2].contains("- design") && !results[2].contains("research"));
}

#[tokio::test]
async fn a_riff_the_person_started_can_go_on_even_after_a_compaction() {
    let s = setup();
    let mut run = s.with_riffs(
        vec![
            text("ok"),
            text("A summary of the work so far."),
            call("load_riff", json!({"name": "autoresearch/measuring"})),
            call("load_riff", json!({"name": "research"})),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("/autoresearch make solver.py score higher").await;
    let cancel = recode_core::CancellationToken::new();
    run.agent.handoff(None, &cancel).await.unwrap();
    let notices = run.turn(STUDY).await;
    assert!(!notices.iter().any(|n| n.contains("fits")), "{notices:?}");
    let results = run.results();
    assert!(results[0].contains("<riff part=\"autoresearch/measuring\" id="));
    // Starting one does not open the other.
    assert!(results[1].contains("only when the person types /research"));
}

#[tokio::test]
async fn riff_tools_answer_to_the_gate_under_their_own_names() {
    let s = setup();
    let chart = json!({"out": "a.svg", "spec": {"kind": "bar", "title": "T",
        "categories": ["x", "y"], "series": [{"name": "s", "values": [1, 2]}]}});
    let steps = || {
        vec![
            tool("make_chart", chart.clone()),
            tool(
                "check_sources",
                json!({"question": "q", "sources": [{"id": "a", "title": "A", "file": "a.md"}],
                "claims": [{"id": "1", "text": "t", "support": [{"source": "a", "quote": "the exact words"}]}]}),
            ),
            text("ok"),
        ]
    };
    fs::write(s.project.join("a.md"), "These are the exact words.").unwrap();
    let mut run = s.with_riffs(steps(), |_| {});
    run.agent.set_gate_mode(GateMode::Ask).unwrap();
    run.turn("hello").await;
    let results = run.results();
    assert!(!s.project.join("a.svg").exists(), "{}", results[0]);
    assert!(
        results[0].contains("make_chart") || results[0].contains("approval"),
        "{}",
        results[0]
    );
    // Reading needs no approval, as with read_file.
    assert!(results[1].contains("Holds up"), "{}", results[1]);

    let mut run = s.with_riffs(steps(), |_| {});
    run.agent.set_gate_mode(GateMode::Workspace).unwrap();
    run.turn("hello").await;
    assert!(s.project.join("a.svg").exists(), "{}", run.results()[0]);
}

#[tokio::test]
async fn made_files_stay_in_the_project_and_do_not_replace_what_was_not_read() {
    let s = setup();
    fs::write(s.project.join("mine.svg"), "precious").unwrap();
    fs::write(s.project.join(".env"), "KEY=abc123secret\n").unwrap();
    let chart = |out: &str| {
        tool(
            "make_chart",
            json!({"out": out, "spec": {"kind": "bar", "title": "T",
                "categories": ["x"], "series": [{"name": "s", "values": [1]}]}}),
        )
    };
    let mut run = s.with_riffs(
        vec![
            chart("../out.svg"),
            chart("mine.svg"),
            chart("new.svg"),
            tool(
                "make_chart",
                json!({"out": "new.svg", "set": {"/title": "Changed"}}),
            ),
            tool(
                "make_chart",
                json!({"out": "other.svg", "set": {"/title": "Changed"}}),
            ),
            chart("new.png"),
            tool(
                "make_chart",
                json!({"out": "env.svg", "spec": {"kind": "bar", "title": "T",
                "data": {"csv": ".env", "x": "KEY", "y": ["v"]}}}),
            ),
            tool("no_such_tool", json!({})),
            tool("fetch_page", json!({"url": "http://127.0.0.1:1/"})),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("hello").await;
    let results = run.results();
    assert!(
        !s.project.parent().unwrap().join("out.svg").exists(),
        "{}",
        results[0]
    );
    assert_eq!(
        fs::read_to_string(s.project.join("mine.svg")).unwrap(),
        "precious"
    );
    assert!(results[1].contains("Read"), "{}", results[1]);
    let made = fs::read_to_string(s.project.join("new.svg")).unwrap();
    assert!(made.contains("Changed"), "{}", results[3]);
    assert!(
        results[4].contains("send the whole `spec`"),
        "{}",
        results[4]
    );
    assert!(
        results[5].contains("must end in .svg or .html"),
        "{}",
        results[5]
    );
    assert!(!results[6].contains("abc123secret"), "{}", results[6]);
    assert!(!s.project.join("env.svg").exists(), "{}", results[6]);
    assert!(results[7].contains("no riff tool is called"));
    assert!(
        results[8].contains("riffs.web"),
        "off until the person turns it on"
    );
}

#[tokio::test]
async fn the_trace_says_what_happened_and_holds_no_text() {
    let s = setup();
    fs::write(s.project.join("results.csv"), "k,v\nalpha,3\nbeta,5\n").unwrap();
    let mut run = s.with_riffs(
        vec![
            call(
                "load_riff",
                json!({"name": "visualize", "sections": ["charts"]}),
            ),
            tool(
                "make_chart",
                json!({"out": "a.svg", "spec": {"kind": "bar", "title": "Zebra title",
                "data": {"csv": "results.csv", "x": "k", "y": ["v"]}}}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    run.turn("Make a bar chart from results.csv about zebras")
        .await;
    let lines = s.trace();
    let events: Vec<&str> = lines.iter().map(|l| l["event"].as_str().unwrap()).collect();
    assert_eq!(
        events,
        ["matched", "loaded", "loaded", "loaded", "tool"],
        "{lines:?}"
    );
    assert_eq!(lines[0]["riff"], "visualize");
    assert!(lines[1]["bytes"].as_u64().unwrap() > 500);
    assert_eq!(lines[4]["tool"], "make_chart");
    assert_eq!(lines[4]["ok"], true);
    assert_eq!(lines[4]["marks"], 2);
    let whole = serde_json::to_string(&lines).unwrap().to_lowercase();
    assert!(
        !whole.contains("zebra") && !whole.contains("alpha"),
        "{whole}"
    );
}

#[tokio::test]
async fn a_rule_about_a_riff_tool_works_by_its_own_name() {
    let s = setup();
    let mut run = s.with_riffs(
        vec![
            tool("make_image", json!({"out": "a", "prompt": "dusk"})),
            tool(
                "make_chart",
                json!({"out": "a.svg", "spec": {"kind": "bar", "title": "T",
                "categories": ["x"], "series": [{"name": "s", "values": [1]}]}}),
            ),
            text("ok"),
        ],
        |_| {},
    );
    let settings: GateSettings = serde_json::from_value(json!({
        "mode": "free",
        "rules": [{"action": "reject", "tool": "make_image", "message": "no pictures here"}],
    }))
    .unwrap();
    run.agent.set_gate_settings(settings).unwrap();
    run.turn("hello").await;
    let results = run.results();
    assert!(results[0].contains("no pictures here"), "{}", results[0]);
    assert!(s.project.join("a.svg").is_file(), "{}", results[1]);
}
