//! Self-improving verified project lesson memory (`record_lesson`, `read_lessons`).
//!
//! Stores verified toolchain, test, and architecture lessons per canonical project path under the
//! user's private `Dirs::data/lessons/` folder (never inside an untrusted cloned repository),
//! redacting any credential-like strings and preserving them across automatic `bounce` compaction.

use crate::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::hash::{Hash, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LESSONS: usize = 32;
const MAX_TOPIC_BYTES: usize = 120;
const MAX_LESSON_BYTES: usize = 600;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectLesson {
    pub id: String,
    pub topic: String,
    pub lesson: String,
    #[serde(default)]
    pub evidence: Option<String>,
    pub updated_unix: u64,
}

pub(crate) fn record_lesson_spec() -> ToolSpec {
    ToolSpec::builtin(
        "record_lesson",
        "Persist a concise, verified project or toolchain lesson (e.g. required build flags, test commands, or invariant rules) so future turns and context compactions never repeat the mistake.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "topic": {
                    "type": "string",
                    "description": "Short topic key (e.g. `cargo-build`, `ui-tests`, `db-migrations`).",
                    "minLength": 2,
                    "maxLength": MAX_TOPIC_BYTES
                },
                "lesson": {
                    "type": "string",
                    "description": "Actionable rule verified during this session.",
                    "minLength": 4,
                    "maxLength": MAX_LESSON_BYTES
                },
                "evidence": {
                    "type": "string",
                    "description": "Optional passing command or file:line that proved this lesson."
                }
            },
            "required": ["topic", "lesson"],
            "additionalProperties": false
        }),
        Effect::IdempotentEffect,
    )
}

pub(crate) fn read_lessons_spec() -> ToolSpec {
    ToolSpec::builtin(
        "read_lessons",
        "Read verified project lessons recorded for this workspace.",
        serde_json::json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        Effect::ReadOnly,
    )
}

fn project_lessons_file(root: &Path) -> Option<PathBuf> {
    let dirs = Dirs::from_env().ok()?;
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canon.to_string_lossy().hash(&mut hasher);
    let key = format!("{:016x}", hasher.finish());
    Some(dirs.data.join("lessons").join(format!("{key}.json")))
}

