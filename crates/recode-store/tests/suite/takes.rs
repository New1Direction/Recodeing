//! Takes: creating them, organizing them, and branching alt takes.

use crate::common::*;
use recode_core::{Coded, Gain, MessageId, TakeId};
use recode_store::{
    Hold, IndexText, MAX_TAGS, NewTake, ParentLink, Share, StoreError, TakeKind, TakeState, Totals,
};

#[test]
fn a_new_take_starts_idle_private_and_with_unknown_totals() {
    let (store, clock) = memory_at();
    let take = store
        .create_take(
            &NewTake::new("/w/app/src", "/w/app", Gain::Hot, model())
                .with_title("  Fix the retry loop  ")
                .with_tags(["Bug", "net", "bug"]),
        )
        .unwrap();

    assert!(take.id.as_str().starts_with("tk_"));
    assert_eq!(take.title.as_deref(), Some("Fix the retry loop"));
    assert_eq!(take.cwd, "/w/app/src");
    assert_eq!(take.project_root, "/w/app");
    assert_eq!(take.gain, Gain::Hot);
    assert_eq!(take.model, model());
    assert_eq!(take.kind, TakeKind::Main);
    assert_eq!(take.parent, None);
    assert_eq!(take.tags, vec!["bug", "net"]);
    assert!(!take.pinned && !take.shelved);
    assert_eq!(take.hold, None);
    assert_eq!(take.share, Share::Private);
    assert_eq!(take.state, TakeState::Idle);
    assert_eq!(take.created_ms, clock.now());
    assert_eq!(take.updated_ms, clock.now());
    assert_eq!(take.message_count, 0);
    assert_eq!(take.totals, Totals::default());
    assert_eq!(take.totals.cost_micro_usd(), None);

    // What was returned is what was stored.
    assert_eq!(store.take(&take.id).unwrap(), take);
    assert_eq!(store.find_take(&take.id).unwrap(), Some(take));
}

#[test]
fn missing_takes_are_reported() {
    let store = memory();
    let nobody = TakeId::new();
    let error = store.take(&nobody).unwrap_err();
    assert_eq!(error.code(), "no_such_take");
    assert!(error.to_string().contains(nobody.as_str()));
    assert_eq!(store.find_take(&nobody).unwrap(), None);
    assert!(matches!(
        store.set_title(&nobody, "x"),
        Err(StoreError::NoSuchTake(_))
    ));
    assert!(matches!(
        store.set_pinned(&nobody, true),
        Err(StoreError::NoSuchTake(_))
    ));
    assert!(matches!(
        store.add_tag(&nobody, "x"),
        Err(StoreError::NoSuchTake(_))
    ));
}

#[test]
fn takes_that_make_no_sense_are_refused() {
    let store = memory();
    let parent = new_take(&store);

    let cases = [
        NewTake::new("", "/w", Gain::Warm, model()),
        NewTake::new("/w", "  ", Gain::Warm, model()),
        // A child kind with no parent.
        NewTake {
            kind: TakeKind::Overdub,
            ..plain_take()
        },
        // A parent on a main take.
        NewTake {
            parent: Some(ParentLink {
                take: parent.id.clone(),
                message: None,
            }),
            ..plain_take()
        },
    ];
    for case in cases {
        let error = store.create_take(&case).unwrap_err();
        assert_eq!(error.code(), "bad_take", "{case:?}");
    }

    let error = store
        .create_take(&plain_take().with_tags(["not ok"]))
        .unwrap_err();
    assert_eq!(error.code(), "bad_tag");

    let twice = plain_take().with_id(parent.id.clone());
    let error = store.create_take(&twice).unwrap_err();
    assert_eq!(error.code(), "take_exists");
}

