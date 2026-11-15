//! The reel: listing, every filter of the query language, full-text ranking and snippets, and
//! what does and does not reach the index.

use crate::common::*;
use recode_core::{Block, Coded, Gain, Message, Origin, Part, RunId, TakeId};
use recode_store::{
    Hold, Include, IndexText, NewTake, QueryClock, ReelEntry, ReelOrder, ReelPage, ReelQuery,
    Store, StoreError, TakeKind, TakeState,
};
use serde_json::json;

#[test]
fn project_search_uses_exact_root_and_bounds_indexed_text_before_returning_it() {
    let store = memory();
    let create = |root: &str| {
        store
            .create_take(&NewTake::new(root, root, Gain::Warm, model()))
            .unwrap()
            .id
    };
    let local = create("/work/project");
    let foreign_suffix = create("/other/work/project");
    let foreign_case = create("/work/Project");
    let hidden = create("/work/project");
    let large = create("/work/project");
    store
        .append_message(&local, &user("retry useful local evidence"))
        .unwrap();
    store
        .append_message(&foreign_suffix, &user("retry foreign suffix"))
        .unwrap();
    store
        .append_message(&foreign_case, &user("retry foreign case"))
        .unwrap();
    store
        .append_message(&hidden, &user("retry hidden work"))
        .unwrap();
    store.set_shelved(&hidden, true).unwrap();
    store
        .append_message(&large, &user(&format!("retry {}", "x".repeat(4096))))
        .unwrap();
    let query = ReelQuery::parse("retry", QueryClock::utc(store.now_ms())).unwrap();
    let hits = store
        .search_project_index(&query, "/work/project", None, 10, 1024)
        .unwrap();
    assert_eq!(hits.len(), 2);
    let local_hit = hits.iter().find(|hit| hit.take == local).unwrap();
    assert_eq!(
        local_hit.indexed_text.as_deref(),
        Some("retry useful local evidence")
    );
    assert!(!local_hit.text_omitted);
    let large_hit = hits.iter().find(|hit| hit.take == large).unwrap();
    assert_eq!(large_hit.indexed_text, None);
    assert!(large_hit.text_omitted);
    assert!(!hits.iter().any(|hit| hit.take == foreign_suffix));
    assert!(!hits.iter().any(|hit| hit.take == foreign_case));
    assert!(!hits.iter().any(|hit| hit.take == hidden));
    let without_local = store
        .search_project_index(&query, "/work/project", Some(&local), 10, 1024)
        .unwrap();
    assert_eq!(without_local.len(), 1);
    assert_eq!(without_local[0].take, large);
    assert!(
        store
            .search_project_index(&query, "/work/project", None, 0, 1024)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn project_search_does_not_match_guidance_or_tool_result_index_records() {
    let store = memory();
    let take = store
        .create_take(&NewTake::new(
            "/work/project",
            "/work/project",
            Gain::Warm,
            model(),
        ))
        .unwrap()
        .id;
    store.append_message(&take, &user("publicword")).unwrap();
    store
        .append_message(&take, &Message::harness("guidanceprivate"))
        .unwrap();
    store
        .append_message_indexed(
            &take,
            &Message::tool_results(vec![Block::tool_result_text("call", "result", false)]),
            &IndexText::Custom("toolprivate".into()),
        )
        .unwrap();
    for text in [
        "guidanceprivate",
        "publicword guidanceprivate",
        "toolprivate",
        "publicword toolprivate",
    ] {
        let query = ReelQuery::parse(text, QueryClock::utc(store.now_ms())).unwrap();
        let hits = store
            .search_project_index(&query, "/work/project", None, 10, 1024)
            .unwrap();
        assert!(hits.is_empty(), "query {text:?} exposed hidden index text");
    }
    let query = ReelQuery::parse("publicword", QueryClock::utc(store.now_ms())).unwrap();
    let hits = store
        .search_project_index(&query, "/work/project", None, 10, 1024)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].indexed_text.as_deref(), Some("publicword"));
}

