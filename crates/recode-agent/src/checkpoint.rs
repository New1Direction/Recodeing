//! Built-in in-memory file checkpoint & rollback tool (`checkpoint`).
//!
//! Stores bounded snapshots in RAM (zero disk bloat) so the agent can snapshot key files before a
//! risky multi-file refactor and snap back cleanly if verification fails.

use crate::{Agent, AgentError};
use recode_core::{Answer, CancellationToken, Effect, Question, ToolCall, ToolOutput, ToolSpec};
use recode_gate::GateRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use tokio::sync::mpsc;

const MAX_CHECKPOINTS: usize = 8;
const MAX_PATHS_PER_CHECKPOINT: usize = 16;
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_TOTAL_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct CheckpointStore {
    order: VecDeque<String>,
    snapshots: BTreeMap<String, BTreeMap<String, Option<Vec<u8>>>>,
    total_bytes: usize,
}

impl CheckpointStore {
    fn snapshot_bytes(snap: &BTreeMap<String, Option<Vec<u8>>>) -> usize {
        snap.values().filter_map(|v| v.as_ref().map(Vec::len)).sum()
    }

    fn insert(
        &mut self,
        name: String,
        files: BTreeMap<String, Option<Vec<u8>>>,
    ) -> Result<(), String> {
        let added = Self::snapshot_bytes(&files);
        if added > MAX_TOTAL_BYTES {
            return Err(format!(
                "checkpoint `{name}` exceeds 2 MiB total snapshot limit"
            ));
        }
        if let Some(prev) = self.snapshots.remove(&name) {
            self.total_bytes = self.total_bytes.saturating_sub(Self::snapshot_bytes(&prev));
            self.order.retain(|item| item != &name);
        }
        while self.order.len() >= MAX_CHECKPOINTS || self.total_bytes + added > MAX_TOTAL_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.snapshots.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(Self::snapshot_bytes(&old));
            }
        }
        self.total_bytes += added;
        self.order.push_back(name.clone());
        self.snapshots.insert(name, files);
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointInput {
    action: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    paths: Option<Vec<String>>,
}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec::builtin(
        "checkpoint",
        "Save, list, or restore lightweight in-memory project file checkpoints before risky edits (`action`: \"save\", \"list\", or \"restore\"). Lets you roll back broken multi-file experiments cleanly without touching `.git`.",
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["save", "list", "restore"] },
                "name": { "type": "string", "minLength": 1, "maxLength": 64, "description": "Checkpoint identifier (e.g. \"before-refactor\")" },
                "paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "maxItems": 16,
                    "description": "Relative project file paths to snapshot when action=\"save\""
                }
            },
            "required": ["action"],
            "additionalProperties": false
        }),
        Effect::NonIdempotentEffect,
    )
}

fn valid_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_missing(path: &Path) -> bool {
    let found = path.symlink_metadata();
    found.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn resolve_safe_relative(root: &Path, raw: &str) -> Result<(String, PathBuf), String> {
    let p = Path::new(raw);
    if p.is_absolute() || raw.trim().is_empty() {
        return Err(format!("checkpoint path `{raw}` must be relative"));
    }
    let mut normalized = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(part) => {
                if part == ".git" {
                    return Err("checkpoint refuses `.git` paths".into());
                }
                normalized.push(part);
            }
            Component::CurDir => {}
            _ => return Err(format!("checkpoint path `{raw}` cannot traverse parents")),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err("checkpoint path cannot be empty".into());
    }
    let name = normalized.to_string_lossy().into_owned();
    let full = recode_tools::project_file(root, &name)
        .map_err(|why| format!("checkpoint refuses `{raw}`: {why}"))?;
    if full.is_dir() {
        return Err(format!(
            "checkpoint expects regular files, `{raw}` is a directory"
        ));
    }
    Ok((name, full))
}

impl Agent {
    /// The file of the project that `raw` names, with its name there.
    fn checkpoint_file(&self, raw: &str) -> Result<(String, PathBuf), String> {
        let (rel, full) = resolve_safe_relative(&self.root, raw)?;
        let normal = recode_gate::paths::normalize(&full, &self.root);
        match self.guarded.check_for_file_tool(&normal) {
            None => Ok((rel, full)),
            Some(hit) => Err(format!(
                "protected path: {} ({})",
                hit.path.display(),
                hit.category
            )),
        }
    }

    /// What a checkpoint keeps of the file `raw`: its bytes, or nothing when there is no such file now.
    fn checkpoint_of(&self, raw: &str) -> Result<(String, Option<Vec<u8>>), String> {
        let (rel, full) = self.checkpoint_file(raw)?;
        if is_missing(&full) {
            return Ok((rel, None));
        }
        let bytes = recode_tools::read_bytes(&self.root, &full, MAX_FILE_BYTES)
            .map_err(|why| format!("`{rel}` cannot be kept in a checkpoint: {why}"))?;
        Ok((rel, Some(bytes)))
    }

