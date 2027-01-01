//! The provider's own web search under a spend ceiling, and a search that takes a break.

use async_trait::async_trait;
use futures_util::StreamExt;
use recode_agent::budget::{RunBudget, RunLimits, SERVER_TOOL_USES_UNDER_A_CEILING};
use recode_agent::{Agent, Update};
use recode_core::content::Block;
use recode_core::model::Price;
use recode_core::{
    CancellationToken, EventStream, LlmError, ModelCaps, ModelRequest, Provider, ServerTool,
    StopReason, StreamEvent, Usage,
};
use recode_llm::caps::WEB_SEARCH_FEE_MICRO_USD;
use recode_llm::{MockProvider, MockScript, MockStep};
use serde_json::json;
use std::sync::Arc;

/// $1 a million tokens in, $2 out.
const PRICE: Price = Price {
    input: 1_000_000,
    output: 2_000_000,
    cache_read: 0,
    cache_write: 1_000_000,
};
const WINDOW: u64 = 100_000;
/// The fee, and the window read once more.
const EACH: u64 = WEB_SEARCH_FEE_MICRO_USD + 100_000;
const MOST: u64 = SERVER_TOOL_USES_UNDER_A_CEILING as u64;
/// Above what the request itself and its reply can cost here, and below the cost of a search.
const REQUEST: u64 = 90_000;

fn provider(window: Option<u64>, steps: Vec<MockStep>) -> Arc<MockProvider> {
    let caps = ModelCaps {
        context_window: window,
        ..ModelCaps::default()
    };
    provider_with(caps, steps)
}

fn provider_with(caps: ModelCaps, steps: Vec<MockStep>) -> Arc<MockProvider> {
    let mut script = MockScript::new().with_caps(ModelCaps {
        price: Some(PRICE),
        ..caps
    });
    script.steps = steps;
    Arc::new(MockProvider::new("mock", script))
}

fn said(text: &str) -> MockStep {
    MockStep::text(text).with_usage(Usage {
        input: Some(100),
        output: Some(100),
        ..Usage::default()
    })
}

struct Place {
    dir: tempfile::TempDir,
    agent: Agent,
}

fn agent(provider: Arc<dyn Provider>, ceiling: Option<u64>) -> Place {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(provider, "model", dir.path(), dir.path()).unwrap();
    agent.set_server_tools(vec![ServerTool::WebSearch { max_uses: None }]);
    if ceiling.is_some() {
        let limits = RunLimits {
            max_requests: 10,
            output_per_request: 100,
            max_requested_output: None,
        };
        let budget = RunBudget::new(limits).unwrap().with_spend_limit(ceiling);
        agent.set_budget(Arc::new(budget.unwrap()));
    }
    Place { dir, agent }
}

async fn turn(place: &mut Place) -> (Result<(), String>, Vec<String>) {
    let mut notices = Vec::new();
    let done = place
        .agent
        .turn("Search", |update| {
            if let Update::Notice(text) = update {
                notices.push(text.to_string());
            }
        })
        .await;
    assert!(place.dir.path().exists());
    (done.map(drop).map_err(|error| error.to_string()), notices)
}

fn searches(provider: &MockProvider, request: usize) -> Option<Option<u32>> {
    let request = &provider.requests()[request];
    request.server_tools.first().map(|tool| match tool {
        ServerTool::WebSearch { max_uses }
        | ServerTool::WebFetch { max_uses }
        | ServerTool::Clock { max_uses } => *max_uses,
    })
}

#[tokio::test]
async fn a_request_offers_only_the_searches_that_fit_under_the_ceiling() {
    for (ceiling, offered) in [
        (None, Some(None)),
        (
            Some(REQUEST + MOST * EACH),
            Some(Some(SERVER_TOOL_USES_UNDER_A_CEILING)),
        ),
        (Some(REQUEST + EACH), Some(Some(1))),
        (Some(REQUEST), None),
    ] {
        let provider = provider(Some(WINDOW), vec![said("Done.")]);
        let mut place = agent(provider.clone(), ceiling);
        let (done, notices) = turn(&mut place).await;
        done.unwrap();
        assert_eq!(searches(&provider, 0), offered, "{ceiling:?}");
        let told = notices.iter().filter(|text| text.contains("web search"));
        assert_eq!(told.count(), usize::from(offered.is_none()), "{notices:?}");
    }
}