#[test]
fn project_search_index_text_byte_limit_is_inclusive_for_utf8() {
    let store = memory();
    let take = store
        .create_take(&NewTake::new(
            "/work/project",
            "/work/project",
            Gain::Warm,
            model(),
        ))
        .unwrap()
        .id;
    let text = format!("needle {}x", "é".repeat(508));
    assert_eq!(text.len(), 1024);
    store.append_message(&take, &user(&text)).unwrap();
    let query = ReelQuery::parse("needle", QueryClock::utc(store.now_ms())).unwrap();
    let at_limit = store
        .search_project_index(&query, "/work/project", None, 1, 1024)
        .unwrap();
    assert_eq!(at_limit[0].indexed_text.as_deref(), Some(text.as_str()));
    assert!(!at_limit[0].text_omitted);
    let below_limit = store
        .search_project_index(&query, "/work/project", None, 1, 1023)
        .unwrap();
    assert!(below_limit[0].indexed_text.is_none());
    assert!(below_limit[0].text_omitted);
}

#[test]
fn project_search_can_match_terms_across_a_title_and_conversation_message() {
    let store = memory();
    let take = store
        .create_take(
            &NewTake::new("/work/project", "/work/project", Gain::Warm, model())
                .with_title("titleword"),
        )
        .unwrap()
        .id;
    store.append_message(&take, &user("bodyword")).unwrap();
    let query = ReelQuery::parse("titleword bodyword", QueryClock::utc(store.now_ms())).unwrap();
    let hits = store
        .search_project_index(&query, "/work/project", None, 10, 1024)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].take, take);
}

/// Eight takes, one created per day from [`T0`], covering every property a filter can ask about.
struct Fixture {
    store: Store,
    clock: TestClock,
    /// "Fix the retry loop": main, /w/app, warm, tags bug + net.
    a: TakeId,
    /// "Design the parser": main, /w/tools/parser, hot, tag design, pinned.
    b: TakeId,
    /// "Old cleanup": main, /w/app/scripts, clean, shelved.
    c: TakeId,
    /// Untitled: main, /w/site, overdrive, on hold until activity.
    d: TakeId,
    /// Overdub child of `a`.
    e: TakeId,
    /// Alt take of `a` from its first message, "Second attempt".
    f: TakeId,
    /// Crosstalk child of `b`, running.
    g: TakeId,
    /// "Flaky deploy": main, in error, on hold until day 20.
    h: TakeId,
}

fn day(n: u64) -> u64 {
    T0 + n * DAY
}

fn fixture() -> Fixture {
    let (store, clock) = memory_at();
    let create = |n: u8, new: NewTake| -> TakeId {
        clock.set(day(u64::from(n)));
        store.create_take(&new.with_id(take_id(n + 1))).unwrap().id
    };

    let a = create(
        0,
        NewTake::new("/w/app", "/w/app", Gain::Warm, model())
            .with_title("Fix the retry loop")
            .with_tags(["bug", "net"]),
    );
    let first = store
        .append_message(&a, &user("the retry loop never backs off"))
        .unwrap();
    store
        .append_message(&a, &assistant("added exponential backoff to the client"))
        .unwrap();

    let b = create(
        1,
        NewTake::new("/w/tools/parser/src", "/w/tools/parser", Gain::Hot, model())
            .with_title("Design the parser")
            .with_tags(["design"]),
    );
    store
        .append_message(&b, &user("sketch a recursive descent parser"))
        .unwrap();
    store.set_pinned(&b, true).unwrap();

    let c = create(
        2,
        NewTake::new("/w/app/scripts", "/w/app", Gain::Clean, model()).with_title("Old cleanup"),
    );
    store
        .append_message(&c, &user("delete the stale branches"))
        .unwrap();
    store.set_shelved(&c, true).unwrap();

    let d = create(
        3,
        NewTake::new("/w/site", "/w/site", Gain::Overdrive, model()),
    );
    store
        .append_message(&d, &user("deploy the retry dashboard"))
        .unwrap();
    store.set_hold(&d, Some(Hold::Activity)).unwrap();

    let e = create(
        4,
        NewTake::new("/w/app", "/w/app", Gain::Warm, model()).child_of(
            TakeKind::Overdub,
            a.clone(),
            Some(first.message.id.clone()),
        ),
    );
    store
        .append_message(&e, &user("searching for retry call sites"))
        .unwrap();

    clock.set(day(5));
    let f = store
        .alt_take(&a, &first.message.id, Some("Second attempt"))
        .unwrap()
        .id;

    let g = create(
        6,
        NewTake::new("/w/tools/parser", "/w/tools/parser", Gain::Warm, model())
            .with_title("Benchmark the lexer")
            .child_of(TakeKind::Crosstalk, b.clone(), None),
    );
    store.start_run(&g, &RunId::new()).unwrap();

    let h = create(
        7,
        NewTake::new("/w/site/infra", "/w/site", Gain::Warm, model()).with_title("Flaky deploy"),
    );
    store.set_state(&h, TakeState::Error).unwrap();
    store
        .set_hold(&h, Some(Hold::Time { ms: day(20) }))
        .unwrap();

    clock.set(day(8));
    Fixture {
        store,
        clock,
        a,
        b,
        c,
        d,
        e,
        f,
        g,
        h,
    }
}