#[test]
fn children_name_their_parent_and_the_message_they_came_from() {
    let store = memory();
    let parent = new_take(&store);
    let asked = store
        .append_message(&parent.id, &user("find the retry logic"))
        .unwrap();

    let overdub = store
        .create_take(&plain_take().child_of(
            TakeKind::Overdub,
            parent.id.clone(),
            Some(asked.message.id.clone()),
        ))
        .unwrap();
    let crosstalk = store
        .create_take(&plain_take().child_of(TakeKind::Crosstalk, parent.id.clone(), None))
        .unwrap();
    let splice = store
        .create_take(&plain_take().child_of(
            TakeKind::Splice,
            parent.id.clone(),
            Some(asked.message.id.clone()),
        ))
        .unwrap();

    assert_eq!(overdub.kind, TakeKind::Overdub);
    assert_eq!(
        overdub.parent,
        Some(ParentLink {
            take: parent.id.clone(),
            message: Some(asked.message.id.clone())
        })
    );
    assert_eq!(crosstalk.parent.as_ref().unwrap().message, None);
    assert_eq!(store.take(&splice.id).unwrap(), splice);

    let children: Vec<TakeId> = store
        .children(&parent.id)
        .unwrap()
        .into_iter()
        .map(|take| take.id)
        .collect();
    assert_eq!(children, vec![overdub.id, crosstalk.id, splice.id.clone()]);
    assert!(store.children(&splice.id).unwrap().is_empty());

    // The parent and its message must exist.
    let orphan = plain_take().child_of(TakeKind::Overdub, TakeId::new(), None);
    assert_eq!(
        store.create_take(&orphan).unwrap_err().code(),
        "no_such_take"
    );
    let stray = plain_take().child_of(TakeKind::Overdub, parent.id.clone(), Some(MessageId::new()));
    assert_eq!(
        store.create_take(&stray).unwrap_err().code(),
        "no_such_message"
    );
}

#[test]
fn titles_can_be_set_changed_and_removed() {
    let store = memory();
    let take = new_take(&store);
    assert_eq!(take.title, None);

    store.set_title(&take.id, " Parser design ").unwrap();
    assert_eq!(
        store.take(&take.id).unwrap().title.as_deref(),
        Some("Parser design")
    );
    store.set_title(&take.id, "Lexer design").unwrap();
    assert_eq!(
        store.take(&take.id).unwrap().title.as_deref(),
        Some("Lexer design")
    );
    store.set_title(&take.id, "   ").unwrap();
    assert_eq!(store.take(&take.id).unwrap().title, None);
}

#[test]
fn tags_can_be_added_removed_and_replaced() {
    let store = memory();
    let take = new_take(&store);
    let other = new_take(&store);

    store.add_tag(&take.id, "Bug").unwrap();
    store.add_tag(&take.id, "area/ui").unwrap();
    store.add_tag(&take.id, "bug").unwrap();
    store.add_tag(&other.id, "bug").unwrap();
    assert_eq!(store.take(&take.id).unwrap().tags, vec!["area/ui", "bug"]);

    store.remove_tag(&take.id, "BUG").unwrap();
    store.remove_tag(&take.id, "never-there").unwrap();
    assert_eq!(store.take(&take.id).unwrap().tags, vec!["area/ui"]);

    store.set_tags(&take.id, &["z", "A", "m", "a"]).unwrap();
    assert_eq!(store.take(&take.id).unwrap().tags, vec!["a", "m", "z"]);
    store.set_tags::<&str>(&take.id, &[]).unwrap();
    assert!(store.take(&take.id).unwrap().tags.is_empty());

    store.add_tag(&take.id, "ui").unwrap();
    assert_eq!(
        store.tags_in_use().unwrap(),
        vec![("bug".to_string(), 1), ("ui".to_string(), 1)]
    );
    store.add_tag(&take.id, "bug").unwrap();
    assert_eq!(
        store.tags_in_use().unwrap(),
        vec![("bug".to_string(), 2), ("ui".to_string(), 1)]
    );

    for bad in ["", "two words", "a:b"] {
        assert_eq!(store.add_tag(&take.id, bad).unwrap_err().code(), "bad_tag");
    }
}

#[test]
fn a_take_carries_at_most_twenty_tags() {
    let store = memory();
    let take = new_take(&store);
    for n in 0..MAX_TAGS {
        store.add_tag(&take.id, &format!("t{n:02}")).unwrap();
    }
    let error = store.add_tag(&take.id, "one-too-many").unwrap_err();
    assert_eq!(error.code(), "too_many_tags");
    // A tag it already has is not "one more".
    store.add_tag(&take.id, "t00").unwrap();
    assert_eq!(store.take(&take.id).unwrap().tags.len(), MAX_TAGS);

    let many: Vec<String> = (0..=MAX_TAGS).map(|n| format!("x{n}")).collect();
    assert_eq!(
        store.set_tags(&take.id, &many).unwrap_err().code(),
        "too_many_tags"
    );
    // The failed replacement left the old tags in place.
    assert_eq!(store.take(&take.id).unwrap().tags.len(), MAX_TAGS);
}

