//! A turn that is made shorter while it runs: each request is recorded as it was sent.

use super::*;

#[tokio::test]
async fn a_request_after_a_cut_in_the_middle_is_recorded_as_it_was_sent() {
    let caps = recode_core::ModelCaps {
        context_window: Some(10_000),
        tools: true,
        ..Default::default()
    };
    let read = |path: &str, tokens| {
        MockStep::tool("read_file", json!({"path": path})).with_usage(usage(tokens, 10))
    };
    let script = MockScript::new()
        .with_caps(caps)
        .step(read("a.txt", 1_000))
        .step(read("b.txt", 9_500))
        .step(read("a.txt", 2_000))
        .step(read("b.txt", 9_600))
        .step(MockStep::text("Done.").with_usage(usage(2_000, 10)));
    let bench = bench_with(MockProvider::new("mock", script));
    fs::write(bench.root.join("AGENTS.md"), "Use tabs.").unwrap();
    let (mut agent, take) = bench.agent(None).await;
    agent.set_bounce(recode_core::config::BounceSettings::default());
    let place = bench.root.parent().unwrap();
    let dirs = Dirs {
        home: bench.home.clone(),
        config: place.join("config"),
        data: place.join("data"),
        cache: place.join("cache"),
    };
    agent.load_initial_guidance(dirs).await.unwrap();
    agent.turn("Look at both", |_| {}).await.unwrap();

    let index = bench.index(&take);
    let events = events(&index);
    assert_eq!(of(&events, Kind::Cut).len(), 2);
    let (requests, sent) = (of(&events, Kind::Request), bench.provider.requests());
    assert_eq!((requests.len(), sent.len()), (5, 5));
    for (recorded, sent) in requests.iter().zip(&sent) {
        assert_eq!(told(&index, &bench.store, recorded), carried(sent));
    }
}
