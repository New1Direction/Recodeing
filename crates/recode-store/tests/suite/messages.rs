//! Messages: append-only history, sequence numbers under concurrent writers, bounce points.

use crate::common::*;
use recode_core::{
    Block, Coded, Gain, ImageSource, Message, MessageId, MessageKind, Origin, Part, StopReason,
    TakeId, Usage,
};
use recode_store::{BouncePoint, Hold, NewTake, Store, StoreError, TakeKind};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Barrier;

#[test]
fn the_newest_answer_is_told_by_the_message_that_began_its_turn() {
    let (store, _clock) = memory_at();
    let take = new_take(&store);
    let answered = || {
        let found = store.last_answered(&take.id).unwrap();
        found.map(|one| one.message.text())
    };
    let add = |message: Message| store.append_message(&take.id, &message).unwrap();
    assert_eq!(answered(), None);
    add(user("fix it"));
    assert_eq!(answered(), None, "there is no answer yet");
    add(assistant("I look"));
    add(user("in tests too").with_kind(MessageKind::PunchIn));
    add(user("a result").with_kind(MessageKind::ToolResults));
    add(assistant("fixed"));
    assert_eq!(answered().as_deref(), Some("fix it"), "it came mid-turn");
    // The next turn begins by itself, and has said nothing yet.
    add(user("and now?").with_kind(MessageKind::LineUp));
    assert_eq!(answered().as_deref(), Some("fix it"));
    add(assistant("nothing"));
    assert_eq!(answered().as_deref(), Some("and now?"));
}

#[test]
fn messages_get_consecutive_sequence_numbers_from_one() {
    let (store, clock) = memory_at();
    let take = new_take(&store);

    clock.advance(SECOND);
    let first = store.append_message(&take.id, &user("one")).unwrap();
    clock.advance(SECOND);
    let second = store.append_message(&take.id, &assistant("two")).unwrap();
    clock.advance(SECOND);
    let third = store.append_message(&take.id, &user("three")).unwrap();
    assert_eq!(
        [first.seq, second.seq, third.seq],
        [1, 2, 3],
        "sequence numbers start at 1 and have no gaps"
    );

    let all = store.messages(&take.id).unwrap();
    assert_eq!(all, vec![first.clone(), second.clone(), third.clone()]);
    assert_eq!(store.last_message(&take.id).unwrap(), Some(third.clone()));
    assert_eq!(store.message(&take.id, &second.message.id).unwrap(), second);

    let stored = store.take(&take.id).unwrap();
    assert_eq!(stored.message_count, 3);
    assert_eq!(stored.updated_ms, clock.now());
    assert!(stored.updated_ms > stored.created_ms);

    // Another take has its own numbering.
    let other = new_take(&store);
    assert_eq!(store.append_message(&other.id, &user("x")).unwrap().seq, 1);
    assert_eq!(store.last_message(&new_take(&store).id).unwrap(), None);
}

#[test]
fn a_conversation_says_how_it_began_however_long_it_is() {
    let store = memory();
    let take = new_take(&store);
    assert_eq!(store.first_message(&take.id).unwrap(), None);
    let note = user("Rules of the project").with_kind(MessageKind::Harness);
    store.append_message(&take.id, &note).unwrap();
    assert_eq!(store.first_message(&take.id).unwrap(), None, "a note");
    let first = store.append_message(&take.id, &user("Fix it")).unwrap();
    for at in 0..40 {
        let step = assistant(&format!("step {at}"));
        store.append_message(&take.id, &step).unwrap();
    }
    store.append_message(&take.id, &user("thanks")).unwrap();
    assert_eq!(store.first_message(&take.id).unwrap(), Some(first));
}

