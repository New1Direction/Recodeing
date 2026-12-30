//! What stands in for the labs features in a build without them. Their routes are refused by the gate before they are
//! looked up, so there are none here.

use crate::Shared;
use crate::provider_detect::Detector;
use axum::Router;
use recode_ext::state_file::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const IS_BUILT: bool = false;

/// Nothing: there is no feature that could keep something open.
pub(crate) struct Kept;

impl Kept {
    pub(crate) fn new(_data: Option<PathBuf>, _recode: &Path, _detector: Arc<Detector>) -> Self {
        Self
    }

    pub(crate) fn shut_down(&self) {}
}

pub(crate) fn open_saved_runs(_state: &Shared) {}

pub(crate) fn feature_routes() -> Router<Arc<Shared>> {
    Router::new()
}

pub(crate) fn stores(_state: &Shared) -> Vec<Store> {
    Vec::new()
}

pub(crate) fn walkaway_board_cards(
    _state: &Shared,
    _project: &std::path::Path,
) -> Vec<serde_json::Value> {
    Vec::new()
}
