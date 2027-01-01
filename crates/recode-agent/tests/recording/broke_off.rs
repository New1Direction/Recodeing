//! What a recording has of a turn that broke off, and of the one that went on after it.

use super::*;
use recode_debugger::event::Lane;

#[tokio::test]
async fn what_an_answer_had_said_before_it_broke_off_is_the_agents() {
    let half = MockStep {
        error: Some(MockError {
            mid_stream: true,
            ..MockError::code("network_error")
        }),
        ..MockStep::text("The first words. And here are many more words.").in_chunks(6)
    };
    let bench = bench(vec![half, MockStep::text("Another answer.")]);
    let (mut agent, take) = bench.agent(None).await;
    agent.set_stream_deltas(true);
    agent.turn("Go", |_| {}).await.unwrap_err();
    agent.turn("Go on", |_| {}).await.unwrap();

    let index = bench.index(&take);
    let events = events(&index);
    let said = of(&events, Kind::Message);
    let said = said.iter().filter(|event| event.name != "harness");
    let who: Vec<_> = said.map(|event| (event.lane, &*event.name)).collect();
    let wanted = [
        (Lane::You, "normal"),
        (Lane::Agent, "unfinished_reply"),
        (Lane::You, "normal"),
    ];
    assert_eq!(who, wanted);

    // The next request had it as what the model had said.
    let last = of(&events, Kind::Request)[1];
    assert_eq!(
        told(&index, &bench.store, last),
        carried(&bench.provider.requests()[1])
    );
    let sorts: Vec<Sort> = sent_with(&index, &bench.store, last)
        .iter()
        .map(|sent| sent.sort)
        .collect();
    assert_eq!(sorts.last(), Some(&Sort::You), "{sorts:?}");
    assert_eq!(sorts.iter().filter(|sort| **sort == Sort::Reply).count(), 1);
}