#[test]
fn recent_bounded_messages_keep_chronological_order_and_report_omissions() {
    let store = memory();
    let take = new_take(&store);
    let first = store.append_message(&take.id, &user("first")).unwrap();
    let second = store
        .append_message(&take.id, &assistant("second"))
        .unwrap();
    let third = store.append_message(&take.id, &user("third")).unwrap();

    let (recent, truncated) = store
        .recent_messages_bounded(&take.id, 2, 64 * 1024)
        .unwrap();
    assert_eq!(recent, vec![second.clone(), third.clone()]);
    assert!(truncated);
    let (all, truncated) = store
        .recent_messages_bounded(&take.id, 3, 64 * 1024)
        .unwrap();
    assert_eq!(all, vec![first, second, third]);
    assert!(!truncated);
    let (none, truncated) = store
        .recent_messages_bounded(&take.id, 0, 64 * 1024)
        .unwrap();
    assert!(none.is_empty());
    assert!(truncated);
    assert_eq!(
        store
            .recent_messages_bounded(&TakeId::new(), 2, 64 * 1024)
            .unwrap_err()
            .code(),
        "no_such_take"
    );
}

#[test]
fn recent_bounded_messages_respect_serialized_utf8_byte_budget() {
    let store = memory();
    let take = new_take(&store);
    let first = store
        .append_message(&take.id, &user("older message"))
        .unwrap();
    let second = store
        .append_message(&take.id, &user("newer 🎵 message"))
        .unwrap();
    let first_bytes = serde_json::to_vec(&first.message).unwrap().len() as u64;
    let second_bytes = serde_json::to_vec(&second.message).unwrap().len() as u64;

    let (recent, truncated) = store
        .recent_messages_bounded(&take.id, 3, second_bytes)
        .unwrap();
    assert_eq!(recent, vec![second.clone()]);
    assert!(truncated);
    let (none, truncated) = store
        .recent_messages_bounded(&take.id, 3, second_bytes - 1)
        .unwrap();
    assert!(none.is_empty());
    assert!(truncated);
    let (all, truncated) = store
        .recent_messages_bounded(&take.id, 3, first_bytes + second_bytes)
        .unwrap();
    assert_eq!(all, vec![first, second]);
    assert!(!truncated);
}

