//! Taking back one line of the Changes panel, and staging one hunk of it. The work is in
//! [`crate::changes_api`].

use crate::{Shared, changes_api};
use axum::Router;
use axum::routing::post;
use std::sync::Arc;

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route("/api/changes/stage-hunk", post(changes_api::stage_hunk))
        .route("/api/changes/revert-line", post(changes_api::revert_line))
}
