//! Self-improving verified project lesson memory (`record_lesson`, `read_lessons`).
//!
//! Stores verified toolchain, test, and architecture lessons per canonical project path under the
//! user's private `Dirs::data/lessons/` folder (never inside an untrusted cloned repository),
//! redacting any credential-like strings and preserving them across automatic `bounce` compaction.
//! The file itself is kept by [`recode_ext::lessons`], which the dashboard uses too.

use crate::*;
use recode_ext::lessons::{Lessons, ProjectLesson};

const MAX_TOPIC_BYTES: usize = 120;
const MAX_LESSON_BYTES: usize = 600;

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

/// The project's lessons, or `None` when Recodeing's data folder is not known.
fn lessons_of(root: &Path) -> Option<Lessons> {
    let dirs = Dirs::from_env().ok()?;
    Some(Lessons::of_project(&dirs.data, root))
}

pub(crate) fn format_lessons_harness_block(root: &Path) -> Option<String> {
    harness_block(&lessons_of(root)?)
}

fn harness_block(lessons: &Lessons) -> Option<String> {
    const TITLE: &str = "[Recodeing verified project lessons]\n";
    let list = match lessons.read() {
        Ok(list) if list.is_empty() => return None,
        Ok(list) => list,
        // Saying nothing would tell the model that this project has no lessons.
        Err(error) => return Some(format!("{TITLE}They could not be read. {error}\n")),
    };
    let mut out = String::from(TITLE);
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

fn recorded(lessons: Option<Lessons>) -> ToolOutput {
    let list: Vec<ProjectLesson> = match lessons.map(|lessons| lessons.read()).transpose() {
        Ok(list) => list.unwrap_or_default(),
        Err(error) => return ToolOutput::error(format!("the lessons were not read: {error}")),
    };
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

fn record(
    lessons: Option<Lessons>,
    topic: &str,
    lesson: &str,
    evidence: Option<String>,
) -> ToolOutput {
    let saved = match lessons {
        Some(lessons) => lessons
            .record(topic, lesson, evidence)
            .map_err(|error| error.to_string()),
        None => Err("could not resolve user data directory for lessons".to_string()),
    };
    match saved {
        Ok(list) => ToolOutput::ok(format!(
            "Recorded verified lesson `{topic}` ({} total for this project).",
            list.len()
        )),
        Err(error) => ToolOutput::error(format!("failed to save lesson: {error}")),
    }
}

impl Agent {
    pub(crate) fn call_read_lessons(&self, call: &ToolCall) -> ToolOutput {
        if !call.input.as_object().is_some_and(|o| o.is_empty()) {
            return ToolOutput::error("read_lessons takes no arguments");
        }
        recorded(lessons_of(&self.root))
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
        let request = GateRequest::new(call, spec, &facts);
        let refused = self
            .admit(request, (can_ask, approvals), ask, cancel)
            .await?;
        if let Some(refused) = refused {
            return Ok(refused);
        }

        let topic = clean_text(raw_topic)?;
        let lesson = clean_text(raw_lesson)?;
        Ok(record(lessons_of(&self.root), &topic, &lesson, evidence))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_is_reported_to_the_model_and_kept() {
        let data = tempfile::tempdir().unwrap();
        let place = || Lessons::of_project(data.path(), Path::new("/no/such/project"));
        assert!(harness_block(&place()).is_none());
        assert!(!recorded(Some(place())).is_error);
        assert!(!record(Some(place()), "build", "Use --locked.", None).is_error);
        assert!(harness_block(&place()).unwrap().contains("--locked"));

        let folder = std::fs::read_dir(data.path().join("lessons")).unwrap();
        let mut files = folder.map(|entry| entry.unwrap().path());
        let is_json = |path: &PathBuf| path.extension().is_some_and(|end| end == "json");
        let file = files.find(is_json).unwrap();
        std::fs::write(&file, "[{\"topic\": \"build\",").unwrap();
        for answer in [
            recorded(Some(place())),
            record(Some(place()), "test", "Use nextest.", None),
        ] {
            assert!(answer.is_error);
            assert!(answer.text().contains("is damaged"), "{}", answer.text());
        }
        assert!(harness_block(&place()).unwrap().contains("is damaged"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[{\"topic\": \"build\","
        );
    }
}
