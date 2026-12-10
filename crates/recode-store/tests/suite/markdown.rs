//! Markdown export: a readable transcript whose header says unknown rather than zero.

use crate::common::*;
use crate::export::rich_take;
use recode_core::{Channel, RunId, StopReason, TakeId, Usage};
use recode_store::{ModelCallDone, ModelCallStart, Store, TakeKind};

#[test]
fn markdown_is_a_readable_transcript() {
    let clock = TestClock::at(T0);
    let store = Store::open_in_memory().unwrap().with_clock(clock.reader());
    let id = rich_take(&store);
    let markdown = store.export_markdown(&id).unwrap();
    let parent = store.take(&id).unwrap().parent.unwrap();

    // A title and a table of facts.
    assert!(markdown.starts_with("# Fix the `retry` loop | part 2\n\n| | |\n| --- | --- |\n"));
    let row = |name: &str| -> String {
        let prefix = format!("| {name} | ");
        markdown
            .lines()
            .find_map(|line| line.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("no `{name}` row in:\n{markdown}"))
            .trim_end_matches(" |")
            .to_string()
    };
    assert_eq!(row("Take"), format!("`{id}`"));
    assert_eq!(row("Created"), "2026-11-10T12:00:00Z");
    assert_eq!(row("Directory"), "`/w/app/src`");
    assert_eq!(row("Project"), "`/w/app`");
    assert_eq!(row("Gain"), "hot");
    assert_eq!(row("Model"), "`mock/mock-1`");
    assert_eq!(
        row("Kind"),
        format!(
            "splice of `{}`, from message `{}`",
            parent.take,
            parent.message.unwrap()
        )
    );
    assert_eq!(row("Tags"), "bug, net");
    assert_eq!(row("Messages"), "9");
    assert_eq!(row("Tokens"), "input 1,500, output 0, cache read 48,000");
    // Part of the cost is known and part is not: say so, never a bare total. The helper
    // requests count too: 120 known, one unknown.
    assert_eq!(
        row("Cost"),
        "unknown: at least $0.01092, and 2 requests with no known cost"
    );

    // Each message under its own heading, in order, with who spoke and when.
    let headings: Vec<&str> = markdown
        .lines()
        .filter(|line| line.starts_with("## "))
        .collect();
    assert_eq!(
        headings,
        [
            "## 1. You · 2026-11-10T12:00:00Z",
            "## 2. Assistant (claude-opus-5-5) · 2026-11-10T12:00:00Z",
            "## 3. Tool results · 2026-11-10T12:00:00Z",
            "## 4. Bounce summary · 2026-11-10T12:00:00Z",
            "## 5. You (punch-in) · 2026-11-10T12:00:00Z",
            "## 6. You · 2026-11-10T12:00:00Z",
            "## 7. Harness · 2026-11-10T12:00:00Z",
            "## 8. Bounce summary · 2026-11-10T12:00:00Z",
            "## 9. Assistant · 2026-11-10T12:00:00Z",
        ]
    );

    // Text is kept as written.
    assert!(markdown.contains("The retry loop never backs off.\n\nCan you fix it?\n"));
    assert!(markdown.contains("\nI'll read the client first.\n"));
    assert!(
        markdown.contains("\nmy key is sk-live-SECRET\n"),
        "the transcript is the stored text"
    );

    // A tool call is one line: its name, its id, and its input, shortened.
    assert!(
        markdown.contains(
            "\n- **Tool call** `read_file` (`c1`): \
             `` {\"path\":\"src/client.rs\",\"note\":\"has `backticks`\"} ``\n"
        ),
        "{markdown}"
    );
    // A tool result is one line: ok or error, how much came back, and how it starts.
    let result = markdown
        .lines()
        .find(|line| line.starts_with("- **Tool result** for `c1`"))
        .unwrap();
    assert!(
        result.starts_with("- **Tool result** for `c1`: ok, 2,614 characters, 1 image: `fn send() { retry(); retry();"),
        "{result}"
    );
    assert!(result.ends_with("…`"), "{result}");
    assert!(result.chars().count() < 220, "{result}");
    assert!(
        markdown
            .contains("\n- **Tool result** for `c2`: error, 17 characters: `permission denied`\n")
    );

    // Reasoning is not shown, only noted. Attachments and provider blocks are named.
    assert!(!markdown.contains("PRIVATE-REASONING"));
    assert!(markdown.contains("\n*Reasoning not shown.*\n"));
    assert!(markdown.contains("\n*[anthropic block not shown]*\n"));
    assert!(markdown.contains("\n*[image: https://example.com/trace.png]*\n"));
    assert!(markdown.contains("\n*[document: spec.pdf (application/pdf)]*\n"));
    assert!(!markdown.contains("iVBORw0KGgo="), "no attachment bytes");
    assert!(!markdown.contains("JVBERi0="));
    assert!(!markdown.contains("c2lnbmVk"), "nothing from the raw reply");

    // Bounce points are marked where they happened.
    assert!(markdown.contains(
        "> Bounce 1: from here the model was sent this summary, then messages 3 onward instead of the earlier conversation.\n"
    ));
    assert!(markdown.contains(
        "> Bounce 2: from here the model was sent this summary instead of the earlier conversation.\n"
    ));
    assert!(markdown.contains("\nSummary two.\n"));
    assert!(markdown.ends_with("\nDone: added exponential backoff.\n"));
}

