//! Bounded, review-before-send editor input and the offline dashboard demo.

use anyhow::{Context, Result, bail};
use recode_server::EditorSelection;
use serde::Deserialize;
use std::io::Read;
use std::path::{Component, Path};

pub const EDITOR_INPUT_MAX_BYTES: u64 = 32 * 1024;
pub const SELECTION_MAX_BYTES: usize = 8 * 1024;
const PATH_MAX_BYTES: usize = 1024;
pub const DEMO_SCRIPT: &str = include_str!("../../../examples/mock-ask-choice.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditorInput {
    format: String,
    path: String,
    text: String,
    first_line: u32,
    last_line: u32,
    unsaved: bool,
}

pub fn read_editor_selection(reader: impl Read) -> Result<EditorSelection> {
    let mut bytes = Vec::new();
    reader
        .take(EDITOR_INPUT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("cannot read editor context")?;
    if bytes.len() as u64 > EDITOR_INPUT_MAX_BYTES
        || !bytes.ends_with(b"\n")
        || bytes[..bytes.len() - 1]
            .iter()
            .any(|byte| matches!(*byte, b'\n' | b'\r'))
    {
        bail!("editor context must be one complete, bounded JSON line");
    }
    let text = std::str::from_utf8(&bytes).context("editor context must be UTF-8")?;
    let value = recode_line::parse_unique_json(text)
        .map_err(|_| anyhow::anyhow!("editor context is invalid or has duplicate fields"))?;
    let input: EditorInput = serde_json::from_value(value)
        .map_err(|_| anyhow::anyhow!("editor context has an unsupported shape"))?;
    let path = Path::new(&input.path);
    if input.format != "recode-editor-context@v1"
        || input.path.is_empty()
        || input.path.len() > PATH_MAX_BYTES
        || input.path.contains('\\')
        || input.path.chars().any(char::is_control)
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        || recode_core::paths::sensitive_project_path(path)
        || input.text.is_empty()
        || input.text.len() > SELECTION_MAX_BYTES
        || input.first_line == 0
        || input.last_line < input.first_line
    {
        bail!("editor context has an invalid path, selection, or line range");
    }
    let (path, path_findings) = recode_tape::redact::redact_string(&input.path);
    let (text, text_findings) = recode_tape::redact::redact_string(&input.text);
    if path.len() > PATH_MAX_BYTES
        || text.len() > SELECTION_MAX_BYTES
        || recode_tape::redact::redact_string(&path).0 != path
        || recode_tape::redact::redact_string(&text).0 != text
    {
        bail!("editor context could not be redacted safely");
    }
    Ok(EditorSelection {
        path,
        text,
        first_line: input.first_line,
        last_line: input.last_line,
        unsaved: input.unsaved,
        redacted: !path_findings.is_empty() || !text_findings.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(path: &str, text: &str) -> Vec<u8> {
        format!(
            "{}\n",
            json!({"format":"recode-editor-context@v1", "path":path, "text":text,
            "first_line":1, "last_line":2, "unsaved":true})
        )
        .into_bytes()
    }

    #[test]
    fn selection_is_bounded_and_redacted_before_display() {
        let secret = format!("{}{}", "AKIA", "1111111111111111");
        let selection =
            read_editor_selection(input("src/app.rs", &format!("key={secret}\n")).as_slice())
                .unwrap();
        assert!(selection.redacted);
        assert!(!selection.text.contains(&secret));
        assert!(selection.unsaved);
        assert_eq!(selection.path, "src/app.rs");
        assert!(
            read_editor_selection(
                input("src/app.rs", &"x".repeat(SELECTION_MAX_BYTES + 1)).as_slice()
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_or_sensitive_paths_and_ambiguous_json_are_rejected() {
        for path in ["../outside", "/absolute", "a/../b", ".env", "a\\b", ""] {
            assert!(
                read_editor_selection(input(path, "x").as_slice()).is_err(),
                "accepted {path}"
            );
        }
        let duplicate = b"{\"format\":\"recode-editor-context@v1\",\"path\":\"a\",\"path\":\"b\",\"text\":\"x\",\"first_line\":1,\"last_line\":1,\"unsaved\":false}\n";
        assert!(read_editor_selection(duplicate.as_slice()).is_err());
        assert!(read_editor_selection(b"{}".as_slice()).is_err());
        let mut multiline = input("a", "x");
        multiline.insert(1, b'\n');
        assert!(read_editor_selection(multiline.as_slice()).is_err());
        let mut extra_line = input("a", "x");
        extra_line.push(b'\n');
        assert!(read_editor_selection(extra_line.as_slice()).is_err());
    }
}