impl Fixture {
    /// The ids a query returns, in order.
    fn find(&self, query: &str) -> Vec<TakeId> {
        ids(&self.store.search(query, 50).unwrap())
    }

    /// Check a query's results, naming takes by their fixture letter so failures are readable.
    #[track_caller]
    fn expect(&self, query: &str, letters: &str) {
        let found: String = self.find(query).iter().map(|id| self.letter(id)).collect();
        assert_eq!(found, letters, "query `{query}`");
    }

    fn letter(&self, id: &TakeId) -> char {
        let all = [
            (&self.a, 'a'),
            (&self.b, 'b'),
            (&self.c, 'c'),
            (&self.d, 'd'),
            (&self.e, 'e'),
            (&self.f, 'f'),
            (&self.g, 'g'),
            (&self.h, 'h'),
        ];
        all.iter()
            .find(|(known, _)| *known == id)
            .map(|(_, letter)| *letter)
            .unwrap_or('?')
    }
}

fn ids(entries: &[ReelEntry]) -> Vec<TakeId> {
    entries.iter().map(|entry| entry.take.id.clone()).collect()
}

// -------------------------------------------------------------------------------------------
// Listing
// -------------------------------------------------------------------------------------------

#[test]
fn the_plain_reel_is_pinned_first_then_most_recently_updated() {
    let fx = fixture();
    // b is pinned. Then g (day 6), f (day 5), a (day 0). Shelved c, held d and h, and the
    // overdub e are left out.
    fx.expect("", "bgfa");

    let entries = fx
        .store
        .reel(&ReelQuery::default(), &ReelPage::default())
        .unwrap();
    assert!(entries.iter().all(|entry| entry.snippet.is_none()));
    assert!(entries.iter().all(|entry| entry.score.is_none()));
    assert_eq!(entries[0].take, fx.store.take(&fx.b).unwrap());

    // New activity moves a take up, but never above a pinned one.
    fx.clock.set(day(9));
    fx.store
        .append_message(&fx.a, &user("one more thing"))
        .unwrap();
    fx.expect("", "bagf");
}

#[test]
fn listings_can_be_paged_counted_and_reordered() {
    let fx = fixture();
    let query = ReelQuery::default();
    assert_eq!(fx.store.count(&query).unwrap(), 4);

    let page = |limit, offset| {
        ids(&fx
            .store
            .reel(
                &query,
                &ReelPage {
                    order: ReelOrder::Auto,
                    limit,
                    offset,
                },
            )
            .unwrap())
    };
    assert_eq!(page(2, 0), [fx.b.clone(), fx.g.clone()]);
    assert_eq!(page(2, 2), [fx.f.clone(), fx.a.clone()]);
    assert!(page(2, 4).is_empty());
    assert!(page(0, 0).is_empty());

    let by_creation = fx
        .store
        .reel(
            &query,
            &ReelPage {
                order: ReelOrder::Created,
                ..ReelPage::default()
            },
        )
        .unwrap();
    assert_eq!(
        ids(&by_creation),
        [fx.g.clone(), fx.f.clone(), fx.b.clone(), fx.a.clone()]
    );

    // A text search can still be listed in reel order instead of by relevance.
    let retry = ReelQuery::parse("retry", QueryClock::utc(day(8))).unwrap();
    let recent = fx
        .store
        .reel(
            &retry,
            &ReelPage {
                order: ReelOrder::Recent,
                ..ReelPage::default()
            },
        )
        .unwrap();
    assert_eq!(ids(&recent), [fx.f.clone(), fx.a.clone()]);
    assert!(recent.iter().all(|entry| entry.snippet.is_some()));
    assert_eq!(fx.store.count(&retry).unwrap(), 2);
}

// -------------------------------------------------------------------------------------------
// Filters
// -------------------------------------------------------------------------------------------

#[test]
fn shelved_takes_are_hidden_unless_asked_for() {
    let fx = fixture();
    fx.expect("shelved:no", "bgfa");
    fx.expect("shelved:yes", "c");
    fx.expect("archived:yes", "c");
    fx.expect("shelved:any", "bgfca");
    // Shelved takes do not turn up in a text search either, unless asked for.
    fx.expect("stale", "");
    fx.expect("stale shelved:yes", "c");
    fx.expect("stale shelved:any", "c");
}