#[test]
fn markdown_says_unknown_rather_than_zero() {
    let store = memory();
    let take = new_take(&store);
    store.append_message(&take.id, &user("hi")).unwrap();
    let markdown = store.export_markdown(&take.id).unwrap();
    assert!(markdown.starts_with("# Untitled take\n"));
    assert!(markdown.contains("| Tokens | unknown |"));
    assert!(markdown.contains("| Cost | unknown |"));
    assert!(!markdown.contains("| Kind |"));
    assert!(!markdown.contains("| Tags |"));
    assert!(!markdown.contains("$0"));

    // A take whose every request had a known price shows a total.
    let run = RunId::new();
    store.start_run(&take.id, &run).unwrap();
    let call = store
        .model_call_sent(
            &run,
            &ModelCallStart {
                channel: Channel::Main,
                model: model(),
                request_hash: "h".into(),
            },
        )
        .unwrap();
    store
        .model_call_completed(
            call,
            &ModelCallDone {
                usage: Usage {
                    input: Some(2_000_000),
                    output: Some(1),
                    ..Usage::default()
                },
                stop: StopReason::EndTurn,
                cost_micro_usd: Some(8_000_020),
                served_by: None,
            },
            None,
        )
        .unwrap();
    let markdown = store.export_markdown(&take.id).unwrap();
    assert!(
        markdown.contains("| Tokens | input 2,000,000, output 1 |"),
        "{markdown}"
    );
    assert!(markdown.contains("| Cost | $8.00002 |"), "{markdown}");
}

/// Journal one finished request of `take` that used `usage` and cost `cost`.
fn journal(store: &Store, take: &TakeId, usage: Usage, cost: Option<u64>) {
    let run = RunId::new();
    store.start_run(take, &run).unwrap();
    let call = store
        .model_call_sent(
            &run,
            &ModelCallStart {
                channel: Channel::Main,
                model: model(),
                request_hash: "h".into(),
            },
        )
        .unwrap();
    let done = ModelCallDone {
        usage,
        stop: StopReason::EndTurn,
        cost_micro_usd: cost,
        served_by: None,
    };
    store.model_call_completed(call, &done, None).unwrap();
}

#[test]
fn markdown_counts_what_helpers_and_the_oracle_spent_in_the_cost() {
    let store = memory();
    let take = new_take(&store).id;
    store.append_message(&take, &user("hi")).unwrap();
    let tokens = |input, output| Usage {
        input: Some(input),
        output: Some(output),
        ..Usage::default()
    };
    journal(&store, &take, tokens(100, 2), Some(1_000));
    // The dashboard's Oracle asks in an overdub take of the conversation.
    let oracle = store
        .create_take(&plain_take().child_of(TakeKind::Overdub, take.clone(), None))
        .unwrap()
        .id;
    journal(&store, &oracle, tokens(10, 5), Some(30));
    // A helper request, journaled nowhere else, keeps only its cost.
    let helper = store.track_spend(&take).unwrap();
    store.settle_claim(helper, Some(50)).unwrap();

    let markdown = store.export_markdown(&take).unwrap();
    assert!(
        markdown.contains("| Tokens | input 110, output 7 |"),
        "{markdown}"
    );
    assert!(markdown.contains("| Cost | $0.00108 |"), "{markdown}");
}
