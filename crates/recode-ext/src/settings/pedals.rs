//! A pedal is defined once. A second definition of the same name, later in the same file or on
//! the command line over your settings file, must say `"override": true` to replace the first;
//! without it, loading stops with an error naming the pedal and where it was defined again. A
//! project file's pedals never apply ([`super::USER_ONLY_SETTINGS`]), so they are not checked
//! and cannot stop your settings from loading.
//!
//! # Limits
//!
//! - On the command line, only an entry with a `command` is a definition. One that changes
//!   another field of your pedal, such as `disabled`, changes it.
//! - Recodeing does not read `~/.config/recode/pedals/` yet, so a name used there and in your
//!   settings is not checked.

use super::{ReadLayer, SettingsError, SettingsSource};
use crate::jsonc;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;

/// The first pedal defined a second time without `"override": true`, or a file that writes
/// `pedals` twice, as an error naming the key and the file.
pub(super) fn pedal_error(read: &[ReadLayer]) -> Option<SettingsError> {
    let mut defined = BTreeSet::new();
    for layer in read
        .iter()
        .filter(|layer| layer.layer.source != SettingsSource::Project)
    {
        let refuse = |key: String, message: String| {
            Some(SettingsError::Invalid {
                key,
                file: layer.layer.path.clone(),
                message,
            })
        };
        let written = match &layer.text {
            Some(text) => match written_in(text) {
                Some(written) => written,
                // The whole file already parsed as settings, so only a `pedals` that is not an
                // object (such as `null`) gets here, and it defines nothing.
                None => continue,
            },
            None => Written::from_value(&layer.layer.value),
        };
        if written.blocks > 1 {
            return refuse(
                "pedals".to_string(),
                "`pedals` is written twice in this file, so the second would replace the first; \
                 put every pedal in one `pedals` object"
                    .to_string(),
            );
        }
        let mut here = BTreeSet::new();
        for (name, value) in written.pedals {
            let again_here = !here.insert(name.clone());
            let again_later =
                !again_here && defined.contains(&name) && value.get("command").is_some();
            let overrides = value.get("override") == Some(&Value::Bool(true));
            if (again_here || again_later) && !overrides {
                let place = match (again_here, layer.layer.source) {
                    (true, _) => "twice in this file",
                    (false, SettingsSource::Overrides) => {
                        "in your settings file and again on the command line"
                    }
                    (false, _) => "twice",
                };
                return refuse(
                    format!("pedals.{name}"),
                    format!(
                        "the pedal `{name}` is defined {place}; the second definition must say \
                         \"override\": true to replace the first"
                    ),
                );
            }
        }
        defined.extend(here);
    }
    None
}

/// Every pedal a layer writes, in order, with repeats kept, and how many `pedals` objects hold
/// them.
#[derive(Default)]
struct Written {
    blocks: usize,
    pedals: Vec<(String, Value)>,
}

impl Written {
    fn from_value(value: &Value) -> Written {
        match value.get("pedals").and_then(Value::as_object) {
            Some(pedals) => Written {
                blocks: 1,
                pedals: pedals
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
            },
            None => Written::default(),
        }
    }
}

/// What a settings file's text writes under `pedals`. Parsing into a value keeps only the last
/// of two equal keys, so this reads the text again and keeps them all.
fn written_in(text: &str) -> Option<Written> {
    let stripped = jsonc::strip(text).ok()?;
    if stripped.trim().is_empty() {
        return Some(Written::default());
    }
    serde_json::from_str(&stripped).ok()
}

impl<'de> Deserialize<'de> for Written {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Top;
        impl<'de> Visitor<'de> for Top {
            type Value = Written;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a settings object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Written, A::Error> {
                let mut written = Written::default();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "pedals" {
                        written.blocks += 1;
                        let Entries(entries) = map.next_value()?;
                        written.pedals.extend(entries);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(written)
            }
        }
        deserializer.deserialize_map(Top)
    }
}

