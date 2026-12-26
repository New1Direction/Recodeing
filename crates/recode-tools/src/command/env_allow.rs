//! Variables a person lets commands have, by name (`booth.env_allow`).
//!
//! Commands get a short list of variables ([`super::command_environment`]). What a person names here
//! comes on top, and that is often a key. So its value is taken out of the command's output before
//! anything reads it: the model, the saved conversation, the live view. The MCP connector does the
//! same for the variables a server is given.
//!
//! Not every value is a secret, and taking a folder's name out of a compiler's errors would make them
//! useless. [`is_secret`] says which stay.
//!
//! # Limits
//!
//! - A command has the value and can do with it what it wants, such as send it away with the network
//!   on. In a file that it writes, the value is like any other text: the model can read the file, and
//!   `/undo` keeps a copy of it.
//! - Only the exact value is found, not an encoded one, or a part of it.
//! - Short values, and long ones that look like ordinary words, are shown unless the variable's name
//!   says that it holds a secret. Below [`LEAST`] bytes they are always shown.

use super::environment::{FIXED, loads_code};
use recode_ffi::ProcessResult;
use recode_tape::redact::{is_sensitive_key, marker};
use std::ffi::OsString;
use std::ops::Range;
use std::path::Path;

/// A shorter value is never hidden. It would be found in half of all output.
const LEAST: usize = 8;
/// From here on a value is hidden whatever its variable is called, unless it is made of letters only.
const LONG: usize = 16;

/// The names a person allowed, checked.
#[derive(Clone, Default)]
pub struct EnvAllow {
    names: Vec<String>,
}

impl EnvAllow {
    /// `Err` names the first entry that cannot be passed on, and says why.
    pub fn new(names: &[String]) -> Result<Self, String> {
        for name in names {
            if let Some(why) = refused(name) {
                return Err(format!("`{name}`: {why}"));
            }
        }
        let names = names.to_vec();
        Ok(Self { names })
    }

    /// The names that are set in this process, and those that are not.
    pub fn found(&self) -> (Vec<&str>, Vec<&str>) {
        let names = self.names.iter().map(String::as_str);
        names.partition(|name| std::env::var_os(name).is_some())
    }

    /// Add the variables to a command's environment.
    pub fn add_to(&self, environment: &mut Vec<(OsString, OsString)>) {
        for name in &self.names {
            let there = environment.iter().any(|(key, _)| key == name.as_str());
            if let Some(value) = std::env::var_os(name).filter(|_| !there) {
                environment.push((name.into(), value));
            }
        }
    }

    /// The values to take out of the output of a command that got these variables.
    pub fn secrets(&self) -> EnvSecrets {
        let mut pairs = Vec::new();
        for name in &self.names {
            let Some(value) = std::env::var_os(name) else {
                continue;
            };
            let value = value.to_string_lossy();
            if !is_secret(name, &value) {
                continue;
            }
            // Output is cut and streamed by line, so a value of several lines is also known by each.
            let lines = value.lines().map(str::trim);
            let long = lines.filter(|line| line.len() >= LONG);
            for part in long.chain([value.as_ref()]) {
                if !pairs.iter().any(|(_, known)| known == part) {
                    pairs.push((name.clone(), part.to_string()));
                }
            }
        }
        // The longest first, so that a value that holds another is replaced whole.
        pairs.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
        EnvSecrets { pairs }
    }
}

fn refused(name: &str) -> Option<&'static str> {
    let part_of_a_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let digit_first = name.starts_with(|c: char| c.is_ascii_digit());
    if name.is_empty() || digit_first || !name.chars().all(part_of_a_name) {
        Some("only the exact name of a variable works, without a pattern or a value")
    } else if name.to_ascii_uppercase().starts_with("RECODE_") {
        Some("Recodeing's own variables are never passed on")
    } else if loads_code(name) {
        Some("it loads code into every program that starts")
    } else if FIXED.iter().any(|(fixed, _)| *fixed == name) {
        Some("commands get a fixed value for it, so that no program waits for an answer")
    } else {
        None
    }
}

