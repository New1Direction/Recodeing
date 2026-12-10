//! Needle: the model helpers use when no helper model was chosen for the session.
//!
//! The search helper (`search_subagent`), the read-only helper and the editing helper run on, in
//! order: the helper model chosen for the session (`--fast-model`, the pair partner or
//! `ui.subagent_*`), the Needle model, then the session's own model. The Needle model asks with its
//! route's effort and output cap; the other two ask as they always have.
//!
//! Limits
//!
//! - Automatic compaction uses the chosen helper model or the session's own model, never Needle.
//! - The editing helper still tries its escalation model first when a failed check asks for it.
//! - A helper's own helpers run on the helper's model, which may be the Needle model.

use recode_core::{Effort, Provider};
use std::fmt;
use std::sync::Arc;

/// The model helpers use when no helper model was chosen: `routing.channels.needle` in settings,
/// or the built-in Needle row of the session's connection.
#[derive(Clone)]
pub struct Needle {
    pub provider: Arc<dyn Provider>,
    pub model: String,
    /// The effort to ask for. `None` leaves it to the provider.
    pub effort: Option<Effort>,
    /// The most output tokens one request may ask for. `None` keeps the usual limit.
    pub max_output_tokens: Option<u32>,
}

impl fmt::Debug for Needle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Needle")
            .field("connection", &self.provider.connection())
            .field("model", &self.model)
            .field("effort", &self.effort)
            .field("max_output_tokens", &self.max_output_tokens)
            .finish()
    }
}

/// The model a helper runs on, and how it asks.
#[derive(Clone)]
pub(crate) struct HelperModel {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) model: String,
    pub(crate) effort: Option<Effort>,
    pub(crate) max_output_tokens: Option<u32>,
}

impl HelperModel {
    /// `model` on `provider`, asking as the provider does by default.
    pub(crate) fn plain(provider: &Arc<dyn Provider>, model: &str) -> HelperModel {
        HelperModel {
            provider: Arc::clone(provider),
            model: model.to_string(),
            effort: None,
            max_output_tokens: None,
        }
    }
}

/// The chosen helper model, else the Needle model, else the session's own.
pub(crate) fn helper_model(
    chosen: Option<&(Arc<dyn Provider>, String)>,
    needle: Option<&Needle>,
    own: (&Arc<dyn Provider>, &str),
) -> HelperModel {
    if let Some((provider, model)) = chosen {
        return HelperModel::plain(provider, model);
    }
    match needle {
        Some(needle) => HelperModel {
            provider: Arc::clone(&needle.provider),
            model: needle.model.clone(),
            effort: needle.effort,
            max_output_tokens: needle.max_output_tokens,
        },
        None => HelperModel::plain(own.0, own.1),
    }
}
