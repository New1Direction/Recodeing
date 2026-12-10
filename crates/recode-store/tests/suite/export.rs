//! Export and import: `recode-take@v2` round trips exactly; Markdown is readable.

use crate::common::*;
use recode_core::{
    Block, Channel, Coded, Gain, ImageSource, Message, MessageKind, Origin, Part, RunId,
    StopReason, TakeId, Usage,
};
use recode_store::{
    EXPORT_FORMAT, Hold, ImportMode, IndexText, ModelCallDone, ModelCallStart, NewTake, RunOutcome,
    Share, Store, StoreError, TakeExport, TakeKind, TakeState,
};
use serde_json::{Value, json};

/// A take that uses everything an export has to carry: a parent, tags, pin, hold, share level,
/// every kind of block, a raw provider reply, custom and absent index text, two bounce points,
/// totals with both known and unknown parts, and helper spend known and unknown.
fn rich_take(store: &Store) -> TakeId {
    let parent = store
        .create_take(&plain_take().with_title("Where it started"))
        .unwrap();
    let origin_message = store.append_message(&parent.id, &user("go")).unwrap();

    let take = store
        .create_take(
            &NewTake::new("/w/app/src", "/w/app", Gain::Hot, model())
                .with_title("Fix the `retry` loop | part 2")
                .with_tags(["bug", "net"])
                .child_of(
                    TakeKind::Splice,
                    parent.id.clone(),
                    Some(origin_message.message.id.clone()),
                ),
        )
        .unwrap()
        .id;

    store
        .append_message(
            &take,
            &user("The retry loop never backs off.\n\nCan you fix it?"),
        )
        .unwrap();

    let run = RunId::new();
    store.start_run(&take, &run).unwrap();
    let call = store
        .model_call_sent(
            &run,
            &ModelCallStart {
                channel: Channel::Main,
                model: model(),
                request_hash: "h1".into(),
            },
        )
        .unwrap();
    let mut reply = Message::assistant(vec![
        Block::Thinking {
            text: "PRIVATE-REASONING about the loop".into(),
        },
        Block::text("I'll read the client first."),
        Block::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            input: json!({"path": "src/client.rs", "note": "has `backticks`"}),
        },
        Block::Opaque {
            family: "anthropic".into(),
            raw: json!({"type": "server_tool_use", "id": "s1"}),
        },
    ]);
    reply.origin = Some(Origin {
        family: "anthropic".into(),
        model: "claude-opus-5-5".into(),
        wire: json!([
            {"type": "thinking", "thinking": "", "signature": "c2lnbmVk"},
            {"type": "text", "text": "I'll read the client first."},
            {"type": "tool_use", "id": "c1", "name": "read_file",
             "input": {"path": "src/client.rs", "weights": [0.1, 1e-7, 0.30000000000000004]}}
        ]),
    });
    reply.meta.stop = Some(StopReason::ToolUse);
    store
        .model_call_completed(
            call,
            &ModelCallDone {
                usage: Usage {
                    input: Some(1_200),
                    output: Some(0),
                    cache_read: Some(48_000),
                    ..Usage::default()
                },
                stop: StopReason::ToolUse,
                cost_micro_usd: Some(10_800),
                served_by: None,
            },
            Some(&reply),
        )
        .unwrap();

    let long_output = format!("fn send() {{\n{}}}\n", "    retry();\n".repeat(200));
    store
        .append_message(
            &take,
            &Message::tool_results(vec![
                Block::ToolResult {
                    call_id: "c1".into(),
                    is_error: false,
                    parts: vec![
                        Part::text(long_output),
                        Part::Image {
                            source: ImageSource::Base64 {
                                media_type: "image/png".into(),
                                data: "iVBORw0KGgo=".into(),
                            },
                        },
                    ],
                },
                Block::ToolResult {
                    call_id: "c2".into(),
                    is_error: true,
                    parts: vec![Part::text("permission denied")],
                },
            ]),
        )
        .unwrap();

    store
        .bounce(
            &take,
            &Message::user("Summary: the loop lacks backoff.")
                .with_kind(MessageKind::BounceSummary),
            Some(3),
            Some(180_000),
            Some(9_000),
        )
        .unwrap();

    store
        .append_message_indexed(
            &take,
            &user("my key is sk-live-SECRET").with_kind(MessageKind::PunchIn),
            &IndexText::Custom("my key is [REDACTED]".into()),
        )
        .unwrap();
    store
        .append_message_indexed(
            &take,
            &Message::user_blocks(vec![
                Block::text("see attached"),
                Block::Image {
                    source: ImageSource::Url {
                        url: "https://example.com/trace.png".into(),
                    },
                },
                Block::Document {
                    media_type: "application/pdf".into(),
                    data: "JVBERi0=".into(),
                    name: Some("spec.pdf".into()),
                },
            ]),
            &IndexText::None,
        )
        .unwrap();
    store
        .append_message(&take, &Message::harness("guidance reloaded"))
        .unwrap();
    store
        .bounce(
            &take,
            &Message::user("Summary two.").with_kind(MessageKind::BounceSummary),
            None,
            None,
            None,
        )
        .unwrap();
    // A request on a model with no known price, so the total cost is unknown.
    let call = store
        .model_call_sent(
            &run,
            &ModelCallStart {
                channel: Channel::Main,
                model: model(),
                request_hash: "h2".into(),
            },
        )
        .unwrap();
    store
        .model_call_completed(
            call,
            &ModelCallDone {
                usage: Usage {
                    input: Some(300),
                    ..Usage::default()
                },
                stop: StopReason::EndTurn,
                cost_micro_usd: None,
                served_by: None,
            },
            Some(&assistant("Done: added exponential backoff.")),
        )
        .unwrap();
    store
        .end_run(
            &run,
            &RunOutcome::Finished {
                stop: StopReason::EndTurn,
            },
        )
        .unwrap();

    // Two helper requests, journaled nowhere else: one cost 120, the other is unknown.
    let helper = store.track_spend(&take).unwrap();
    store.settle_claim(helper, Some(120)).unwrap();
    let lost = store.track_spend(&take).unwrap();
    store.settle_claim(lost, None).unwrap();

    store.set_pinned(&take, true).unwrap();
    store.set_share(&take, Share::Studio).unwrap();
    store
        .set_hold(&take, Some(Hold::Time { ms: T0 + 30 * DAY }))
        .unwrap();
    take
}

