//! A turn in persistent mode keeps the Mac awake, and no longer. This is alone in its program, because it looks at the
//! programs that this one started.
#![cfg(target_os = "macos")]

use async_trait::async_trait;
use recode_agent::Agent;
use recode_core::{
    CancellationToken, Effort, EventStream, LlmError, ModelCaps, ModelRequest, Provider,
};
use recode_llm::{MockProvider, MockScript, MockStep};
use std::process::Command;
use std::sync::{Arc, Mutex};

/// How many `caffeinate` this program has running.
fn running() -> usize {
    let me = std::process::id().to_string();
    let found = Command::new("/usr/bin/pgrep")
        .args(["-P", &me, "-x", "caffeinate"])
        .output()
        .unwrap();
    String::from_utf8(found.stdout).unwrap().lines().count()
}

/// Looks each time it is asked for a reply.
struct Looks {
    script: MockProvider,
    seen: Mutex<Vec<usize>>,
}

#[async_trait]
impl Provider for Looks {
    fn connection(&self) -> &str {
        self.script.connection()
    }

    fn family(&self) -> &'static str {
        self.script.family()
    }

    fn caps(&self, model: &str) -> ModelCaps {
        self.script.caps(model)
    }

    async fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<EventStream, LlmError> {
        self.seen.lock().unwrap().push(running());
        self.script.stream(request, cancel).await
    }
}

#[tokio::test]
async fn the_mac_stays_awake_for_as_long_as_the_turn() {
    let caps = ModelCaps {
        efforts: vec![Effort::High, Effort::Persistent],
        ..ModelCaps::default()
    };
    let list = || MockStep::tool("list_files", serde_json::json!({"path": "."}));
    let script = MockScript::new()
        .with_caps(caps)
        .step(MockStep::text("One."))
        .step(list())
        .step(MockStep::text("Two."));
    let provider = Arc::new(Looks {
        script: MockProvider::new("mock", script),
        seen: Mutex::default(),
    });
    let dir = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(provider.clone(), "astra", dir.path(), dir.path()).unwrap();
    agent.set_effort(Some(Effort::High));
    agent.turn("go", |_| {}).await.unwrap();
    agent.set_effort(Some(Effort::Persistent));
    agent.turn("go on", |_| {}).await.unwrap();
    assert_eq!(*provider.seen.lock().unwrap(), [0, 1, 1]);
    assert_eq!(running(), 0);
}
