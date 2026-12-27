//! What comes from the terminal.

use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use recode_core::CancellationToken;

/// The keys and the other events of the terminal, until it is closed or the program is asked to end.
pub(super) struct Input {
    events: EventStream,
    stop: CancellationToken,
    is_over: bool,
}

impl Input {
    pub(super) fn until(stop: CancellationToken) -> Input {
        Input {
            events: EventStream::new(),
            stop,
            is_over: false,
        }
    }

    /// The next event. `None` says once that there will be none any more; after that this is never ready, so that the
    /// loops which wait for the end of their work beside it get to that work.
    pub(super) async fn next(&mut self) -> Option<Event> {
        if self.is_over {
            return std::future::pending().await;
        }
        let event = tokio::select! {
            () = self.stop.cancelled() => None,
            event = self.events.next() => event.and_then(Result::ok),
        };
        self.is_over = event.is_none();
        event
    }
}