#[test]
fn takes_on_hold_are_hidden_until_the_hold_ends() {
    let fx = fixture();
    fx.expect("held:no", "bgfa");
    fx.expect("held:yes", "hd");
    fx.expect("snoozed:yes", "hd");
    fx.expect("held:any", "bhgfda");

    // h is held until day 20. On day 21 it is back without anyone touching it.
    fx.clock.set(day(21));
    fx.expect("", "bhgfa");
    fx.expect("held:yes", "d");

    // d is held until it needs the person. A turn ending is that.
    let run = RunId::new();
    fx.store.start_run(&fx.d, &run).unwrap();
    fx.expect("held:yes", "d");
    fx.clock.set(day(22));
    fx.store
        .end_run(
            &run,
            &recode_store::RunOutcome::Finished {
                stop: recode_core::StopReason::EndTurn,
            },
        )
        .unwrap();
    fx.expect("held:yes", "");
    fx.expect("", "bdhgfa");
}

#[test]
fn tag_filters_must_all_match() {
    let fx = fixture();
    // The alt take f inherited a's tags.
    fx.expect("tag:bug", "fa");
    fx.expect("tag:BUG", "fa");
    fx.expect("label:bug", "fa");
    fx.expect("tag:bug tag:net", "fa");
    fx.expect("tag:design", "b");
    fx.expect("tag:bug tag:design", "");
    fx.expect("tag:nothing-has-this", "");

    fx.store.remove_tag(&fx.f, "net").unwrap();
    fx.expect("tag:bug tag:net", "a");
}

#[test]
fn repo_matches_the_end_of_the_project_root_on_whole_components() {
    let fx = fixture();
    fx.expect("repo:app", "fa");
    fx.expect("repo:w/app", "fa");
    fx.expect("repo:/w/app", "fa");
    fx.expect("repo:APP/", "fa");
    fx.expect("repo:parser", "bg");
    fx.expect("repo:tools/parser", "bg");
    // Not a whole component, and not a prefix.
    fx.expect("repo:pp", "");
    fx.expect("repo:arser", "");
    fx.expect("repo:tools", "");
    fx.expect("repo:/w", "");
    // Several repos: either.
    fx.expect("repo:app repo:parser", "bgfa");
    fx.expect("repo:site held:any", "hd");
    fx.expect("repo:app shelved:any kind:any", "feca");
}