#[test]
fn project_message_pages_are_scoped_and_paginated_in_order() {
    let store = memory();
    let create = |root: &str| {
        store
            .create_take(&NewTake::new(root, root, Gain::Warm, model()))
            .unwrap()
            .id
    };
    let local = create("/work/project");
    let hidden = create("/work/project");
    let held = create("/work/project");
    let overdub = store
        .create_take(
            &NewTake::new("/work/project", "/work/project", Gain::Warm, model()).child_of(
                TakeKind::Overdub,
                local.clone(),
                None,
            ),
        )
        .unwrap()
        .id;
    store.set_shelved(&hidden, true).unwrap();
    store.set_hold(&held, Some(Hold::Activity)).unwrap();
    let first = store.append_message(&local, &user("first")).unwrap();
    let second = store
        .append_message(&local, &Message::harness("guidance"))
        .unwrap();
    let third = store.append_message(&local, &assistant("third")).unwrap();
    let (page, more) = store
        .project_messages_after_bounded(&local, "/work/project", 0, 2, 64 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(page, vec![first, second]);
    assert!(more);
    let (last, more) = store
        .project_messages_after_bounded(&local, "/work/project", 2, 2, 64 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(last, vec![third]);
    assert!(!more);
    for (take, root) in [
        (&local, "/other/work/project"),
        (&local, "/work/Project"),
        (&hidden, "/work/project"),
        (&held, "/work/project"),
        (&overdub, "/work/project"),
    ] {
        assert!(
            store
                .project_messages_after_bounded(take, root, 0, 2, 64 * 1024)
                .unwrap()
                .is_none()
        );
    }
    assert!(
        store
            .project_messages_after_bounded(&TakeId::new(), "/work/project", 0, 2, 1024)
            .unwrap()
            .is_none()
    );
}

#[test]
fn project_message_pages_stop_at_the_byte_limit_without_skipping_a_large_message() {
    let store = memory();
    let root = "/work/project";
    let take = store
        .create_take(&NewTake::new(root, root, Gain::Warm, model()))
        .unwrap()
        .id;
    let first = store.append_message(&take, &user("first 🎵")).unwrap();
    let second = store.append_message(&take, &user("second")).unwrap();
    let bytes = serde_json::to_vec(&first.message).unwrap().len() as u64;
    let (page, more) = store
        .project_messages_after_bounded(&take, root, 0, 8, bytes)
        .unwrap()
        .unwrap();
    assert_eq!(page, vec![first]);
    assert!(more);
    let (none, more) = store
        .project_messages_after_bounded(&take, root, 0, 8, bytes - 1)
        .unwrap()
        .unwrap();
    assert!(none.is_empty());
    assert!(more);
    let (last, more) = store
        .project_messages_after_bounded(&take, root, 1, 8, 64 * 1024)
        .unwrap()
        .unwrap();
    assert_eq!(last, vec![second]);
    assert!(!more);
}

#[test]
fn project_message_pages_hide_timed_holds_until_they_expire() {
    let (store, clock) = memory_at();
    let root = "/work/project";
    let take = store
        .create_take(&NewTake::new(root, root, Gain::Warm, model()))
        .unwrap()
        .id;
    store.append_message(&take, &user("visible later")).unwrap();
    store
        .set_hold(
            &take,
            Some(Hold::Time {
                ms: clock.now() + SECOND,
            }),
        )
        .unwrap();
    assert!(
        store
            .project_messages_after_bounded(&take, root, 0, 8, 1024)
            .unwrap()
            .is_none()
    );
    clock.advance(SECOND);
    let (page, more) = store
        .project_messages_after_bounded(&take, root, 0, 8, 1024)
        .unwrap()
        .unwrap();
    assert_eq!(page.len(), 1);
    assert!(!more);
}

#[test]
fn a_message_is_stamped_once_when_it_is_stored() {
    let (store, clock) = memory_at();
    let take = new_take(&store);

    let unstamped = user("no time yet");
    assert_eq!(unstamped.meta.created_ms, 0);
    clock.set(T0 + 5 * SECOND);
    let stored = store.append_message(&take.id, &unstamped).unwrap();
    assert_eq!(stored.message.meta.created_ms, T0 + 5 * SECOND);
    assert_eq!(stored.message.id, unstamped.id);

    // A message that already carries a time keeps it.
    let mut stamped = user("from earlier");
    stamped.meta.created_ms = 1_234;
    clock.set(T0 + 9 * SECOND);
    let kept = store.append_message(&take.id, &stamped).unwrap();
    assert_eq!(kept.message, stamped);

    assert_eq!(store.messages(&take.id).unwrap(), vec![stored, kept]);
}

#[test]
fn every_kind_of_block_comes_back_exactly_as_it_went_in() {
    let store = memory();
    let take = new_take(&store);

    // The provider's own reply, with nested objects whose key order matters, numbers that are
    // easy to mangle, and text that needs escaping.
    let wire = json!([
        {"type": "thinking", "thinking": "", "signature": "c2lnbmVk/+=="},
        {"type": "tool_use", "id": "c1", "name": "read_file",
         "input": {"zeta": 1, "alpha": {"b": [1.0, 0.1, 1e-7, 5e-324, 1.7976931348623157e308,
                   0.30000000000000004, -0.0, 9007199254740993u64, -42]}}},
        {"type": "text", "text": "tabs\tquotes\" newlines\n unicode \u{1F3B5} nul\u{0}"}
    ]);
    let mut reply = Message::assistant(vec![
        Block::Thinking {
            text: String::new(),
        },
        Block::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            input: json!({"zeta": 1, "alpha": {"b": [1.0, 0.1]}}),
        },
        Block::text("tabs\tquotes\" newlines\n unicode \u{1F3B5}"),
        Block::Opaque {
            family: "anthropic".into(),
            raw: json!({"type": "server_tool_use", "x": [null, true]}),
        },
    ]);
    reply.origin = Some(Origin {
        family: "anthropic".into(),
        model: "claude-opus-5-5".into(),
        wire: wire.clone(),
    });
    reply.meta.usage = Some(Usage {
        input: Some(12),
        output: Some(0),
        ..Usage::default()
    });
    reply.meta.stop = Some(StopReason::ToolUse);

    let results = Message::tool_results(vec![Block::ToolResult {
        call_id: "c1".into(),
        is_error: true,
        parts: vec![
            Part::text("no such file"),
            Part::Image {
                source: ImageSource::Base64 {
                    media_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                },
            },
        ],
    }]);
    let attachment = Message::user_blocks(vec![
        Block::Image {
            source: ImageSource::Url {
                url: "https://example.com/a.png".into(),
            },
        },
        Block::Document {
            media_type: "application/pdf".into(),
            data: "JVBERi0=".into(),
            name: Some("spec.pdf".into()),
        },
    ])
    .with_kind(MessageKind::PunchIn);
    let harness = Message::harness("guidance reloaded");

    let given = [reply, results, attachment, harness];
    let stored = store.append_messages(&take.id, &given).unwrap();
    assert_eq!(seqs(&stored), [1, 2, 3, 4]);

    let read = store.messages(&take.id).unwrap();
    assert_eq!(read, stored);
    for (read, given) in read.iter().zip(&given) {
        // Only the timestamp was filled in.
        let mut expected = given.clone();
        expected.meta.created_ms = read.message.meta.created_ms;
        assert_eq!(read.message, expected);
    }

    // The raw reply is the same down to key order and every digit.
    let read_wire = &read[0].message.origin.as_ref().unwrap().wire;
    assert_eq!(read_wire, &wire);
    assert_eq!(
        serde_json::to_string(read_wire).unwrap(),
        serde_json::to_string(&wire).unwrap()
    );
}

#[test]
fn the_same_message_cannot_be_stored_twice_in_one_take() {
    let store = memory();
    let take = new_take(&store);
    let other = new_take(&store);
    let message = user("once");

    store.append_message(&take.id, &message).unwrap();
    let error = store.append_message(&take.id, &message).unwrap_err();
    assert_eq!(error.code(), "duplicate_message");
    match error {
        StoreError::DuplicateMessage {
            take: t,
            message: m,
        } => {
            assert_eq!(t, take.id.as_str());
            assert_eq!(m, message.id.as_str());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(store.messages(&take.id).unwrap().len(), 1);

    // Another take may hold a message with that id: an alt take does.
    assert_eq!(store.append_message(&other.id, &message).unwrap().seq, 1);
}

#[test]
fn a_batch_is_stored_whole_or_not_at_all() {
    let store = memory();
    let take = new_take(&store);
    let existing = user("already here");
    store.append_message(&take.id, &existing).unwrap();
    let before = store.take(&take.id).unwrap();

    let batch = [user("new one"), existing.clone(), user("new two")];
    let error = store.append_messages(&take.id, &batch).unwrap_err();
    assert_eq!(error.code(), "duplicate_message");

    assert_eq!(texts(&store.messages(&take.id).unwrap()), ["already here"]);
    assert_eq!(store.take(&take.id).unwrap(), before);
    assert!(store.search("new", 10).unwrap().is_empty());

    // The next append continues without a gap.
    assert_eq!(
        store.append_message(&take.id, &user("next")).unwrap().seq,
        2
    );
}

#[test]
fn history_can_be_read_a_page_at_a_time() {
    let store = memory();
    let take = new_take(&store);
    for n in 1..=7 {
        store
            .append_message(&take.id, &user(&format!("m{n}")))
            .unwrap();
    }
    let first = store.messages_after(&take.id, 0, 3).unwrap();
    assert_eq!(seqs(&first), [1, 2, 3]);
    let second = store.messages_after(&take.id, 3, 3).unwrap();
    assert_eq!(seqs(&second), [4, 5, 6]);
    let rest = store.messages_after(&take.id, 6, 3).unwrap();
    assert_eq!(texts(&rest), ["m7"]);
    assert!(store.messages_after(&take.id, 7, 3).unwrap().is_empty());
}

#[test]
fn reading_and_writing_need_a_real_take_and_message() {
    let store = memory();
    let take = new_take(&store);
    let nobody = TakeId::new();

    assert_eq!(
        store
            .append_message(&nobody, &user("x"))
            .unwrap_err()
            .code(),
        "no_such_take"
    );
    assert_eq!(store.messages(&nobody).unwrap_err().code(), "no_such_take");
    assert_eq!(store.context(&nobody).unwrap_err().code(), "no_such_take");
    assert_eq!(store.bounces(&nobody).unwrap_err().code(), "no_such_take");
    assert_eq!(
        store
            .bounce(&nobody, &summary("s"), None, None, None)
            .unwrap_err()
            .code(),
        "no_such_take"
    );
    assert_eq!(
        store
            .message(&take.id, &MessageId::new())
            .unwrap_err()
            .code(),
        "no_such_message"
    );
}

// -------------------------------------------------------------------------------------------
// Concurrent writers
// -------------------------------------------------------------------------------------------

#[test]
fn two_connections_take_turns_and_the_numbers_interleave() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let left = Store::open(&path).unwrap();
    let right = Store::open(&path).unwrap();
    let take = new_take(&left);

    let mut expected = Vec::new();
    for round in 0..20 {
        let a = left
            .append_message(&take.id, &user(&format!("left {round}")))
            .unwrap();
        let b = right
            .append_message(&take.id, &user(&format!("right {round}")))
            .unwrap();
        assert_eq!(a.seq, 2 * round + 1);
        assert_eq!(b.seq, 2 * round + 2);
        expected.push(format!("left {round}"));
        expected.push(format!("right {round}"));
    }
    // Each connection sees the other's rows, in one order.
    assert_eq!(texts(&left.messages(&take.id).unwrap()), expected);
    assert_eq!(texts(&right.messages(&take.id).unwrap()), expected);
    assert_eq!(right.take(&take.id).unwrap().message_count, 40);
}

#[test]
fn concurrent_writers_never_duplicate_or_skip_a_sequence_number() {
    const CONNECTIONS: usize = 2;
    const THREADS_PER_CONNECTION: usize = 2;
    const EACH: usize = 60;
    const WRITERS: usize = CONNECTIONS * THREADS_PER_CONNECTION;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let stores: Vec<Store> = (0..CONNECTIONS)
        .map(|_| Store::open(&path).unwrap())
        .collect();
    let take = new_take(&stores[0]);
    let quiet = new_take(&stores[0]);
    let barrier = Barrier::new(WRITERS);

    // Each writer appends EACH messages to the shared take, and now and then one to a second
    // take, so allocation is exercised across takes as well.
    let per_writer: Vec<Vec<u64>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let store = &stores[writer % CONNECTIONS];
                let (take, quiet, barrier) = (&take.id, &quiet.id, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    (0..EACH)
                        .map(|n| {
                            if n % 10 == 0 {
                                store
                                    .append_message(quiet, &user(&format!("q{writer}-{n}")))
                                    .unwrap();
                            }
                            store
                                .append_message(take, &user(&format!("w{writer}-{n}")))
                                .unwrap()
                                .seq
                        })
                        .collect::<Vec<u64>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });

    let total = (WRITERS * EACH) as u64;

    // What each writer was told: strictly increasing, and no number handed out twice.
    let mut handed_out = BTreeSet::new();
    for seqs in &per_writer {
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
        for seq in seqs {
            assert!(
                handed_out.insert(*seq),
                "sequence number {seq} was given twice"
            );
        }
    }
    assert_eq!(handed_out, (1..=total).collect::<BTreeSet<u64>>());

    // What is stored, read through a third connection: 1..=total in order, nothing missing.
    let reader = Store::open(&path).unwrap();
    let stored = reader.messages(&take.id).unwrap();
    assert_eq!(seqs(&stored), (1..=total).collect::<Vec<u64>>());
    assert_eq!(reader.take(&take.id).unwrap().message_count, total);

    // Every writer's messages are all there, in the order that writer sent them, at the
    // numbers that writer was told.
    for (writer, seqs) in per_writer.iter().enumerate() {
        for (n, seq) in seqs.iter().enumerate() {
            let message = &stored[(*seq - 1) as usize];
            assert_eq!(message.message.text(), format!("w{writer}-{n}"));
        }
    }

    let quiet_stored = reader.messages(&quiet.id).unwrap();
    let quiet_total = (WRITERS * EACH.div_ceil(10)) as u64;
    assert_eq!(seqs(&quiet_stored), (1..=quiet_total).collect::<Vec<u64>>());
}

// -------------------------------------------------------------------------------------------
// Bounce points
// -------------------------------------------------------------------------------------------

#[test]
fn without_a_bounce_the_context_is_the_whole_history() {
    let store = memory();
    let take = new_take(&store);
    assert!(store.context(&take.id).unwrap().is_empty());
    for text in ["one", "two", "three"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }
    assert_eq!(
        store.context(&take.id).unwrap(),
        store.messages(&take.id).unwrap()
    );
    assert!(store.bounces(&take.id).unwrap().is_empty());
}

#[test]
fn after_a_bounce_the_context_is_the_summary_and_what_follows() {
    let (store, clock) = memory_at();
    let take = new_take(&store);
    for text in ["one", "two", "three", "four", "five"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }

    clock.set(T0 + 60 * SECOND);
    let bounce = store
        .bounce(
            &take.id,
            &summary("summary of one to five"),
            None,
            Some(180_000),
            Some(9_000),
        )
        .unwrap();
    assert_eq!(
        bounce,
        BouncePoint {
            n: 1,
            from_seq: 6,
            summary_seq: 6,
            created_ms: T0 + 60 * SECOND,
            before_tokens: Some(180_000),
            after_tokens: Some(9_000),
        }
    );

    // The model now sees the summary alone...
    let context = store.context(&take.id).unwrap();
    assert_eq!(texts(&context), ["summary of one to five"]);
    assert_eq!(context[0].seq, 6);
    assert_eq!(context[0].message.meta.kind, MessageKind::BounceSummary);

    // ...then whatever is said next.
    store.append_message(&take.id, &user("six")).unwrap();
    store.append_message(&take.id, &assistant("seven")).unwrap();
    assert_eq!(
        texts(&store.context(&take.id).unwrap()),
        ["summary of one to five", "six", "seven"]
    );

    // Nothing was lost: the whole history is still there, in order.
    assert_eq!(
        texts(&store.messages(&take.id).unwrap()),
        [
            "one",
            "two",
            "three",
            "four",
            "five",
            "summary of one to five",
            "six",
            "seven"
        ]
    );
    assert_eq!(store.take(&take.id).unwrap().message_count, 8);
    assert_eq!(store.bounces(&take.id).unwrap(), vec![bounce]);
}

#[test]
fn a_bounce_can_keep_a_tail_of_recent_messages() {
    let store = memory();
    let take = new_take(&store);
    for text in ["one", "two", "three", "four", "five"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }

    // Keep messages 4 and 5 word for word; summarize what came before.
    let bounce = store
        .bounce(
            &take.id,
            &summary("summary of one to three"),
            Some(4),
            None,
            None,
        )
        .unwrap();
    assert_eq!((bounce.from_seq, bounce.summary_seq), (4, 6));
    assert_eq!(bounce.before_tokens, None);

    // The summary leads, the kept tail follows, and the summary is not repeated.
    let context = store.context(&take.id).unwrap();
    assert_eq!(texts(&context), ["summary of one to three", "four", "five"]);
    assert_eq!(seqs(&context), [6, 4, 5]);

    store.append_message(&take.id, &user("six")).unwrap();
    assert_eq!(seqs(&store.context(&take.id).unwrap()), [6, 4, 5, 7]);
}

#[test]
fn the_latest_bounce_wins() {
    let store = memory();
    let take = new_take(&store);
    for text in ["one", "two", "three"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }
    let first = store
        .bounce(&take.id, &summary("first summary"), None, None, None)
        .unwrap();
    store.append_message(&take.id, &user("five")).unwrap();
    store.append_message(&take.id, &user("six")).unwrap();
    let second = store
        .bounce(&take.id, &summary("second summary"), Some(6), None, None)
        .unwrap();
    store.append_message(&take.id, &user("eight")).unwrap();

    assert_eq!((first.n, first.from_seq, first.summary_seq), (1, 4, 4));
    assert_eq!((second.n, second.from_seq, second.summary_seq), (2, 6, 7));
    assert_eq!(
        texts(&store.context(&take.id).unwrap()),
        ["second summary", "six", "eight"]
    );
    assert_eq!(store.bounces(&take.id).unwrap(), vec![first, second]);
    assert_eq!(store.messages(&take.id).unwrap().len(), 8);
}

#[test]
fn a_bounce_that_makes_no_sense_stores_nothing() {
    let store = memory();
    let take = new_take(&store);
    for text in ["one", "two", "three"] {
        store.append_message(&take.id, &user(text)).unwrap();
    }
    store
        .bounce(&take.id, &summary("first"), Some(3), None, None)
        .unwrap();
    store.append_message(&take.id, &user("five")).unwrap();
    let before = store.take(&take.id).unwrap();

    // Not a summary message.
    let error = store
        .bounce(&take.id, &user("just a message"), None, None, None)
        .unwrap_err();
    assert_eq!(error.code(), "bad_bounce");
    // Keeping from before the first message, or from after the summary itself.
    for keep in [0, 7, 99] {
        let error = store
            .bounce(&take.id, &summary("s"), Some(keep), None, None)
            .unwrap_err();
        assert_eq!(error.code(), "bad_bounce", "keep_from_seq {keep}");
    }
    // Reaching back past what an earlier bounce already cut away.
    let error = store
        .bounce(&take.id, &summary("s"), Some(2), None, None)
        .unwrap_err();
    assert_eq!(error.code(), "bad_bounce");
    assert!(error.to_string().contains("earlier bounce"), "{error}");

    // None of those attempts left a summary message or a bounce point behind.
    assert_eq!(store.take(&take.id).unwrap(), before);
    assert_eq!(store.messages(&take.id).unwrap().len(), 5);
    assert_eq!(store.bounces(&take.id).unwrap().len(), 1);
}

#[test]
fn a_summary_is_not_searchable_but_what_it_summarizes_still_is() {
    let store = memory();
    let take = new_take(&store);
    store
        .append_message(&take.id, &user("the heron stood still"))
        .unwrap();
    store
        .bounce(
            &take.id,
            &summary("recap: a heron, and a newly mentioned ibis"),
            None,
            None,
            None,
        )
        .unwrap();

    let herons = store.search("heron", 10).unwrap();
    assert_eq!(herons.len(), 1);
    assert_eq!(herons[0].snippet.as_ref().unwrap().seq, Some(1));
    assert!(store.search("ibis", 10).unwrap().is_empty());
    assert!(store.search("recap", 10).unwrap().is_empty());
}