#[test]
fn pin_shelve_and_share_do_not_count_as_activity() {
    let (store, clock) = memory_at();
    let take = new_take(&store);
    clock.advance(DAY);

    store.set_pinned(&take.id, true).unwrap();
    store.set_shelved(&take.id, true).unwrap();
    store.set_share(&take.id, Share::Link).unwrap();
    store.add_tag(&take.id, "x").unwrap();
    store.set_title(&take.id, "Named later").unwrap();
    store
        .set_hold(&take.id, Some(Hold::Time { ms: T0 + 9 * DAY }))
        .unwrap();

    let stored = store.take(&take.id).unwrap();
    assert!(stored.pinned && stored.shelved);
    assert_eq!(stored.share, Share::Link);
    assert_eq!(stored.updated_ms, take.updated_ms);

    store.set_pinned(&take.id, false).unwrap();
    store.set_shelved(&take.id, false).unwrap();
    store.set_share(&take.id, Share::Studio).unwrap();
    let stored = store.take(&take.id).unwrap();
    assert!(!stored.pinned && !stored.shelved);
    assert_eq!(stored.share, Share::Studio);
}

#[test]
fn a_timed_hold_runs_out_on_its_own() {
    let (store, clock) = memory_at();
    let take = new_take(&store);
    let until = T0 + 2 * DAY;
    store
        .set_hold(&take.id, Some(Hold::Time { ms: until }))
        .unwrap();

    let stored = store.take(&take.id).unwrap();
    assert_eq!(stored.hold, Some(Hold::Time { ms: until }));
    assert!(stored.is_held(clock.now()));
    assert!(stored.is_held(until - 1));
    assert!(!stored.is_held(until));

    store.set_hold(&take.id, None).unwrap();
    let stored = store.take(&take.id).unwrap();
    assert_eq!(stored.hold, None);
    assert!(!stored.is_held(clock.now()));
}

#[test]
fn a_hold_until_activity_ends_when_the_take_needs_the_person() {
    let (store, clock) = memory_at();
    let take = new_take(&store);

    // Going to `running` is not the take needing anyone.
    store.set_hold(&take.id, Some(Hold::Activity)).unwrap();
    clock.advance(SECOND);
    store.set_state(&take.id, TakeState::Running).unwrap();
    let stored = store.take(&take.id).unwrap();
    assert_eq!(stored.hold, Some(Hold::Activity));
    assert!(stored.is_held(u64::MAX));
    assert_eq!(stored.state, TakeState::Running);
    assert_eq!(stored.updated_ms, clock.now());

    // Stopping to ask a question is.
    store.set_state(&take.id, TakeState::Waiting).unwrap();
    let stored = store.take(&take.id).unwrap();
    assert_eq!(stored.hold, None);
    assert_eq!(stored.state, TakeState::Waiting);

    // Setting the state it already has is not a change.
    store.set_hold(&take.id, Some(Hold::Activity)).unwrap();
    store.set_state(&take.id, TakeState::Waiting).unwrap();
    assert_eq!(store.take(&take.id).unwrap().hold, Some(Hold::Activity));
    store.set_state(&take.id, TakeState::Error).unwrap();
    assert_eq!(store.take(&take.id).unwrap().hold, None);

    // A timed hold is not ended by activity.
    let until = clock.now() + DAY;
    store
        .set_hold(&take.id, Some(Hold::Time { ms: until }))
        .unwrap();
    store.set_state(&take.id, TakeState::Idle).unwrap();
    assert_eq!(
        store.take(&take.id).unwrap().hold,
        Some(Hold::Time { ms: until })
    );
}

#[test]
fn a_take_is_found_by_the_start_of_its_id() {
    let store = memory();
    let one = store
        .create_take(&plain_take().with_id(take_id(1)))
        .unwrap();
    let two = store
        .create_take(&plain_take().with_id(take_id(2)))
        .unwrap();
    assert_ne!(one.id, two.id);

    // Whole id, with and without the prefix, in any case.
    assert_eq!(store.resolve_take(one.id.as_str()).unwrap().id, one.id);
    assert_eq!(
        store.resolve_take(&one.id.as_str()[3..]).unwrap().id,
        one.id
    );
    assert_eq!(
        store
            .resolve_take(&one.id.as_str().to_ascii_uppercase())
            .unwrap()
            .id,
        one.id
    );

    // The shortest prefix that tells them apart.
    let split = one
        .id
        .as_str()
        .chars()
        .zip(two.id.as_str().chars())
        .position(|(a, b)| a != b)
        .unwrap();
    assert_eq!(
        store.resolve_take(&two.id.as_str()[..=split]).unwrap().id,
        two.id
    );

    // What they share matches both.
    let shared = &one.id.as_str()[..split];
    match store.resolve_take(shared).unwrap_err() {
        StoreError::AmbiguousTake { prefix, count } => {
            assert_eq!(prefix, shared);
            assert_eq!(count, 2);
        }
        other => panic!("expected AmbiguousTake, got {other:?}"),
    }

    for nothing in ["tk_zzzz", "", "tk_", "no such take!", "%"] {
        let error = store.resolve_take(nothing).unwrap_err();
        assert_eq!(error.code(), "no_such_take", "{nothing:?}");
    }
}

