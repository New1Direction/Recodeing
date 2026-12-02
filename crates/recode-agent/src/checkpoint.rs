//! Built-in in-memory file checkpoint & rollback tool (`checkpoint`).
//!
//! Stores bounded snapshots in RAM (zero disk bloat) so the agent can snapshot key files before a
//! risky multi-file refactor and snap back cleanly if verification fails.

use crate::{Agent, AgentError, gate_blocked};
use recode_core::{Answer, CancellationToken, Effect, Question, ToolCall, ToolOutput, ToolSpec};
use recode_gate::{Decision, GateRequest};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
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
    let full = root.join(&normalized);
    if full.exists() {
        let meta = fs::symlink_metadata(&full)
            .map_err(|err| format!("failed inspecting `{raw}`: {err}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("checkpoint refuses symlink `{raw}`"));
        }
        if meta.is_dir() {
            return Err(format!(
                "checkpoint expects regular files, `{raw}` is a directory"
            ));
        }
    }
    // Check ancestors for symlinks up to project root.
    let mut cursor = full.parent();
    while let Some(dir) = cursor {
        if dir == root {
            break;
        }
        if dir.exists() {
            let meta = fs::symlink_metadata(dir)
                .map_err(|err| format!("failed checking parent of `{raw}`: {err}"))?;
            if meta.file_type().is_symlink() {
                return Err(format!("checkpoint refuses symlink ancestor in `{raw}`"));
            }
        }
        cursor = dir.parent();
    }
    Ok((normalized.to_string_lossy().into_owned(), full))
}

impl Agent {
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
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, &check_spec, &recode_core::CallFacts::default())
                    .cwd(&self.root)
                    .can_ask(gate_channels.0 || gate_channels.1.is_some()),
            )
            .await;
        match self
            .resolve_gate(outcome.decision, call, ask, gate_channels.1, cancel)
            .await
        {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error(
                    "approval is not available for checkpoint",
                ));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error(
                    "modified checkpoint calls are not supported",
                ));
            }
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
                    let (rel, full) = match resolve_safe_relative(&self.root, &raw) {
                        Ok(pair) => pair,
                        Err(msg) => return Ok(ToolOutput::error(msg)),
                    };
                    let normal = recode_gate::paths::normalize(&full, &self.root);
                    if let Some(hit) = self.guarded.check(&normal) {
                        return Ok(ToolOutput::error(format!(
                            "protected path: {} ({})",
                            hit.path.display(),
                            hit.category
                        )));
                    }
                    let bytes = if full.exists() {
                        let data = fs::read(&full).map_err(|err| {
                            AgentError::Session(format!("failed reading `{rel}`: {err}"))
                        })?;
                        if data.len() > MAX_FILE_BYTES {
                            return Ok(ToolOutput::error(format!(
                                "file `{rel}` exceeds 256 KiB per-file checkpoint limit"
                            )));
                        }
                        Some(data)
                    } else {
                        None
                    };
                    snap.insert(rel, bytes);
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
                let mut restored = Vec::new();
                let mut removed = Vec::new();
                for (rel, content_opt) in &files {
                    let (_, full) = match resolve_safe_relative(&self.root, rel) {
                        Ok(pair) => pair,
                        Err(msg) => return Ok(ToolOutput::error(msg)),
                    };
                    let normal = recode_gate::paths::normalize(&full, &self.root);
                    if let Some(hit) = self.guarded.check(&normal) {
                        return Ok(ToolOutput::error(format!(
                            "protected path: {} ({})",
                            hit.path.display(),
                            hit.category
                        )));
                    }
                    match content_opt {
                        Some(bytes) => {
                            if let Some(parent) = full.parent() {
                                fs::create_dir_all(parent).map_err(|err| {
                                    AgentError::Session(format!(
                                        "failed creating parent dirs for `{rel}`: {err}"
                                    ))
                                })?;
                            }
                            fs::write(&full, bytes).map_err(|err| {
                                AgentError::Session(format!("failed restoring `{rel}`: {err}"))
                            })?;
                            restored.push(rel.clone());
                        }
                        None => {
                            if full.exists() {
                                fs::remove_file(&full).map_err(|err| {
                                    AgentError::Session(format!(
                                        "failed removing `{rel}` created after checkpoint: {err}"
                                    ))
                                })?;
                            }
                            removed.push(rel.clone());
                        }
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
