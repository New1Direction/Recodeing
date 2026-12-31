//! The groups of a chat, and what is new about them, told to the page while it happens.
//!
//! # Limits
//!
//! - What another Recodeing does with a group is seen a little later than what this one does.

use super::super::{Answer, clean, viewed};
use super::{blocking, groups_of};
use crate::{Shared, api_authenticated, apply_security_headers, json_response, status_response};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse as _, Response};
use futures_util::stream;
use recode_core::TakeId;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// The least time between two messages.
const TOGETHER: Duration = Duration::from_millis(250);
/// How often is looked for what another Recodeing did.
const LOOK: Duration = Duration::from_secs(2);

/// The groups of one chat, for a page.
struct Page {
    state: Arc<Shared>,
    project: PathBuf,
    take: TakeId,
    news: watch::Receiver<u64>,
    /// What it was told of each group.
    told: HashMap<String, String>,
    /// When it was told something. `None` at first.
    last: Option<Instant>,
}

impl Page {
    /// Of a chat that the open project has.
    async fn of(state: &Arc<Shared>, take: &str) -> Answer<Self> {
        let project = state.current_project();
        let viewed = viewed::open_in(state, take, &project).await?;
        let mut news = state.debugger.branches.news.subscribe();
        news.mark_unchanged();
        Ok(Self {
            state: Arc::clone(state),
            take: viewed.take().clone(),
            project,
            news,
            told: HashMap::new(),
            last: None,
        })
    }

    async fn all(&self) -> Answer<Vec<Value>> {
        let (project, take) = (self.project.clone(), self.take.clone());
        let read = move |state: &Arc<Shared>| {
            let groups = groups_of(state, &project, &take)?;
            groups.iter().map(|group| clean(&group.shown())).collect()
        };
        blocking(&self.state, read).await
    }

    /// Those that are not as the page was told.
    async fn new_ones(&mut self) -> Answer<Vec<Value>> {
        let mut groups = self.all().await?;
        groups.retain(|group| {
            let (id, text) = (group["id"].as_str().unwrap_or_default(), group.to_string());
            let is_known = self.told.get(id) == Some(&text);
            if !is_known {
                self.told.insert(id.to_owned(), text);
            }
            !is_known
        });
        Ok(groups)
    }

    /// Waits until there is something to tell.
    async fn next(&mut self) -> String {
        loop {
            let is_first = self.last.is_none();
            if let Some(last) = self.last {
                tokio::time::sleep_until(last + TOGETHER).await;
                let _ = tokio::time::timeout(LOOK, self.news.changed()).await;
            }
            self.last = Some(Instant::now());
            match self.new_ones().await {
                Ok(groups) if is_first || !groups.is_empty() => {
                    return json!({ "groups": groups }).to_string();
                }
                Ok(_) => {}
                Err(refusal) => {
                    let said = json!({ "error": refusal.code, "message": refusal.message });
                    return said.to_string();
                }
            }
        }
    }
}

pub(super) async fn groups(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let said = async { Page::of(&state, &take).await?.all().await };
    match said.await {
        Ok(groups) => json_response(&state, StatusCode::OK, json!({ "groups": groups })),
        Err(refusal) => refusal.respond(&state),
    }
}

/// A stream that begins with all groups. After that it has those that changed.
pub(super) async fn live(
    State(state): State<Arc<Shared>>,
    Path(take): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !api_authenticated(&headers, &state, false) {
        return status_response(&state, StatusCode::FORBIDDEN);
    }
    let page = match Page::of(&state, &take).await {
        Ok(page) => page,
        Err(refusal) => return refusal.respond(&state),
    };
    let news = stream::unfold(page, |mut page| async move {
        let text = page.next().await;
        Some((Ok::<_, Infallible>(Event::default().data(text)), page))
    });
    let every = KeepAlive::new().interval(Duration::from_secs(15));
    let mut response = Sse::new(news).keep_alive(every).into_response();
    apply_security_headers(&mut response, &state);
    response
}