#[test]
fn an_export_carries_the_whole_take() {
    let store = memory();
    let id = rich_take(&store);
    let take = store.take(&id).unwrap();
    let export = store.export_take(&id).unwrap();

    assert_eq!(export.format, EXPORT_FORMAT);
    assert_eq!(export.format, "recode-take@v2");
    assert!(export.generator.starts_with("recode "));
    assert_eq!(export.take.id, id);
    assert_eq!(export.take.title, take.title);
    assert_eq!(export.take.kind, TakeKind::Splice);
    assert_eq!(export.take.parent, take.parent);
    assert_eq!(export.take.tags, vec!["bug", "net"]);
    assert!(export.take.pinned && !export.take.shelved);
    assert_eq!(export.take.hold, Some(Hold::Time { ms: T0 + 30 * DAY }));
    assert_eq!(export.take.share, Share::Studio);
    assert_eq!(export.take.created_ms, take.created_ms);
    assert_eq!(export.take.updated_ms, take.updated_ms);
    assert_eq!(export.take.totals, take.totals);

    let stored = store.messages(&id).unwrap();
    assert_eq!(export.messages.len(), 9);
    for (exported, stored) in export.messages.iter().zip(&stored) {
        assert_eq!(exported.seq, stored.seq);
        assert_eq!(exported.message, stored.message);
    }
    let index: Vec<&IndexText> = export.messages.iter().map(|m| &m.index).collect();
    assert_eq!(
        index,
        [
            &IndexText::Default,                               // user text
            &IndexText::Default,                               // assistant text
            &IndexText::Default,                               // tool results: no text
            &IndexText::None,                                  // bounce summary
            &IndexText::Custom("my key is [REDACTED]".into()), // redacted by the caller
            &IndexText::None,                                  // kept out by the caller
            &IndexText::Default,                               // harness note
            &IndexText::None,                                  // bounce summary
            &IndexText::Default,                               // assistant text
        ]
    );
    assert_eq!(export.bounces, store.bounces(&id).unwrap());
    assert_eq!(export.bounces.len(), 2);
}

