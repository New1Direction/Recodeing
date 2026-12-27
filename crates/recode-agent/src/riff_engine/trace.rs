//! A record of what riffs did: one JSON object per line, one file per take.
//!
//! It answers which riff was used, why, what it added to the conversation and what each of its
//! tools and helpers did, took and cost. It holds names, sizes, hashes, times and counts. It
//! never holds prompts, file contents, commands or keys.
//!
//! Format `recode-riff-trace@v1`. Every line has `v`, `at_ms` (since 1970), `take` and `event`:
//!
//! | `event` | Fields |
//! | --- | --- |
//! | `matched` | `riff`, `score`, `found` (the riff's own trigger phrases), `sections` |
//! | `loaded` | `part`, `source`, `bytes`, `id` (hash of the text), `again` |
//! | `tool` | `tool`, `ms`, `ok`, and what the tool reports about itself |
//! | `helper` | `part`, `model`, `effort`, `ms`, `requests`, `usage`, `quotes_found`, `quotes_total`, `outcome` |
//! | `routed` | `family`, `helpers`, `steps`, `why` |
//!
//! A count that is not known is `null`, never 0.
//!
//! # Limits
//!
//! A line that cannot be written is dropped; [`Trace::problem`] says so, and `recode riffs trace`
//! can only show what was written. Nothing removes old files.

use serde_json::{Value, json};
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const VERSION: &str = "recode-riff-trace@v1";

pub(crate) struct Trace {
    dir: Option<PathBuf>,
    problem: Mutex<Option<String>>,
}

impl Trace {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Trace {
            dir,
            problem: Mutex::new(None),
        }
    }

    pub(crate) fn add(&self, take: &str, event: &str, fields: Value) {
        let Some(dir) = &self.dir else {
            return;
        };
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        let mut line = json!({"v": VERSION, "at_ms": at, "take": take, "event": event});
        if let (Some(line), Value::Object(fields)) = (line.as_object_mut(), fields) {
            line.extend(fields);
        }
        let written = write_line(dir, take, &line);
        if let Err(error) = written
            && let Ok(mut problem) = self.problem.lock()
        {
            *problem = Some(format!("the riff trace could not be written: {error}"));
        }
    }

    /// Why the trace is incomplete, once.
    #[cfg_attr(
        not(feature = "riff-tools"),
        allow(dead_code, reason = "for the tools of riffs")
    )]
    pub(crate) fn problem(&self) -> Option<String> {
        self.problem.lock().ok()?.take()
    }
}

fn write_line(dir: &Path, take: &str, line: &Value) -> std::io::Result<()> {
    if !take
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(std::io::Error::other("the take id is not a file name"));
    }
    let mut folder = DirBuilder::new();
    folder.recursive(true);
    let mut file = OpenOptions::new();
    file.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        file.mode(0o600);
    }
    folder.create(dir)?;
    // One write per line, so lines from two processes do not mix.
    file.open(dir.join(format!("{take}.jsonl")))?
        .write_all(format!("{line}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_whole_and_private_and_a_failure_is_reported_once() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("traces");
        let trace = Trace::new(Some(dir.clone()));
        trace.add("tk_1", "loaded", json!({"part": "design"}));
        trace.add("tk_1", "tool", json!({"ms": null}));
        let text = std::fs::read_to_string(dir.join("tk_1.jsonl")).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines[0]["part"], "design");
        assert_eq!(lines[1]["v"], VERSION);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&dir), mode(&dir.join("tk_1.jsonl"))), (0o700, 0o600));
        }
        assert_eq!(trace.problem(), None);
        trace.add("../x", "tool", json!({}));
        assert!(trace.problem().is_some());
        assert_eq!(trace.problem(), None);
        assert!(!folder.path().join("x.jsonl").exists());
    }
}
