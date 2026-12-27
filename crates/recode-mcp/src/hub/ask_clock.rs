//! Time the person spends on a question, which a call's timeout leaves out.

use crate::client::Asker;
use async_trait::async_trait;
use recode_core::{Answer, Question};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::time::Instant;

/// Counts the time spent inside questions to the person, so the call timeout can leave it out.
#[derive(Default)]
pub(super) struct AskClock {
    asking: AtomicUsize,
    waited_ms: AtomicU64,
}

impl AskClock {
    pub(super) fn asking(&self) -> bool {
        self.asking.load(Ordering::SeqCst) > 0
    }

    pub(super) fn take_waited(&self) -> Duration {
        Duration::from_millis(self.waited_ms.swap(0, Ordering::SeqCst))
    }
}

pub(super) struct ClockedAsker {
    pub(super) inner: Arc<dyn Asker>,
    pub(super) clock: Arc<AskClock>,
}

struct Asking<'a> {
    clock: &'a AskClock,
    since: Instant,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        // Also runs when the question is abandoned because the call was cancelled.
        self.clock
            .waited_ms
            .fetch_add(self.since.elapsed().as_millis() as u64, Ordering::SeqCst);
        self.clock.asking.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Asker for ClockedAsker {
    async fn ask(&self, question: Question) -> Answer {
        self.clock.asking.fetch_add(1, Ordering::SeqCst);
        let _asking = Asking {
            clock: &self.clock,
            since: Instant::now(),
        };
        self.inner.ask(question).await
    }
}