#[tokio::test]
async fn a_model_with_an_unknown_window_is_not_offered_search_under_a_ceiling() {
    let provider = provider(None, vec![said("Done.")]);
    let mut place = agent(provider.clone(), Some(100 * EACH));
    let (done, notices) = turn(&mut place).await;
    done.unwrap();
    assert_eq!(searches(&provider, 0), None);
    let told = notices.iter().find(|text| text.contains("web search"));
    let told = told.expect("the person is told");
    assert!(
        !told.contains("higher ceiling"),
        "no ceiling is high enough: {told}"
    );
}

/// A ChatGPT plan takes no limit on searches, so nothing would keep a request under the ceiling.
#[tokio::test]
async fn a_connection_that_cannot_limit_searches_offers_none_under_a_ceiling() {
    let caps = || ModelCaps {
        context_window: Some(WINDOW),
        ignores_search_cap: true,
        ..ModelCaps::default()
    };
    let provider = provider_with(caps(), vec![said("Done.")]);
    let mut place = agent(provider.clone(), Some(100 * EACH));
    let (done, notices) = turn(&mut place).await;
    done.unwrap();
    assert_eq!(searches(&provider, 0), None);
    let told = notices.iter().find(|text| text.contains("web search"));
    let told = told.expect("the person is told");
    assert!(
        told.contains("connection") && !told.contains("higher ceiling"),
        "{told}"
    );

    let provider = provider_with(caps(), vec![said("Done.")]);
    let mut place = agent(provider.clone(), None);
    turn(&mut place).await.0.unwrap();
    assert_eq!(
        searches(&provider, 0),
        Some(None),
        "without a ceiling it stays"
    );
}

#[tokio::test]
async fn that_search_is_off_is_said_once() {
    let steps = vec![
        MockStep::tool("list_files", json!({"path": "."})).with_usage(Usage {
            input: Some(100),
            output: Some(100),
            ..Usage::default()
        }),
        said("Done."),
    ];
    let provider = provider(Some(WINDOW), steps);
    let mut place = agent(provider.clone(), Some(REQUEST));
    let (done, notices) = turn(&mut place).await;
    done.unwrap();
    assert_eq!(provider.request_count(), 2);
    let told = notices.iter().filter(|text| text.contains("web search"));
    assert_eq!(told.count(), 1, "{notices:?}");
}

/// Its first reply stops with a search under way, as Anthropic's do when a search takes long.
struct Pausing {
    inner: Arc<MockProvider>,
}

#[async_trait]
impl Provider for Pausing {
    fn family(&self) -> &'static str {
        self.inner.family()
    }
    fn connection(&self) -> &str {
        self.inner.connection()
    }
    fn caps(&self, model: &str) -> ModelCaps {
        self.inner.caps(model)
    }
    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        let first = self.inner.request_count() == 0;
        let events = self.inner.stream(request, cancel).await?;
        let pause = move |event| match event {
            StreamEvent::Done { mut completion } if first => {
                completion.message.blocks = vec![Block::Opaque {
                    family: "anthropic".into(),
                    raw: json!({"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}}),
                }];
                completion.stop = StopReason::PauseTurn;
                StreamEvent::Done { completion }
            }
            other => other,
        };
        Ok(Box::pin(events.map(move |event| event.map(pause))))
    }
}

fn pausing(steps: Vec<MockStep>, ceiling: Option<u64>) -> (Arc<MockProvider>, Place) {
    let inner = provider(Some(WINDOW), steps);
    let provider = Arc::new(Pausing {
        inner: inner.clone(),
    });
    (inner, agent(provider, ceiling))
}

#[tokio::test]
async fn a_search_that_takes_a_break_goes_on() {
    let (provider, mut place) = pausing(vec![said("..."), said("Found it.")], None);
    let (done, _) = turn(&mut place).await;
    done.unwrap();
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    // Sent back as it was, with nothing after it.
    let last = requests[1].messages.last().unwrap();
    assert!(
        matches!(last.blocks[..], [Block::Opaque { .. }]),
        "{last:?}"
    );
}

#[tokio::test]
async fn a_search_under_way_is_never_left_without_its_tool() {
    // The first request leaves room for another one, but not for another one that searches.
    let dear = said("...").with_usage(Usage {
        input: Some(100_000),
        output: Some(100),
        ..Usage::default()
    });
    let steps = vec![dear, said("Not sent.")];
    let (provider, mut place) = pausing(steps, Some(REQUEST + EACH));
    let (done, _) = turn(&mut place).await;
    let error = done.unwrap_err();
    assert!(error.contains("spend ceiling"), "{error}");
    assert_eq!(provider.request_count(), 1);
}
