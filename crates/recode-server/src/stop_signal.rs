//! A person's wish that a run ends, for everyone who works on it.

use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

#[derive(Default)]
pub(crate) struct StopSignal {
    asked: AtomicBool,
    told: Notify,
}

impl StopSignal {
    pub(crate) fn stop(&self) {
        self.asked.store(true, Ordering::SeqCst);
        self.told.notify_waiters();
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Waits until the run is stopped. A stop that came before is not missed.
    pub(crate) async fn stopped(&self) {
        // Before the look at the flag: only those who wait by then are told.
        let told = self.told.notified();
        if !self.is_stopped() {
            told.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::StopSignal;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::timeout;

    const PATIENCE: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn a_stop_before_the_wait_is_not_missed() {
        let signal = StopSignal::default();
        signal.stop();
        assert!(timeout(PATIENCE, signal.stopped()).await.is_ok());
    }

    #[tokio::test]
    async fn a_stop_during_the_wait_reaches_everyone_who_waits() {
        let signal = Arc::new(StopSignal::default());
        let wait = || {
            let signal = Arc::clone(&signal);
            tokio::spawn(async move { signal.stopped().await })
        };
        let waiting = [wait(), wait()];
        tokio::task::yield_now().await;
        assert!(waiting.iter().all(|one| !one.is_finished()));

        signal.stop();

        for one in waiting {
            assert!(timeout(PATIENCE, one).await.is_ok());
        }
    }
}