// -------------------------------------------------------------------------------------------
// Alt takes
// -------------------------------------------------------------------------------------------

#[test]
fn an_alt_take_copies_the_history_up_to_the_chosen_message() {
    let (store, clock) = memory_at();
    let source = store
        .create_take(
            &NewTake::new("/w/app/src", "/w/app", Gain::Hot, model())
                .with_title("Original")
                .with_tags(["bug"]),
        )
        .unwrap();
    let mut stored = Vec::new();
    for text in ["one", "two", "three", "four", "five"] {
        clock.advance(SECOND);
        stored.push(store.append_message(&source.id, &user(text)).unwrap());
    }
    store.set_pinned(&source.id, true).unwrap();
    let source_before = store.take(&source.id).unwrap();

    clock.advance(DAY);
    let alt = store
        .alt_take(&source.id, &stored[2].message.id, None)
        .unwrap();

    assert_ne!(alt.id, source.id);
    assert_eq!(alt.kind, TakeKind::Alt);
    assert_eq!(
        alt.parent,
        Some(ParentLink {
            take: source.id.clone(),
            message: Some(stored[2].message.id.clone())
        })
    );
    assert_eq!(alt.title.as_deref(), Some("Original"));
    assert_eq!(alt.cwd, "/w/app/src");
    assert_eq!(alt.project_root, "/w/app");
    assert_eq!(alt.gain, Gain::Hot);
    assert_eq!(alt.model, model());
    assert_eq!(alt.tags, vec!["bug"]);
    assert!(!alt.pinned, "organizing marks are not inherited");
    assert_eq!(alt.state, TakeState::Idle);
    assert_eq!(alt.created_ms, clock.now());
    assert_eq!(alt.message_count, 3);
    assert_eq!(alt.totals, Totals::default());
    assert_eq!(store.take(&alt.id).unwrap(), alt);

    // The copied messages are the same messages: same ids, same numbers, same content.
    assert_eq!(store.messages(&alt.id).unwrap(), stored[..3]);
    assert_eq!(store.context(&alt.id).unwrap(), stored[..3]);

    // The source is exactly as it was.
    assert_eq!(store.take(&source.id).unwrap(), source_before);
    assert_eq!(store.messages(&source.id).unwrap(), stored);

    // The two now grow apart.
    clock.advance(SECOND);
    let alt_next = store.append_message(&alt.id, &user("another way")).unwrap();
    let source_next = store.append_message(&source.id, &user("six")).unwrap();
    assert_eq!(alt_next.seq, 4);
    assert_eq!(source_next.seq, 6);
    assert_eq!(
        texts(&store.messages(&alt.id).unwrap()),
        ["one", "two", "three", "another way"]
    );

    let children = store.children(&source.id).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, alt.id);
}

#[test]
fn an_alt_take_can_be_given_its_own_title() {
    let store = memory();
    let source = store
        .create_take(&plain_take().with_title("Original"))
        .unwrap();
    let first = store.append_message(&source.id, &user("one")).unwrap();

    let renamed = store
        .alt_take(&source.id, &first.message.id, Some(" Second try "))
        .unwrap();
    assert_eq!(renamed.title.as_deref(), Some("Second try"));
    let untitled = store
        .alt_take(&source.id, &first.message.id, Some(""))
        .unwrap();
    assert_eq!(untitled.title, None);
}

#[test]
fn an_alt_take_keeps_the_bounce_points_inside_its_range() {
    let store = memory();
    let source = new_take(&store);
    let one = store.append_message(&source.id, &user("one")).unwrap();
    let two = store.append_message(&source.id, &user("two")).unwrap();
    let bounce = store
        .bounce(
            &source.id,
            &summary("so far: one, two"),
            None,
            Some(900),
            Some(40),
        )
        .unwrap();
    assert_eq!(bounce.summary_seq, 3);
    let four = store.append_message(&source.id, &user("four")).unwrap();
    store.append_message(&source.id, &user("five")).unwrap();

    // Branching after the bounce: the alt take's context starts from the summary too.
    let after = store.alt_take(&source.id, &four.message.id, None).unwrap();
    assert_eq!(store.bounces(&after.id).unwrap(), vec![bounce]);
    assert_eq!(
        texts(&store.context(&after.id).unwrap()),
        ["so far: one, two", "four"]
    );
    assert_eq!(
        texts(&store.messages(&after.id).unwrap()),
        ["one", "two", "so far: one, two", "four"]
    );

    // Branching before it: no bounce yet, so the whole (short) history is the context.
    let before = store.alt_take(&source.id, &two.message.id, None).unwrap();
    assert!(store.bounces(&before.id).unwrap().is_empty());
    assert_eq!(texts(&store.context(&before.id).unwrap()), ["one", "two"]);
    assert_eq!(store.messages(&before.id).unwrap()[0], one);
}