pub fn load_lessons_for_project(root: &Path) -> Vec<ProjectLesson> {
    let Some(file) = project_lessons_file(root) else {
        return Vec::new();
    };
    fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_lessons_for_project(root: &Path, lessons: &[ProjectLesson]) -> Result<(), String> {
    let file = project_lessons_file(root)
        .ok_or_else(|| "could not resolve user data directory for lessons".to_string())?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(lessons).map_err(|e| e.to_string())?;
    let tmp = file.with_extension(format!("tmp.{}", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, &file).map_err(|e| e.to_string())
}

pub(crate) fn format_lessons_harness_block(root: &Path) -> Option<String> {
    let list = load_lessons_for_project(root);
    if list.is_empty() {
        return None;
    }
    let mut out = String::from("[Recodeing verified project lessons]\n");
    for item in list.iter().take(16) {
        let (clean_t, _) = recode_tape::redact::redact_string(&item.topic);
        let (clean_l, _) = recode_tape::redact::redact_string(&item.lesson);
        out.push_str(&format!("- {}: {}\n", clean_t.trim(), clean_l.trim()));
        if out.len() > 3800 {
            break;
        }
    }
    Some(out)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Agent {
    pub(crate) fn call_read_lessons(&self, call: &ToolCall) -> ToolOutput {
        if !call.input.as_object().is_some_and(|o| o.is_empty()) {
            return ToolOutput::error("read_lessons takes no arguments");
        }
        let list = load_lessons_for_project(&self.root);
        if list.is_empty() {
            return ToolOutput::ok("No verified project lessons recorded yet.");
        }
        let mut lines = Vec::with_capacity(list.len());
        for l in &list {
            match &l.evidence {
                Some(ev) if !ev.is_empty() => {
                    lines.push(format!("- [{}] {} (verified: {})", l.topic, l.lesson, ev));
                }
                _ => lines.push(format!("- [{}] {}", l.topic, l.lesson)),
            }
        }
        ToolOutput::ok(lines.join("\n")).with_data(serde_json::json!({ "count": list.len() }))
    }

    pub(crate) async fn call_record_lesson(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        gate_channels: (bool, Option<&mpsc::Sender<ApprovalRequest>>),
        ask: &mut impl FnMut(&Question) -> Answer,
        cancel: Option<&CancellationToken>,
    ) -> Result<ToolOutput, AgentError> {
        let Some(obj) = call.input.as_object() else {
            return Ok(ToolOutput::error(
                "record_lesson input must be a JSON object",
            ));
        };
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "topic" | "lesson" | "evidence"))
        {
            return Ok(ToolOutput::error(
                "unexpected field for record_lesson; allowed: topic, lesson, evidence",
            ));
        }
        let Some(raw_topic) = obj.get("topic").and_then(Value::as_str).map(str::trim) else {
            return Ok(ToolOutput::error("`topic` must be a non-empty string"));
        };
        let Some(raw_lesson) = obj.get("lesson").and_then(Value::as_str).map(str::trim) else {
            return Ok(ToolOutput::error("`lesson` must be a non-empty string"));
        };
        if raw_topic.is_empty() || raw_topic.len() > MAX_TOPIC_BYTES {
            return Ok(ToolOutput::error("`topic` must be 1..120 bytes"));
        }
        if raw_lesson.is_empty() || raw_lesson.len() > MAX_LESSON_BYTES {
            return Ok(ToolOutput::error("`lesson` must be 1..600 bytes"));
        }
        let evidence = match obj.get("evidence") {
            None => None,
            Some(Value::String(s)) => {
                let t = s.trim();
                (!t.is_empty())
                    .then(|| clean_text(&t.chars().take(180).collect::<String>()))
                    .transpose()?
            }
            Some(_) => return Ok(ToolOutput::error("`evidence` must be a string")),
        };

        let facts = recode_core::CallFacts::default();
        let (can_ask, approvals) = gate_channels;
        let outcome = self
            .gate
            .check(
                GateRequest::new(call, spec, &facts)
                    .cwd(&self.root)
                    .can_ask(can_ask || approvals.is_some()),
            )
            .await;
        match self
            .resolve_gate(outcome.decision, call, ask, approvals, cancel)
            .await
        {
            Decision::Allow => {}
            Decision::Block { code, message, by } => {
                return Ok(gate_blocked(code.as_str(), &message, &by));
            }
            Decision::Ask { .. } => {
                return Ok(ToolOutput::error(
                    "approval is required before recording a project lesson",
                ));
            }
            Decision::AllowModified { .. } => {
                return Ok(ToolOutput::error(
                    "modified record_lesson calls are not supported",
                ));
            }
        }

        let topic = clean_text(raw_topic)?;
        let lesson = clean_text(raw_lesson)?;
        let mut list = load_lessons_for_project(&self.root);
        let now = now_unix();
        if let Some(existing) = list
            .iter_mut()
            .find(|item| item.topic.eq_ignore_ascii_case(&topic))
        {
            existing.lesson = lesson;
            existing.evidence = evidence;
            existing.updated_unix = now;
        } else {
            list.insert(
                0,
                ProjectLesson {
                    id: format!("lsn_{now}_{}", list.len() + 1),
                    topic: topic.clone(),
                    lesson,
                    evidence,
                    updated_unix: now,
                },
            );
            list.truncate(MAX_LESSONS);
        }
        if let Err(e) = save_lessons_for_project(&self.root, &list) {
            return Ok(ToolOutput::error(format!("failed to save lesson: {e}")));
        }
        Ok(ToolOutput::ok(format!(
            "Recorded verified lesson `{topic}` ({} total for this project).",
            list.len()
        )))
    }
}
