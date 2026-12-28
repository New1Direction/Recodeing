//! The scratch folder: a folder outside the project that the model's connection made for this
//! session and told the model about (see `Provider::scratch_dir`), for throwaway files such as a
//! script to check something. `write_file` and `read_file` work there with the folder as their
//! root, so every check the file tools make inside a project (no symlinks, no `..` out, size
//! limits) holds inside the folder too. It lies among the temporary files, where commands may
//! write: once a link took its place, the tools refuse it as they refuse such a project.
//!
//! Limits: only `write_file` and `read_file`, and only for the main agent; helpers and swarm
//! roles keep to their project. Only the folder the connection reports counts: a path anywhere
//! else outside the project is refused as before, and the refusal names the folder. Files there
//! can be written again without being read first, because everything in the folder was made
//! during this session.

use crate::*;

/// The tools that may work in the scratch folder.
const SCRATCH_TOOLS: &[&str] = &["write_file", "read_file"];

/// A file tool call aimed inside the scratch folder: the folder, used as the call's root, and the
/// call's path relative to it.
pub(crate) struct ScratchTarget {
    pub(crate) root: PathBuf,
    pub(crate) relative: String,
}

/// Where `call` points inside `scratch`, when it is a scratch tool whose `path`, made absolute
/// against `project` with `.` and `..` removed by text, lies inside the folder. The connection
/// resolved the folder when it made it. That is not done again here: it would follow a link that a
/// command put there since.
pub(crate) fn scratch_target(
    call: &ToolCall,
    project: &Path,
    scratch: Option<&Path>,
) -> Option<ScratchTarget> {
    let scratch = scratch?;
    if !SCRATCH_TOOLS.contains(&call.name.as_str()) {
        return None;
    }
    let raw = call.input.get("path")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let lexical = recode_gate::paths::lexical_absolute(Path::new(raw), project);
    let relative = lexical.strip_prefix(scratch).ok()?;
    let relative = relative.to_str().filter(|text| !text.is_empty())?;
    Some(ScratchTarget {
        root: scratch.to_path_buf(),
        relative: relative.to_string(),
    })
}

/// `call` with its `path` replaced by `relative`, to prepare against the scratch folder.
pub(crate) fn call_in_scratch(call: &ToolCall, relative: &str) -> ToolCall {
    let mut input = call.input.as_object().cloned().unwrap_or_default();
    input.insert("path".into(), Value::String(relative.to_string()));
    ToolCall {
        id: call.id.clone(),
        name: call.name.clone(),
        input: Value::Object(input),
    }
}

/// A refusal of a path outside the project, with where throwaway files can go instead.
pub(crate) fn with_scratch_hint(error: String, call: &ToolCall, scratch: Option<&Path>) -> String {
    match scratch {
        Some(dir)
            if SCRATCH_TOOLS.contains(&call.name.as_str())
                && error.contains("is outside the project") =>
        {
            format!(
                "{error}; throwaway files can go in `{}`, which is removed when this session ends",
                dir.display()
            )
        }
        _ => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, path: &str) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: name.into(),
            input: json!({"path": path, "content": "x"}),
        }
    }

    #[test]
    fn only_paths_inside_the_folder_are_scratch_targets() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, scratch) = (base.join("project"), base.join("scratch"));
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&scratch).unwrap();

        let target = scratch_target(
            &call("write_file", "../scratch/a/b.py"),
            &project,
            Some(&scratch),
        );
        assert_eq!(target.map(|t| t.relative), Some("a/b.py".to_string()));
        for path in [
            "../scratch",
            "../scratchy/b.py",
            "../scratch/../elsewhere/b.py",
            "b.py",
        ] {
            assert!(
                scratch_target(&call("write_file", path), &project, Some(&scratch)).is_none(),
                "{path}"
            );
        }
        assert!(
            scratch_target(
                &call("delete_file", "../scratch/b.py"),
                &project,
                Some(&scratch)
            )
            .is_none()
        );
        assert!(scratch_target(&call("write_file", "../scratch/b.py"), &project, None).is_none());
    }

    #[test]
    fn the_rewritten_call_keeps_everything_but_the_path() {
        let rewritten = call_in_scratch(&call("write_file", "/tmp/s/a.py"), "a.py");

        assert_eq!(rewritten.input, json!({"path": "a.py", "content": "x"}));
        assert_eq!(rewritten.id, "c");
    }
}