#[test]
fn export_then_import_gives_back_an_identical_take() {
    let source = memory();
    let id = rich_take(&source);
    let exported = source.export_take(&id).unwrap();
    let json = exported.to_json().unwrap();

    // The JSON text reads back to the same document.
    assert_eq!(TakeExport::from_json(&json).unwrap(), exported);

    // Import it into a different, empty database.
    let target = memory();
    let imported = target.import_json(&json, ImportMode::KeepId).unwrap();
    assert_eq!(imported.id, id);

    // Exporting from there gives the same document, to the byte.
    let again = target.export_take(&id).unwrap();
    assert_eq!(again, exported);
    assert_eq!(again.to_json().unwrap(), json);
    assert_eq!(target.export_json(&id).unwrap(), json);

    // And the stores agree on everything a caller can read.
    let mut expected = source.take(&id).unwrap();
    assert_eq!(expected.state, TakeState::Idle);
    assert_eq!(imported, target.take(&id).unwrap());
    expected.state = imported.state;
    assert_eq!(imported, expected);
    assert_eq!(target.messages(&id).unwrap(), source.messages(&id).unwrap());
    assert_eq!(target.context(&id).unwrap(), source.context(&id).unwrap());
    assert_eq!(target.bounces(&id).unwrap(), source.bounces(&id).unwrap());
    let helpers = target.settled_spend(&id).unwrap();
    assert_eq!(helpers, source.settled_spend(&id).unwrap());
    assert_eq!(
        (helpers.known_cost_micro_usd, helpers.unknown_costs),
        (120, 1)
    );

    // The raw provider reply survived two serializations with every digit and key in place.
    let wire = |store: &Store| {
        serde_json::to_string(
            &store.messages(&id).unwrap()[1]
                .message
                .origin
                .as_ref()
                .unwrap()
                .wire,
        )
        .unwrap()
    };
    assert_eq!(wire(&target), wire(&source));
    assert!(wire(&target).contains("0.30000000000000004"));

    // The same things are searchable, and the same things are not.
    for (query, hits) in [
        ("backoff", 1),
        ("retry", 1),
        ("redacted", 1),
        ("SECRET", 0),
        ("attached", 0),
        ("Summary", 0),
        ("guidance", 1),
    ] {
        let found = |store: &Store| {
            store
                .search(&format!("{query} held:any"), 10)
                .unwrap()
                .len()
        };
        assert_eq!(found(&source), hits, "`{query}` in the source");
        assert_eq!(found(&target), hits, "`{query}` after import");
    }

    // The imported take is live: it continues where the original stopped.
    let next = target.append_message(&id, &user("thanks")).unwrap();
    assert_eq!(next.seq, 10);
}

#[test]
fn unknown_totals_stay_unknown_through_an_export() {
    let store = memory();
    let fresh = new_take(&store);
    store.append_message(&fresh.id, &user("hi")).unwrap();
    let json = store.export_json(&fresh.id).unwrap();
    let value: Value = serde_json::from_str(&json).unwrap();

    // Nothing was ever reported, so nothing is written: no zeros standing in for "unknown".
    let totals = &value["take"]["totals"];
    assert_eq!(totals["usage"], json!({}));
    assert!(totals.get("known_cost_micro_usd").is_none(), "{totals}");
    assert_eq!(totals["unpriced_calls"], 0);

    let target = memory();
    let imported = target.import_json(&json, ImportMode::KeepId).unwrap();
    assert_eq!(imported.totals.usage, Usage::default());
    assert_eq!(imported.totals.known_cost_micro_usd, None);
    assert_eq!(imported.totals.cost_micro_usd(), None);

    // A take with a known part and an unknown part keeps both.
    let rich = rich_take(&store);
    let json = store.export_json(&rich).unwrap();
    let value: Value = serde_json::from_str(&json).unwrap();
    let totals = &value["take"]["totals"];
    assert_eq!(
        totals["usage"],
        json!({"input": 1_500, "output": 0, "cache_read": 48_000})
    );
    assert_eq!(totals["known_cost_micro_usd"], 10_800);
    assert_eq!(totals["unpriced_calls"], 1);
    let imported = target.import_json(&json, ImportMode::KeepId).unwrap();
    assert_eq!(imported.totals.cost_micro_usd(), None);
    assert_eq!(imported.totals.known_cost_micro_usd, Some(10_800));
    assert_eq!(imported.totals.usage.output, Some(0));
    assert_eq!(imported.totals.usage.cache_write, None);
}