/// Whether the value of the variable `name` is kept out of what commands print.
fn is_secret(name: &str, value: &str) -> bool {
    const WORDS: [&str; 7] = [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASS",
        "PWD",
        "CREDENTIAL",
        "AUTH",
    ];
    if value.len() < LEAST || is_on_disk(value) {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    is_sensitive_key(name)
        || WORDS.iter().any(|word| upper.contains(word))
        || (value.len() >= LONG && !value.chars().all(|c| c.is_ascii_alphabetic()))
}

/// Whether `value` is a file or folder, or a list of them. It has to be there: a key can start with
/// a slash as well.
fn is_on_disk(value: &str) -> bool {
    let mut paths = value.split(':').map(Path::new);
    paths.clone().all(Path::is_absolute) && paths.any(Path::exists)
}

/// Values that a command's output must not show.
#[derive(Clone, Default)]
pub struct EnvSecrets {
    /// Each with the name of its variable.
    pairs: Vec<(String, String)>,
}

impl EnvSecrets {
    /// `text` with each value replaced by its variable's name.
    pub fn hide(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (name, value) in &self.pairs {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), &marker(name));
            }
        }
        out
    }

    /// The same for what a command printed. A value that a cut runs through is no longer whole here;
    /// the text beside a cut is not shown at all (`kept`).
    pub(super) fn hide_in(&self, result: &mut ProcessResult) {
        if self.pairs.is_empty() {
            return;
        }
        self.hide_around(&mut result.stdout, &mut result.stdout_gap);
        self.hide_around(&mut result.stderr, &mut result.stderr_gap);
    }

    /// `gap` is where the note about missing bytes stands. It moves with the text before it.
    fn hide_around(&self, text: &mut String, gap: &mut Option<Range<usize>>) {
        let Some(at) = gap.clone() else {
            *text = self.hide(text);
            return;
        };
        let (before, after) = (self.hide(&text[..at.start]), self.hide(&text[at.end..]));
        let note = &text[at];
        let moved = before.len()..before.len() + note.len();
        *text = format!("{before}{note}{after}");
        *gap = Some(moved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_secret_and_ordinary_values_are_not() {
        let here = tempfile::tempdir().unwrap();
        let folder = here.path().to_str().unwrap();
        let list = format!("{folder}:/not/there");
        for (name, value) in [
            ("DEPLOY_KEY", "hunter22"),
            ("PGPASSWORD", "postgres"),
            ("SOME_THING", "zq7Vn3xK9-correct"),
            ("HOOK_URL", "https://hooks.example/T0/B0/abc"),
            ("AWS_THING", "/wJalrXUtnFEMIK7MDENG"),
        ] {
            assert!(is_secret(name, value), "{name}={value}");
        }
        for (name, value) in [
            ("DEPLOY_KEY", "short"),
            ("NODE_ENV", "development"),
            ("AWS_REGION", "eu-central-1"),
            ("JAVA_HOME", folder),
            ("SIGNING_KEY_FILE", folder),
            ("SOME_PATH", &list),
        ] {
            assert!(!is_secret(name, value), "{name}={value}");
        }
    }

    fn secrets(pairs: &[(&str, &str)]) -> EnvSecrets {
        let own = |(name, value): &(&str, &str)| (name.to_string(), value.to_string());
        EnvSecrets {
            pairs: pairs.iter().map(own).collect(),
        }
    }

    #[test]
    fn the_note_about_missing_output_stays_where_it_is() {
        let hidden = secrets(&[("K", "abcdefgh")]);
        let mut text = String::from("a abcdefgh\n<gap>\nb abcdefgh abcdefgh\n");
        let mut gap = Some(11..16);
        assert_eq!(&text[11..16], "<gap>");
        hidden.hide_around(&mut text, &mut gap);
        assert_eq!(&text[gap.unwrap()], "<gap>");
        assert_eq!(text, "a [REDACTED:K]\n<gap>\nb [REDACTED:K] [REDACTED:K]\n");
    }

    #[test]
    fn a_name_is_refused_with_its_reason() {
        let check = |name: &str| EnvAllow::new(&[name.to_string()]);
        for name in [
            "DATABASE_URL",
            "_x1",
            "LD_LIBRARY_PATH",
            "PATH",
            "AWS_SECRET_ACCESS_KEY",
        ] {
            assert!(check(name).is_ok(), "{name}");
        }
        for name in [
            "",
            "1A",
            "A-B",
            "A B",
            "A*",
            "$A",
            "recode_home",
            "LD_AUDIT",
            "TERM",
        ] {
            let error = check(name).err().unwrap_or_else(|| panic!("{name}"));
            assert!(error.starts_with(&format!("`{name}`: ")), "{error}");
        }
    }
}
