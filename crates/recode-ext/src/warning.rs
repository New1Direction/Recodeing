//! Problems that are reported and survived.

use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};

/// Something that was wrong but did not stop the work: a settings file that would not parse, a
/// riff with no description, a mention that points nowhere.
///
/// `code` is a stable snake_case string that scripts may match on. `message` is fit to show a
/// person. `line` and `column` count from 1 and are set when the problem has a place in a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Warning {
    /// Stable identifier, for example `settings_unknown_key`.
    pub code: &'static str,
    /// What went wrong, in plain words.
    pub message: String,
    /// The file the problem is in, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Line in `path`, counting from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Column in that line, counting characters from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
}

impl Warning {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            path: None,
            line: None,
            column: None,
        }
    }

    pub(crate) fn at(mut self, path: &Path) -> Self {
        self.path = Some(path.to_path_buf());
        self
    }

    pub(crate) fn position(mut self, line: usize, column: usize) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }
}

impl fmt::Display for Warning {
    /// `path:line:column: message`, leaving out the parts that are unknown.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{}:", path.display())?;
            if let Some(line) = self.line {
                write!(f, "{line}:")?;
                if let Some(column) = self.column {
                    write!(f, "{column}:")?;
                }
            }
            f.write_str(" ")?;
        }
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_includes_only_what_is_known() {
        let bare = Warning::new("x", "something odd");
        assert_eq!(bare.to_string(), "something odd");
        let placed = Warning::new("x", "bad comma")
            .at(Path::new("/a/settings.json"))
            .position(3, 7);
        assert_eq!(placed.to_string(), "/a/settings.json:3:7: bad comma");
        let file_only = Warning::new("x", "unreadable").at(Path::new("/a/b"));
        assert_eq!(file_only.to_string(), "/a/b: unreadable");
    }

    #[test]
    fn serializes_without_empty_fields() {
        let value = serde_json::to_value(Warning::new("riff_bad_name", "no")).unwrap();
        assert_eq!(value["code"], "riff_bad_name");
        assert!(value.get("path").is_none());
        assert!(value.get("line").is_none());
    }
}