#[test]
fn the_json_has_the_documented_shape() {
    let store = memory();
    let id = rich_take(&store);
    let value: Value = serde_json::from_str(&store.export_json(&id).unwrap()).unwrap();

    let keys =
        |value: &Value| -> Vec<String> { value.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(
        keys(&value),
        [
            "format",
            "generator",
            "take",
            "messages",
            "bounces",
            "settled_claims"
        ]
    );
    assert_eq!(
        keys(&value["take"]),
        [
            "id",
            "title",
            "cwd",
            "project_root",
            "gain",
            "model",
            "kind",
            "parent",
            "tags",
            "pinned",
            "shelved",
            "hold",
            "share",
            "created_ms",
            "updated_ms",
            "totals"
        ]
    );
    assert_eq!(value["format"], "recode-take@v2");
    assert_eq!(value["take"]["gain"], "hot");
    assert_eq!(value["take"]["model"], "mock/mock-1");
    assert_eq!(value["take"]["kind"], "splice");
    assert_eq!(value["take"]["share"], "studio");
    assert_eq!(value["take"]["hold"]["until"], "time");
    assert!(
        value["take"]["parent"]["take"]
            .as_str()
            .unwrap()
            .starts_with("tk_")
    );
    assert!(
        value["take"]["parent"]["message"]
            .as_str()
            .unwrap()
            .starts_with("msg_")
    );
    // The live state is not part of the record.
    assert!(value["take"].get("state").is_none());

    assert_eq!(keys(&value["messages"][0]), ["seq", "index", "message"]);
    assert_eq!(value["messages"][0]["seq"], 1);
    assert_eq!(value["messages"][0]["index"], "default");
    assert_eq!(value["messages"][0]["message"]["role"], "user");
    assert_eq!(value["messages"][3]["index"], "none");
    assert_eq!(
        value["messages"][4]["index"],
        json!({"custom": "my key is [REDACTED]"})
    );
    assert_eq!(
        value["bounces"],
        json!([
            {"n": 1, "from_seq": 3, "summary_seq": 4,
             "created_ms": value["bounces"][0]["created_ms"],
             "before_tokens": 180_000, "after_tokens": 9_000},
            {"n": 2, "from_seq": 8, "summary_seq": 8,
             "created_ms": value["bounces"][1]["created_ms"]}
        ])
    );
    // What requests journaled nowhere else cost, oldest first; an absent cost is unknown.
    assert_eq!(
        value["settled_claims"],
        json!([
            {"cost_micro_usd": 120, "settled_ms": value["settled_claims"][0]["settled_ms"]},
            {"settled_ms": value["settled_claims"][1]["settled_ms"]}
        ])
    );
    assert!(value["settled_claims"][0]["settled_ms"].is_u64());
}

#[test]
fn a_take_can_be_imported_beside_its_original() {
    let store = memory();
    let id = rich_take(&store);
    let exported = store.export_take(&id).unwrap();

    // The id is taken here.
    let error = store
        .import_take(&exported, ImportMode::KeepId)
        .unwrap_err();
    assert_eq!(error.code(), "take_exists");

    // With a fresh id it sits next to the original, alike in everything else.
    let copy = store.import_take(&exported, ImportMode::NewId).unwrap();
    assert_ne!(copy.id, id);
    let mut copied = store.export_take(&copy.id).unwrap();
    assert_eq!(copied.take.id, copy.id);
    copied.take.id = id.clone();
    assert_eq!(copied, exported);

    // The original was not touched.
    assert_eq!(store.export_take(&id).unwrap(), exported);
    assert_eq!(
        store.messages(&copy.id).unwrap(),
        store.messages(&id).unwrap()
    );
}

#[test]
fn a_running_take_is_imported_idle() {
    let store = memory();
    let take = new_take(&store);
    store.start_run(&take.id, &RunId::new()).unwrap();
    assert_eq!(store.take(&take.id).unwrap().state, TakeState::Running);

    let target = memory();
    let imported = target
        .import_take(&store.export_take(&take.id).unwrap(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(imported.state, TakeState::Idle);
    assert!(target.runs(&take.id).unwrap().is_empty());
    assert!(target.recover().unwrap().is_clean());
    // Nothing stops the imported take from being driven.
    target.start_run(&take.id, &RunId::new()).unwrap();
}

#[test]
fn a_parent_in_another_database_is_kept_as_a_name() {
    let source = memory();
    let id = rich_take(&source);
    let parent = source.take(&id).unwrap().parent.unwrap();

    let target = memory();
    let imported = target
        .import_take(&source.export_take(&id).unwrap(), ImportMode::KeepId)
        .unwrap();
    assert_eq!(imported.parent, Some(parent.clone()));
    assert!(target.find_take(&parent.take).unwrap().is_none());
}

#[test]
fn exports_that_cannot_be_read_back_exactly_are_refused_whole() {
    let source = memory();
    let id = rich_take(&source);
    let good = source.export_take(&id).unwrap();
    let target = memory();

    type Damage = fn(&mut TakeExport);
    let cases: [(&str, Damage); 11] = [
        ("a gap in the sequence", |e| e.messages[2].seq = 9),
        ("messages out of order", |e| e.messages.swap(0, 1)),
        ("a repeated message id", |e| {
            e.messages[1].message.id = e.messages[0].message.id.clone();
        }),
        ("tags not in stored form", |e| {
            e.take.tags = vec!["net".into(), "Bug".into()];
        }),
        ("a title with stray space", |e| {
            e.take.title = Some(" x ".into())
        }),
        ("a bounce past the end", |e| e.bounces[1].summary_seq = 99),
        ("bounces misnumbered", |e| e.bounces[0].n = 5),
        ("a child with no parent", |e| e.take.parent = None),
        ("an empty directory", |e| e.take.cwd = String::new()),
        ("a helper cost too large to store", |e| {
            e.settled_claims[0].cost_micro_usd = Some(u64::MAX);
        }),
        ("a settled time too large to store", |e| {
            e.settled_claims[1].settled_ms = u64::MAX;
        }),
    ];
    for (what, damage) in cases {
        let mut bad = good.clone();
        damage(&mut bad);
        let error = target.import_take(&bad, ImportMode::KeepId).unwrap_err();
        assert_eq!(error.code(), "bad_export", "{what}: {error}");
        assert!(target.find_take(&id).unwrap().is_none(), "{what}");
    }
    // After all those refusals the database is still empty, and the good one goes in.
    assert_eq!(target.count(&Default::default()).unwrap(), 0);
    target.import_take(&good, ImportMode::KeepId).unwrap();
}

#[test]
fn other_formats_and_unknown_fields_are_refused() {
    let source = memory();
    let id = rich_take(&source);
    let json = source.export_json(&id).unwrap();
    let target = memory();

    let edit = |change: fn(&mut Value)| -> String {
        let mut value: Value = serde_json::from_str(&json).unwrap();
        change(&mut value);
        value.to_string()
    };

    // A later format is named, not guessed at.
    let newer = edit(|value| value["format"] = json!("recode-take@v3"));
    let error = target.import_json(&newer, ImportMode::KeepId).unwrap_err();
    assert_eq!(error.code(), "unsupported_export");
    assert!(error.to_string().contains("recode-take@v3"), "{error}");
    assert!(error.to_string().contains("recode-take@v2"), "{error}");
    let mut wrong = source.export_take(&id).unwrap();
    wrong.format = "something-else".into();
    assert_eq!(
        target
            .import_take(&wrong, ImportMode::KeepId)
            .unwrap_err()
            .code(),
        "unsupported_export"
    );

    // A field this build does not know would be dropped on the way through. Refuse instead.
    for unknown in [
        edit(|value| value["extra"] = json!(1)),
        edit(|value| value["take"]["color"] = json!("red")),
        edit(|value| value["messages"][0]["pinned"] = json!(true)),
        edit(|value| value["bounces"][0]["reason"] = json!("manual")),
        edit(|value| value["take"]["totals"]["requests"] = json!(3)),
        edit(|value| value["settled_claims"][0]["owner"] = json!("p1")),
    ] {
        let error = target
            .import_json(&unknown, ImportMode::KeepId)
            .unwrap_err();
        assert_eq!(error.code(), "bad_export", "{error}");
    }

    for broken in ["", "[]", "{}", "{\"format\": 1}", "not json at all"] {
        let error = target.import_json(broken, ImportMode::KeepId).unwrap_err();
        assert_eq!(error.code(), "bad_export", "{broken:?}: {error}");
    }
    assert!(target.find_take(&id).unwrap().is_none());
    assert!(matches!(
        source.export_take(&TakeId::new()),
        Err(StoreError::NoSuchTake(_))
    ));
}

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

#[test]
fn a_v1_export_still_imports_and_counts_no_helper_spend() {
    let source = memory();
    let id = rich_take(&source);
    let mut value: Value = serde_json::from_str(&source.export_json(&id).unwrap()).unwrap();
    value["format"] = json!("recode-take@v1");
    let with_claims = value.to_string();
    value.as_object_mut().unwrap().remove("settled_claims");
    let v1 = value.to_string();
    let target = memory();

    // A v1 file never held what helpers cost, so it brings none of it.
    target.import_json(&v1, ImportMode::KeepId).unwrap();
    let helpers = target.settled_spend(&id).unwrap();
    assert_eq!(
        (helpers.known_cost_micro_usd, helpers.unknown_costs),
        (0, 0)
    );
    let again: Value = serde_json::from_str(&target.export_json(&id).unwrap()).unwrap();
    assert_eq!(again["format"], "recode-take@v2");
    assert_eq!(again["settled_claims"], json!([]));

    // A v1 file has no `settled_claims`: one that does is not a v1 file.
    let other = memory();
    let error = other
        .import_json(&with_claims, ImportMode::KeepId)
        .unwrap_err();
    assert_eq!(error.code(), "bad_export", "{error}");
    assert!(error.to_string().contains("settled_claims"), "{error}");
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