#[test]
fn dir_matches_a_directory_and_everything_inside_it() {
    let fx = fixture();
    // Absolute: that directory or below.
    fx.expect("dir:/w/app", "fa");
    fx.expect("dir:/w/app/", "fa");
    fx.expect("dir:/w/app shelved:any", "fca");
    fx.expect("dir:/w/app/scripts shelved:any", "c");
    fx.expect("dir:/w/tools", "bg");
    fx.expect("dir:/w/tools/parser/src", "b");
    fx.expect("dir:/W/Tools", "bg");
    fx.expect("dir:/w/ap", "");
    fx.expect("dir:/w/app/src", "");
    fx.expect("dir:/", "bgfa");
    // Relative: the working directory ends with it.
    fx.expect("dir:src", "b");
    fx.expect("dir:parser/src", "b");
    fx.expect("dir:parser", "g");
    fx.expect("dir:rc", "");
    fx.expect("dir:infra held:any", "h");
    fx.expect("dir:src dir:/w/app", "bfa");
    fx.expect(r#"dir:"/w/tools/parser""#, "bg");
}

#[test]
fn gain_state_and_kind_accept_any_of_the_values_given() {
    let fx = fixture();
    fx.expect("gain:hot", "b");
    fx.expect("gain:warm", "gfa");
    fx.expect("gain:high", "b");
    fx.expect("gain:hot gain:clean shelved:any", "bc");
    fx.expect("gain:overdrive", "");
    fx.expect("gain:overdrive held:any", "d");

    fx.expect("state:running", "g");
    fx.expect("state:idle", "bfa");
    fx.expect("state:error", "");
    fx.expect("state:error held:any", "h");
    fx.expect("state:running state:error held:any", "hg");
    fx.expect("state:waiting", "");

    fx.expect("kind:main", "ba");
    fx.expect("kind:alt", "f");
    fx.expect("kind:crosstalk", "g");
    fx.expect("kind:splice", "");
    // Overdubs only show when asked for.
    fx.expect("kind:overdub", "e");
    fx.expect("kind:alt kind:overdub", "fe");
    fx.expect("kind:any", "bgfea");
    // By relevance: a has the word in its title; the overdub's message is shorter than the
    // alt take's copy of a's first message, so it ranks a little higher.
    fx.expect("retry", "af");
    fx.expect("retry kind:any", "aef");
}

#[test]
fn id_and_parent_match_the_start_of_an_id() {
    let fx = fixture();
    let (a, e) = (fx.a.as_str(), fx.e.as_str());
    fx.expect(&format!("id:{a}"), "a");
    fx.expect(&format!("id:{}", &a[3..]), "a");
    fx.expect(&format!("id:{}", a.to_ascii_uppercase()), "a");
    // Asking for a take by id finds it even if it is an overdub...
    fx.expect(&format!("id:{e}"), "e");
    // ...but not if it is shelved or held, unless that is asked for too.
    fx.expect(&format!("id:{}", fx.c), "");
    fx.expect(&format!("id:{} shelved:any", fx.c), "c");
    fx.expect(&format!("id:{} id:{}", fx.a, fx.b), "ba");
    // The fixture's own ids all start with zeros; the alt take's id is from the real clock.
    fx.expect("id:tk_000000", "bgea");
    fx.expect("id:tk_7zzz", "");

    // Children of a: the alt take and the overdub.
    fx.expect(&format!("parent:{a}"), "fe");
    fx.expect(&format!("parent:{}", &a[3..]), "fe");
    fx.expect(&format!("parent:{} kind:alt", fx.a), "f");
    fx.expect(&format!("parent:{}", fx.b), "g");
    fx.expect(&format!("parent:{}", fx.g), "");
    fx.expect("parent:tk_000000", "gfe");
}

#[test]
fn pinned_filters_either_way() {
    let fx = fixture();
    fx.expect("pinned:yes", "b");
    fx.expect("pinned:no", "gfa");
    fx.expect("pinned:true shelved:any held:any", "b");
}

#[test]
fn after_and_before_compare_the_creation_time() {
    let fx = fixture();
    // a was created on 2026-11-10 at noon UTC, b on the 11th, and so on.
    fx.expect("before:2026-11-11", "a");
    fx.expect("after:2026-11-11 before:2026-11-12", "b");
    fx.expect("after:2026-11-15", "gf");
    fx.expect(
        "after:2026-11-10T12:00:00Z before:2026-11-10T12:00:01Z",
        "a",
    );
    fx.expect("before:2026-11-10T12:00:00Z", "");
    fx.expect("after:2026-11-12 shelved:any held:any kind:any", "hgfedc");
    // Relative to now, which is day 8 at noon: three days ago is exactly when f was created.
    fx.expect("after:3d", "gf");
    fx.expect("after:71h", "g");
    // A week ago is exactly when b was created, and `before` leaves that instant out.
    fx.expect("before:1w", "a");
    fx.expect("before:6d", "ba");
    fx.expect("after:today", "");
    fx.expect("after:yesterday held:any", "h");
    fx.expect("after:2026-12-01", "");

    // The same date means a different instant to someone in another zone.
    let tokyo = QueryClock {
        now_ms: day(8),
        utc_offset_seconds: 9 * 3600,
    };
    // 2026-11-10T21:00+09:00 is noon UTC: exactly a's creation, and `before` is exclusive.
    let query = ReelQuery::parse("before:2026-11-10T21:00", tokyo).unwrap();
    assert!(
        fx.store
            .reel(&query, &ReelPage::default())
            .unwrap()
            .is_empty()
    );
    let query = ReelQuery::parse("before:2026-11-10T21:01", tokyo).unwrap();
    assert_eq!(
        ids(&fx.store.reel(&query, &ReelPage::default()).unwrap()),
        std::slice::from_ref(&fx.a)
    );
}

#[test]
fn filters_and_text_combine() {
    let fx = fixture();
    fx.expect("retry tag:bug gain:warm", "af");
    fx.expect("retry kind:alt", "f");
    fx.expect("retry repo:site held:any", "d");
    fx.expect("parser pinned:yes", "b");
    fx.expect("parser pinned:no", "");
    fx.expect("retry after:2026-11-14", "f");
}

#[test]
fn a_query_built_in_code_works_like_a_parsed_one() {
    let fx = fixture();
    let query = ReelQuery {
        gains: vec![Gain::Warm],
        states: vec![TakeState::Running, TakeState::Error],
        held: Include::Any,
        ..ReelQuery::default()
    };
    assert_eq!(
        ids(&fx.store.reel(&query, &ReelPage::default()).unwrap()),
        [fx.h.clone(), fx.g.clone()]
    );
}

#[test]
fn a_query_that_does_not_parse_is_an_error_not_an_empty_result() {
    let fx = fixture();
    let cases = [
        ("tga:bug", "query_unknown_filter"),
        ("gain:loud", "query_bad_value"),
        ("after:soon", "query_bad_date"),
        ("pinned:yes pinned:no", "query_duplicate_filter"),
        ("tag:", "query_empty_value"),
        ("\"unclosed", "query_unterminated_quote"),
        ("***", "query_empty_term"),
    ];
    for (query, code) in cases {
        let error = fx.store.search(query, 10).unwrap_err();
        assert!(matches!(error, StoreError::Query(_)), "{query}: {error:?}");
        assert_eq!(error.code(), code, "{query}");
        assert!(!error.retryable());
    }
}

// -------------------------------------------------------------------------------------------
// Full text
// -------------------------------------------------------------------------------------------

/// A store with enough unrelated takes that a search word is rare, as BM25 needs.
fn library() -> Store {
    let store = memory();
    let filler = [
        "notes about the build cache and its eviction policy",
        "why the linter disagrees with the formatter",
        "a walk through the release checklist",
        "migrating the settings file to the new layout",
        "how the booth confines a command",
        "ideas for a faster code search",
        "tidying the continuous integration matrix",
        "which fonts the terminal can draw",
    ];
    for text in filler {
        let take = new_take(&store);
        store.append_message(&take.id, &user(text)).unwrap();
    }
    store
}

#[test]
fn a_hit_in_a_title_outranks_a_hit_in_a_message() {
    let store = library();
    let in_passing = new_take(&store);
    store
        .append_message(
            &in_passing.id,
            &user(
                "today I looked at many things: the build, the docs, the tests, the tokenizer \
                 once, the release notes, the changelog and a long list of small chores that \
                 had been piling up for weeks",
            ),
        )
        .unwrap();
    let in_title = store
        .create_take(&plain_take().with_title("Tokenizer rewrite"))
        .unwrap();
    store
        .append_message(&in_title.id, &user("let us begin"))
        .unwrap();
    let dense = new_take(&store);
    store
        .append_message(&dense.id, &user("tokenizer tokenizer tokenizer"))
        .unwrap();

    let found = store.search("tokenizer", 10).unwrap();
    assert_eq!(
        ids(&found),
        [in_title.id.clone(), dense.id.clone(), in_passing.id.clone()]
    );
    // Lower is better, and the scores are in the order returned.
    let scores: Vec<f64> = found.iter().map(|entry| entry.score.unwrap()).collect();
    assert!(scores[0] < scores[1] && scores[1] < scores[2], "{scores:?}");
}

#[test]
fn snippets_show_the_match_and_where_it_is() {
    let store = library();
    let take = store
        .create_take(&plain_take().with_title("Scheduler notes"))
        .unwrap();
    store
        .append_message(&take.id, &user("first, some context"))
        .unwrap();
    let hit = store
        .append_message(
            &take.id,
            &assistant(
                "The queue drains slowly because every worker waits on the same mutex.\n\n\
                 Splitting the lock per shard removes the contention, and the throughput \
                 doubles in the benchmark we ran on the staging cluster last night after the \
                 nightly import job had finished and the machines were otherwise idle.",
            ),
        )
        .unwrap();

    // A hit in a message: the excerpt is around the word, on one line, and says which message.
    let found = store.search("mutex", 10).unwrap();
    assert_eq!(found.len(), 1);
    let snippet = found[0].snippet.as_ref().unwrap();
    assert_eq!(snippet.seq, Some(2));
    assert_eq!(snippet.message, Some(hit.message.id.clone()));
    assert!(
        snippet.text.contains("waits on the same mutex."),
        "{snippet:?}"
    );
    assert!(!snippet.text.contains('\n'));
    assert!(
        snippet.text.len() < hit.message.text().len(),
        "it is an excerpt"
    );
    assert!(snippet.text.ends_with('…'), "{snippet:?}");
    assert_eq!(snippet.highlights.len(), 1);
    let (start, end) = snippet.highlights[0];
    assert_eq!(&snippet.text[start..end], "mutex");

    // A hit in the title: the excerpt is the title, and there is no message to point at.
    let found = store.search("scheduler", 10).unwrap();
    let snippet = found[0].snippet.as_ref().unwrap();
    assert_eq!(snippet.text, "Scheduler notes");
    assert_eq!(snippet.seq, None);
    assert_eq!(snippet.message, None);
    assert_eq!(snippet.highlights, vec![(0, 9)]);

    // Several words: each match is marked.
    let found = store.search("lock shard", 10).unwrap();
    let snippet = found[0].snippet.as_ref().unwrap();
    let marked: Vec<&str> = snippet
        .highlights
        .iter()
        .map(|(start, end)| &snippet.text[*start..*end])
        .collect();
    assert_eq!(marked, ["lock", "shard"]);
}

#[test]
fn every_word_must_appear_somewhere_in_the_take() {
    let store = library();
    let both = new_take(&store);
    store
        .append_message(&both.id, &user("the albatross landed"))
        .unwrap();
    store
        .append_message(&both.id, &assistant("then the pelican left"))
        .unwrap();
    let one = new_take(&store);
    store
        .append_message(&one.id, &user("an albatross, alone"))
        .unwrap();
    let titled = store
        .create_take(&plain_take().with_title("Pelican watch"))
        .unwrap();
    store
        .append_message(&titled.id, &user("no albatross today"))
        .unwrap();

    // The words may be in different messages, or one in the title and one in a message.
    let mut found = ids(&store.search("albatross pelican", 10).unwrap());
    found.sort();
    let mut expected = vec![both.id.clone(), titled.id.clone()];
    expected.sort();
    assert_eq!(found, expected);

    assert_eq!(store.search("albatross", 10).unwrap().len(), 3);
    assert!(store.search("albatross flamingo", 10).unwrap().is_empty());
    assert_eq!(
        store
            .count(&ReelQuery::parse("albatross pelican", QueryClock::utc(0)).unwrap())
            .unwrap(),
        2
    );
}

#[test]
fn phrases_prefixes_case_and_accents() {
    let store = library();
    let take = new_take(&store);
    store
        .append_message(
            &take.id,
            &user("Added Exponential Backoff to the café's snake_case helper"),
        )
        .unwrap();
    let only = |query: &str| ids(&store.search(query, 10).unwrap()) == [take.id.clone()];
    let none = |query: &str| store.search(query, 10).unwrap().is_empty();

    // A phrase is those words, adjacent, in that order.
    assert!(only(r#""exponential backoff""#));
    assert!(none(r#""backoff exponential""#));
    assert!(none(r#""exponential helper""#));
    assert!(only("backoff exponential"));
    // Whole words, unless a prefix is asked for.
    assert!(none("expon"));
    assert!(only("expon*"));
    assert!(only("EXPONENTIAL"));
    // Accents are ignored both ways.
    assert!(only("cafe"));
    assert!(only("café"));
    // Punctuation separates words.
    assert!(only("snake_case"));
    assert!(only("snake"));
    assert!(only(r#""snake case""#));
}

#[test]
fn nothing_a_person_types_is_read_as_search_syntax() {
    let store = library();
    let take = new_take(&store);
    store
        .append_message(&take.id, &user("AND OR NOT NEAR are just words here"))
        .unwrap();

    for query in [
        "AND",
        "OR",
        "NOT",
        "NEAR",
        "AND OR NOT",
        "NEAR(a",
        "a\"b",
        "(words",
        "words)",
        "^words",
        "wo-rds",
        "+words",
        "{body}",
        r#""body : words""#,
        r#""title:words""#,
        "words*",
        "*words",
        "c++",
        "x'; DROP TABLE takes;",
    ] {
        let result = store.search(query, 10);
        assert!(result.is_ok(), "`{query}` failed: {:?}", result.err());
    }
    // They are searched for as the plain words they are.
    assert!(ids(&store.search("AND", 10).unwrap()).contains(&take.id));
    let just_this_take = std::slice::from_ref(&take.id);
    assert_eq!(ids(&store.search("NEAR", 10).unwrap()), just_this_take);
    assert_eq!(ids(&store.search("NOT NEAR", 10).unwrap()), just_this_take);
    assert!(store.take(&take.id).is_ok());
}

#[test]
fn retitling_reindexes_the_title() {
    let store = library();
    let take = new_take(&store);
    store.append_message(&take.id, &user("hello")).unwrap();

    store.set_title(&take.id, "Gazelle sprint").unwrap();
    assert_eq!(store.search("gazelle", 10).unwrap().len(), 1);

    store.set_title(&take.id, "Tortoise crawl").unwrap();
    assert!(store.search("gazelle", 10).unwrap().is_empty());
    assert_eq!(store.search("tortoise", 10).unwrap().len(), 1);

    store.set_title(&take.id, "").unwrap();
    assert!(store.search("tortoise", 10).unwrap().is_empty());
    assert_eq!(store.search("hello", 10).unwrap().len(), 1);
}

// -------------------------------------------------------------------------------------------
// What reaches the index
// -------------------------------------------------------------------------------------------

/// Everything the full-text index holds, straight from the file.
fn indexed(path: &std::path::Path) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut statement = conn
        .prepare("SELECT title, body FROM search ORDER BY rowid")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

#[test]
fn only_message_text_is_indexed_never_reasoning_tool_traffic_or_the_raw_reply() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    let take = store
        .create_take(&plain_take().with_title("Rotate the keys"))
        .unwrap();

    let mut reply = Message::assistant(vec![
        Block::Thinking {
            text: "the key is sk-thinking-AAAA1111".into(),
        },
        Block::text("I will read the config."),
        Block::ToolCall {
            id: "c1".into(),
            name: "execute_command".into(),
            input: json!({"command": "curl -H 'Authorization: sk-input-BBBB2222'"}),
        },
        Block::Opaque {
            family: "anthropic".into(),
            raw: json!({"secret": "sk-opaque-CCCC3333"}),
        },
    ]);
    reply.origin = Some(Origin {
        family: "anthropic".into(),
        model: "claude-opus-5-5".into(),
        wire: json!([{"type": "text", "text": "sk-wire-DDDD4444"}]),
    });
    store.append_message(&take.id, &reply).unwrap();
    store
        .append_message(
            &take.id,
            &Message::tool_results(vec![Block::ToolResult {
                call_id: "c1".into(),
                is_error: false,
                parts: vec![Part::text("API_KEY=sk-result-EEEE5555")],
            }]),
        )
        .unwrap();

    // The index holds the title and the one text block, word for word, and nothing else. The
    // tool-results message has no text of its own, so it has no entry at all.
    assert_eq!(
        indexed(&path),
        vec![
            ("Rotate the keys".to_string(), String::new()),
            (String::new(), "I will read the config.".to_string()),
        ]
    );
    for secret in [
        "AAAA1111",
        "BBBB2222",
        "CCCC3333",
        "DDDD4444",
        "EEEE5555",
        "sk",
        "Authorization",
        "API_KEY",
        "curl",
    ] {
        assert!(
            store.search(secret, 10).unwrap().is_empty(),
            "`{secret}` reached the index"
        );
    }
    assert_eq!(store.search("config", 10).unwrap().len(), 1);

    // The messages themselves are stored whole; only the index is narrow.
    let stored = store.messages(&take.id).unwrap();
    assert_eq!(stored[0].message.blocks, reply.blocks);
    assert_eq!(stored[0].message.origin, reply.origin);
}

#[test]
fn the_caller_can_say_exactly_what_is_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recode.db");
    let store = open(&path);
    let take = new_take(&store);

    let redacted = "my token is [REDACTED:api_key] ok";
    store
        .append_message_indexed(
            &take.id,
            &user("my token is sk-live-FFFF6666 ok"),
            &IndexText::Custom(redacted.into()),
        )
        .unwrap();
    store
        .append_message_indexed(
            &take.id,
            &user("off the record: GGGG7777"),
            &IndexText::None,
        )
        .unwrap();
    store
        .append_message_indexed(&take.id, &user("on the record"), &IndexText::Default)
        .unwrap();
    store
        .append_message_indexed(
            &take.id,
            &user("blank index"),
            &IndexText::Custom("  ".into()),
        )
        .unwrap();

    // Exactly the text that was given, byte for byte.
    assert_eq!(
        indexed(&path),
        vec![
            (String::new(), redacted.to_string()),
            (String::new(), "on the record".to_string()),
        ]
    );
    assert!(store.search("FFFF6666", 10).unwrap().is_empty());
    assert!(store.search("GGGG7777", 10).unwrap().is_empty());
    assert!(store.search("blank", 10).unwrap().is_empty());
    let found = store.search("redacted", 10).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].snippet.as_ref().unwrap().text, redacted);
    assert_eq!(found[0].snippet.as_ref().unwrap().seq, Some(1));

    // The stored message is the original; redacting it was the caller's choice for the index.
    assert_eq!(
        store.messages(&take.id).unwrap()[0].message.text(),
        "my token is sk-live-FFFF6666 ok"
    );
}
