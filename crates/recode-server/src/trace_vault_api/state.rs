//! What the Trace Vault remembers, in `vault_state.json` next to the bundles: its settings and which
//! conversations were already exported.
//!
//! A damaged file is left as it is. Until it is put right nothing is exported, because nobody can
//! tell what was exported already, and requests answer with what is wrong.

use crate::Shared;
use recode_ext::state_file::{StateFile, StateFileError, Store};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const STATE_FILE_NAME: &str = "vault_state.json";
pub(super) const MS_PER_DAY: u64 = 86_400_000;
/// How long the scheduler waits after an export that did not end well.
const RETRY_MS: u64 = 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TraceVaultConfig {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default = "default_cadence_days")]
    pub(crate) cadence_days: u32,
    #[serde(default = "default_true")]
    pub(crate) anonymize_paths: bool,
    #[serde(default = "default_true")]
    pub(crate) scrub_pii: bool,
    #[serde(default = "default_true")]
    pub(crate) only_new: bool,
    #[serde(default = "default_license")]
    pub(crate) license: String,
}

impl Default for TraceVaultConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cadence_days: default_cadence_days(),
            anonymize_paths: true,
            scrub_pii: true,
            only_new: true,
            license: default_license(),
        }
    }
}

fn default_cadence_days() -> u32 {
    3
}

fn default_true() -> bool {
    true
}

fn default_license() -> String {
    "commercial-lab".to_string()
}

pub(super) fn normalize_cadence_days(days: u32) -> u32 {
    match days {
        0..=1 => 1,
        2..=5 => 3,
        _ => 7,
    }
}

pub(super) fn normalize_license(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cc-by-4.0" | "cc-by" => "cc-by-4.0".to_string(),
        "mit" => "mit".to_string(),
        "apache-2.0" | "apache" => "apache-2.0".to_string(),
        "custom" => "custom".to_string(),
        _ => "commercial-lab".to_string(),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct TraceVaultState {
    #[serde(default)]
    pub(super) config: TraceVaultConfig,
    /// `take_id -> updated_ms` exported so unchanged conversations are skipped when `only_new` is set.
    #[serde(default)]
    pub(super) exported_takes: BTreeMap<String, u64>,
    #[serde(default)]
    pub(super) exported_pair_ids: BTreeSet<String>,
    #[serde(default)]
    pub(super) last_export_ms: Option<u64>,
    /// When an export began, until it ends well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_try_ms: Option<u64>,
    #[serde(default)]
    pub(super) last_bundle: Option<String>,
    #[serde(default)]
    pub(super) total_bundles: u64,
    #[serde(default)]
    pub(super) total_traces_exported: u64,
    #[serde(default)]
    pub(super) bundle_meta: BTreeMap<String, StoredBundleMeta>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct StoredBundleMeta {
    pub(super) trace_count: usize,
    pub(super) message_count: usize,
    #[serde(default)]
    pub(super) preference_pair_count: usize,
    pub(super) created_ms: u64,
}

impl TraceVaultState {
    fn normalize(&mut self) {
        self.config.cadence_days = normalize_cadence_days(self.config.cadence_days);
        self.config.license = normalize_license(&self.config.license);
    }

    /// Whether the scheduled export has to be made now.
    pub(super) fn is_due(&self, now_ms: u64) -> bool {
        let cadence_ms = u64::from(normalize_cadence_days(self.config.cadence_days)) * MS_PER_DAY;
        let is_over = |since: Option<u64>, ms: u64| {
            since.is_none_or(|since| now_ms.saturating_sub(since) >= ms)
        };
        self.config.enabled
            && is_over(self.last_export_ms, cadence_ms)
            && is_over(self.last_try_ms, RETRY_MS)
    }
}

/// The vault can be in `Documents`, so who may read it is the person's choice.
fn state_file(vault_dir: &Path) -> StateFile {
    StateFile::shared(vault_dir.join(STATE_FILE_NAME))
}

pub(crate) fn store(state: &Shared) -> Option<Store> {
    let what = "the settings of the Trace Vault and the list of what was exported";
    let file = state_file(&super::resolve_vault_dir(state)?);
    Some(Store::of::<TraceVaultState>(what, file))
}

pub(super) fn load(vault_dir: &Path) -> Result<TraceVaultState, StateFileError> {
    let mut held: TraceVaultState = state_file(vault_dir).read()?;
    held.normalize();
    Ok(held)
}

/// Notes that an export begins, before it does. One that cannot be noted is not made: at its end it
/// could not be noted either, and the scheduler would make it again every minute.
pub(super) fn begin_export(vault_dir: &Path, now_ms: u64) -> Result<(), StateFileError> {
    update(vault_dir, |held| held.last_try_ms = Some(now_ms))
}

pub(super) fn update<R>(
    vault_dir: &Path,
    change: impl FnOnce(&mut TraceVaultState) -> R,
) -> Result<R, StateFileError> {
    state_file(vault_dir).update(|held: &mut TraceVaultState| {
        held.normalize();
        Ok(change(held))
    })
}