    /// Writes the file at `full` as it was, or removes it when there was none.
    fn put_back(&self, full: &Path, was: Option<&[u8]>) -> Result<(), String> {
        match was {
            Some(bytes) => recode_tools::write_bytes(&self.root, full, bytes),
            None if is_missing(full) => Ok(()),
            None => Ok(recode_tools::remove_file(&self.root, full)?),
        }
    }

    pub(crate) async fn call_checkpoint(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<crate::ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Ok(input) = serde_json::from_value::<CheckpointInput>(call.input.clone()) else {
            return Ok(ToolOutput::error(
                "invalid checkpoint arguments; pass action (save|list|restore), name, and paths (for save)",
            ));
        };

        let mut check_spec = spec.clone();
        if matches!(input.action.as_str(), "save" | "list") {
            check_spec.effect = Effect::ReadOnly;
        }
        let facts = recode_core::CallFacts::default();
        let request = GateRequest::new(call, &check_spec, &facts);
        let refused = self.admit(request, gate_channels, ask, cancel).await?;
        if let Some(refused) = refused {
            return Ok(refused);
        }

        match input.action.as_str() {
            "list" => {
                let guard = self
                    .checkpoints
                    .lock()
                    .map_err(|_| AgentError::Session("checkpoint store lock poisoned".into()))?;
                let items: Vec<Value> = guard
                    .order
                    .iter()
                    .filter_map(|name| {
                        guard.snapshots.get(name).map(|map| {
                            json!({
                                "name": name,
                                "files": map.keys().cloned().collect::<Vec<_>>(),
                                "bytes": CheckpointStore::snapshot_bytes(map),
                            })
                        })
                    })
                    .collect();
                Ok(ToolOutput::ok(json!({ "checkpoints": items }).to_string()))
            }
            "save" => {
                let Some(name) = input
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| valid_name(n))
                else {
                    return Ok(ToolOutput::error(
                        "`name` (1..=64 safe chars) is required for action=\"save\"",
                    ));
                };
                let Some(paths) = input
                    .paths
                    .filter(|p| !p.is_empty() && p.len() <= MAX_PATHS_PER_CHECKPOINT)
                else {
                    return Ok(ToolOutput::error(
                        "`paths` (1..=16 relative file paths) is required for action=\"save\"",
                    ));
                };
                let mut snap = BTreeMap::new();
                for raw in paths {
                    match self.checkpoint_of(&raw) {
                        Ok((rel, bytes)) => snap.insert(rel, bytes),
                        Err(msg) => return Ok(ToolOutput::error(msg)),
                    };
                }
                let file_count = snap.len();
                let mut guard = self
                    .checkpoints
                    .lock()
                    .map_err(|_| AgentError::Session("checkpoint store lock poisoned".into()))?;
                if let Err(msg) = guard.insert(name.to_string(), snap) {
                    return Ok(ToolOutput::error(msg));
                }
                Ok(ToolOutput::ok(format!(
                    "Saved checkpoint `{name}` ({file_count} path(s))."
                )))
            }
            "restore" => {
                let Some(name) = input
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| valid_name(n))
                else {
                    return Ok(ToolOutput::error(
                        "`name` is required for action=\"restore\"",
                    ));
                };
                let snap = {
                    let guard = self.checkpoints.lock().map_err(|_| {
                        AgentError::Session("checkpoint store lock poisoned".into())
                    })?;
                    guard.snapshots.get(name).cloned()
                };
                let Some(files) = snap else {
                    return Ok(ToolOutput::error(format!(
                        "checkpoint `{name}` does not exist"
                    )));
                };
                // All of them first: when one is refused, none is changed.
                let mut places = Vec::new();
                for (rel, was) in &files {
                    match self.checkpoint_file(rel) {
                        Ok((_, full)) => places.push((rel, full, was.as_deref())),
                        Err(msg) => return Ok(ToolOutput::error(msg)),
                    }
                }
                let mut restored = Vec::new();
                let mut removed = Vec::new();
                for (rel, full, was) in places {
                    if let Err(why) = self.put_back(&full, was) {
                        let done = [restored, removed].concat().join(", ");
                        return Ok(ToolOutput::error(format!(
                            "`{rel}` was not put back: {why}. Done before it: {done}"
                        )));
                    }
                    match was {
                        Some(_) => restored.push(rel.clone()),
                        None => removed.push(rel.clone()),
                    }
                }
                Ok(ToolOutput::ok(
                    json!({
                        "restored_checkpoint": name,
                        "restored": restored,
                        "removed": removed,
                    })
                    .to_string(),
                ))
            }
            _ => Ok(ToolOutput::error(
                "`action` must be one of: save, list, restore",
            )),
        }
    }
}