#[test]
fn an_alt_take_is_searchable_by_exactly_what_its_source_was() {
    let store = memory();
    let source = store
        .create_take(&plain_take().with_title("Zebra crossing"))
        .unwrap();
    store
        .append_message(&source.id, &user("the quokka is plainly indexed"))
        .unwrap();
    store
        .append_message_indexed(
            &source.id,
            &user("the password is hunter2"),
            &IndexText::Custom("the password is [redacted]".into()),
        )
        .unwrap();
    let hidden = store
        .append_message_indexed(&source.id, &user("an unindexed wombat"), &IndexText::None)
        .unwrap();
    store
        .append_message(&source.id, &user("a later narwhal"))
        .unwrap();

    let alt = store
        .alt_take(&source.id, &hidden.message.id, Some("Yak shaving"))
        .unwrap();
    let ids = |query: &str| -> Vec<TakeId> {
        let mut ids: Vec<TakeId> = store
            .search(query, 10)
            .unwrap()
            .into_iter()
            .map(|entry| entry.take.id)
            .collect();
        ids.sort();
        ids
    };
    let mut both = vec![source.id.clone(), alt.id.clone()];
    both.sort();

    assert_eq!(ids("quokka"), both);
    assert_eq!(ids("redacted"), both);
    // Text that was kept out of the index for the source stays out for the copy.
    assert!(ids("hunter2").is_empty());
    assert!(ids("wombat").is_empty());
    // Messages after the branch point were not copied.
    assert_eq!(ids("narwhal"), vec![source.id.clone()]);
    // Each take is found by its own title.
    assert_eq!(ids("zebra"), vec![source.id.clone()]);
    assert_eq!(ids("yak"), vec![alt.id.clone()]);
}

#[test]
fn an_alt_take_needs_a_real_take_and_one_of_its_messages() {
    let store = memory();
    let source = new_take(&store);
    let other = new_take(&store);
    let elsewhere = store.append_message(&other.id, &user("hi")).unwrap();

    let error = store
        .alt_take(&TakeId::new(), &elsewhere.message.id, None)
        .unwrap_err();
    assert_eq!(error.code(), "no_such_take");
    let error = store
        .alt_take(&source.id, &elsewhere.message.id, None)
        .unwrap_err();
    assert_eq!(error.code(), "no_such_message");
    assert!(store.children(&source.id).unwrap().is_empty());
}

#[test]
fn a_take_before_a_message_holds_what_came_before_it_and_leaves_the_source_alone() {
    let store = memory();
    let source = new_take(&store);
    let stored: Vec<_> = ["one", "two", "three"]
        .map(|text| {
            store
                .append_message(&source.id, &recode_core::Message::user(text))
                .unwrap()
        })
        .into();
    let whole = store.messages(&source.id).unwrap();

    let back = store
        .take_before(&source.id, &stored[2].message.id)
        .unwrap();
    assert_eq!(back.kind, TakeKind::Alt);
    assert_eq!(store.messages(&back.id).unwrap(), whole[..2]);
    // Going back once more from there works the same: the messages kept their ids.
    let again = store.take_before(&back.id, &stored[1].message.id).unwrap();
    assert_eq!(store.messages(&again.id).unwrap(), whole[..1]);

    let empty = store
        .take_before(&source.id, &stored[0].message.id)
        .unwrap();
    assert_eq!(empty.kind, TakeKind::Alt);
    assert_eq!(empty.parent.unwrap().take, source.id);
    assert_eq!(
        (empty.cwd, empty.model),
        (source.cwd.clone(), source.model.clone())
    );
    assert!(store.messages(&empty.id).unwrap().is_empty());

    assert_eq!(store.messages(&source.id).unwrap(), whole);
    let elsewhere = recode_core::Message::user("not stored");
    assert!(store.take_before(&source.id, &elsewhere.id).is_err());
}
