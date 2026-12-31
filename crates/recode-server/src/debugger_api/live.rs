//! What is new in a conversation, told to the page while it happens.

use super::viewed::{self, Following};
use crate::{Shared, api_authenticated, apply_security_headers, status_response};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse as _, Response};
use futures_util::stream;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::{Receiver, error::RecvError};

/// Said when a page was too slow to be told everything. It has to ask again.
const MISSED: &str = r#"{"changed":null}"#;

struct Page {
    /// What it is told before anything new.
    first: Option<Arc<str>>,
    news: Receiver<Arc<str>>,
    _following: Following,
}

/// A stream that begins with how far the index is. What changes after that is told, so a page that follows first and asks
/// then misses nothing.
pub(super) async fn live(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let page = async {
        let viewed = viewed::open(&state, &take).await?;
        let (following, news) = viewed.follow();
        Ok(Page {
            first: Some(viewed.first_news().await?),
            news,
            _following: following,
        })
    };
    let page = match page.await {
        Ok(page) => page,
        Err(refusal) => {
            let refusal: super::Refusal = refusal;
            return refusal.respond(&state);
        }
    };
    let news = stream::unfold(page, |mut page| async move {
        let text = match page.first.take() {
            Some(text) => text,
            None => match page.news.recv().await {
                Ok(text) => text,
                Err(RecvError::Lagged(_)) => MISSED.into(),
                Err(RecvError::Closed) => return None,
            },
        };
        let event = Event::default().data(&*text);
        Some((Ok::<_, Infallible>(event), page))
    });
    let every = KeepAlive::new().interval(Duration::from_secs(15));
    let mut response = Sse::new(news).keep_alive(every).into_response();
    apply_security_headers(&mut response, &state);
    response
}