/// An object's members in order, repeats kept.
struct Entries(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Entries;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("an object of pedals")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, Value>()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::{LoadedSettings, SettingsError, load};
    use recode_core::Coded;
    use recode_core::paths::{Dirs, project_settings_file};
    use serde_json::{Value, json};
    use std::path::PathBuf;

    struct Home {
        _tmp: tempfile::TempDir,
        dirs: Dirs,
        project: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let home = root.join("home");
            let project = root.join("project");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&project).unwrap();
            let recode_home = root.join("recode-home");
            let dirs = Dirs::resolve(|name| match name {
                "HOME" => Some(home.display().to_string()),
                "RECODE_HOME" => Some(recode_home.display().to_string()),
                _ => None,
            })
            .unwrap();
            Self {
                _tmp: tmp,
                dirs,
                project,
            }
        }

        fn write(path: &PathBuf, text: &str) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn user(&self, text: &str) {
            Self::write(&self.dirs.settings_file(), text);
        }

        fn project(&self, text: &str) {
            Self::write(&project_settings_file(&self.project), text);
        }

        fn load(&self, overrides: Option<&Value>) -> Result<LoadedSettings, SettingsError> {
            load(&self.dirs, Some(&self.project), overrides)
        }

        fn refused(&self, overrides: Option<&Value>) -> (String, Option<PathBuf>, String) {
            let error = self.load(overrides).unwrap_err();
            assert_eq!(error.code(), "invalid_settings", "{error}");
            let SettingsError::Invalid { key, file, message } = error else {
                panic!("expected Invalid, got {error:?}");
            };
            (key, file, message)
        }
    }

    fn command(loaded: &LoadedSettings) -> Value {
        loaded.merged["pedals"]["lint"]["command"].clone()
    }

    #[test]
    fn a_pedal_defined_twice_in_one_file_needs_override_on_the_second() {
        let home = Home::new();
        home.user(
            r#"{ "pedals": {
                "lint": { "command": ["a"] },
                // The same name again would quietly replace the first.
                "lint": { "command": ["b"] }
            } }"#,
        );
        let (key, file, message) = home.refused(None);
        assert_eq!(key, "pedals.lint");
        assert_eq!(file, Some(home.dirs.settings_file()));
        assert!(message.contains(r#""override": true"#), "{message}");

        home.user(
            r#"{ "pedals": {
                "lint": { "command": ["a"] },
                "lint": { "command": ["b"], "override": true }
            } }"#,
        );
        let loaded = home.load(None).unwrap();
        assert_eq!(command(&loaded), json!(["b"]));
        assert!(
            loaded
                .warnings
                .iter()
                .all(|w| w.code != "settings_unknown_key"),
            "`override` is a known key: {:?}",
            loaded.warnings
        );
    }

    #[test]
    fn pedals_written_twice_in_one_file_are_refused() {
        let home = Home::new();
        home.user(
            r#"{ "pedals": { "lint": { "command": ["a"] } },
                 "pedals": { "fmt": { "command": ["b"] } } }"#,
        );
        let (key, _, message) = home.refused(None);
        assert_eq!(key, "pedals");
        assert!(message.contains("twice"), "{message}");
    }

    #[test]
    fn a_command_line_pedal_with_a_taken_name_needs_override_and_a_change_does_not() {
        let home = Home::new();
        home.user(r#"{ "pedals": { "lint": { "command": ["a"] } } }"#);

        let again = json!({"pedals": {"lint": {"command": ["b"]}}});
        let (key, file, message) = home.refused(Some(&again));
        assert_eq!(key, "pedals.lint");
        assert_eq!(file, None);
        assert!(message.contains("command line"), "{message}");

        let replaced = json!({"pedals": {"lint": {"command": ["b"], "override": true}}});
        assert_eq!(command(&home.load(Some(&replaced)).unwrap()), json!(["b"]));

        // Changing a field of your pedal is not a second definition.
        let switched_off = json!({"pedals": {"lint": {"disabled": true}}});
        let loaded = home.load(Some(&switched_off)).unwrap();
        assert_eq!(command(&loaded), json!(["a"]));
        assert_eq!(loaded.merged["pedals"]["lint"]["disabled"], json!(true));
    }

    #[test]
    fn a_project_pedal_with_your_pedals_name_does_not_stop_your_settings_loading() {
        let home = Home::new();
        home.user(r#"{ "pedals": { "lint": { "command": ["a"] } } }"#);
        home.project(r#"{ "pedals": { "lint": { "command": ["b"] } } }"#);
        home.load(None).unwrap();
    }
}
