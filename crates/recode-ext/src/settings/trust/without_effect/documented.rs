//! docs/SETTINGS.md has a line for every setting, with the default and the choices that it has here.
//!
//! The settings are not listed in this test. `Tracer` reads `Settings` through serde, as a file is read,
//! and writes down every field that serde asks for, so a new setting is found by itself.

use super::WITHOUT_EFFECT;
use recode_core::config::Settings;
use serde::de::value::{Error, MapDeserializer, SeqDeserializer};
use serde::de::{Deserialize, Deserializer, IntoDeserializer, Visitor};
use serde::forward_to_deserialize_any;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What stands for a name that a person chooses, and for one entry of a list.
const NAMED: &str = ".<name>";
const ENTRY: &str = "[]";

/// One entry of each list and each map, with the fields that it must have and no other.
fn one_of_each() -> Value {
    json!({
        "gain": {"modes": {"<name>": {"model": "local/a"}}},
        "routing": {
            "connections": {"<name>": {"kind": "openai-chat", "price": {"input": 1, "output": 1}}},
            "channels": {"<name>": {"model": "local/a"}},
        },
        "gate": {
            "rules": [{"tool": "a", "action": "ask"}],
            "hooks": [{"event": "Stop", "command": "a"}],
        },
        "mcp": {"servers": {"<name>": {}}},
        "ui": {
            "keymap": [{"keys": "a", "command": "a"}],
            "custom_models": [{"provider": "a", "model": "a"}],
        },
        "players": {"<name>": {}},
        "pedals": {"<name>": {}},
    })
}

/// Every setting by its path, with the words it can be set to when it is a choice.
type Found = BTreeMap<String, &'static [&'static str]>;

/// Stands for the value at a path of a settings file and answers whatever it is read as.
struct Tracer<'a> {
    path: String,
    found: &'a RefCell<Found>,
}

impl Tracer<'_> {
    fn below(&self, name: &str) -> Self {
        Tracer {
            path: format!("{}{name}", self.path),
            found: self.found,
        }
    }

    /// A list or a map of plain values is one setting, not one for each entry.
    fn write_down(&self, choices: &'static [&'static str]) {
        let path = self.path.trim_start_matches('.');
        let path = path.strip_suffix(ENTRY).unwrap_or(path);
        let path = path.strip_suffix(NAMED).unwrap_or(path);
        self.found.borrow_mut().insert(path.to_string(), choices);
    }
}

impl<'de> IntoDeserializer<'de, Error> for Tracer<'_> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> Deserializer<'de> for Tracer<'_> {
    type Error = Error;

    /// A number, or a value of any kind.
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.write_down(&[]);
        visitor.visit_u64(1)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.write_down(&[]);
        visitor.visit_bool(true)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.write_down(&[]);
        visitor.visit_str("connection/model")
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        choices: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.write_down(choices);
        choices[0]
            .into_deserializer()
            .deserialize_enum(name, choices, visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_some(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(SeqDeserializer::new([self.below(ENTRY)].into_iter()))
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let entry = ("<name>", self.below(NAMED));
        visitor.visit_map(MapDeserializer::new([entry].into_iter()))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let entries = fields
            .iter()
            .map(|field| (*field, self.below(&format!(".{field}"))));
        visitor.visit_map(MapDeserializer::new(entries))
    }

    forward_to_deserialize_any! {
        i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char bytes byte_buf unit unit_struct
        newtype_struct tuple tuple_struct identifier ignored_any
    }
}

fn every_setting() -> Found {
    let found = RefCell::default();
    let root = Tracer {
        path: String::new(),
        found: &found,
    };
    Settings::deserialize(root).expect("the settings can be read");
    found.into_inner()
}

/// The value at the path of a setting. An entry of a list is its first.
fn at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.replace(ENTRY, ".0")
        .split('.')
        .try_fold(root, |node, key| match node {
            Value::Array(list) => list.get(key.parse::<usize>().ok()?),
            _ => node.get(key),
        })
        .filter(|value| !value.is_null())
}

fn without(root: &Value, path: &str) -> Value {
    let pointer = format!("/{}", path.replace(ENTRY, ".0").replace('.', "/"));
    let (parent, field) = pointer.rsplit_once('/').expect("a field of an entry");
    let mut rest = root.clone();
    let entry = rest.pointer_mut(parent).and_then(Value::as_object_mut);
    entry.expect("an entry").remove(field);
    rest
}

/// The default as the table writes it: JSON, `not set` or `required`.
fn default_of(path: &str) -> String {
    let is_in_an_entry = path.contains(ENTRY) || path.contains(NAMED);
    let settings = if is_in_an_entry {
        let entries = one_of_each();
        if at(&entries, path).is_some() {
            let missing = Settings::from_value(without(&entries, path));
            assert!(missing.is_err(), "`{path}` is not required");
            return "required".to_string();
        }
        Settings::from_value(entries).expect("the entries have what they must have")
    } else {
        Settings::default()
    };
    let settings = serde_json::to_value(settings).expect("settings are JSON");
    match at(&settings, path) {
        Some(value) => format!("`{value}`"),
        None => "not set".to_string(),
    }
}

fn docs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_else(|error| panic!("{}: {error}", file.display()))
}

/// The rows of a document that begin with a name in backticks: the first cell, the second, and the rest.
fn rows(text: &str) -> Vec<(&str, &str, &str)> {
    text.lines()
        .filter(|line| line.starts_with("| `"))
        .filter_map(|line| {
            let mut cells = line.trim_matches(['|', ' ']).splitn(3, " | ");
            Some((cells.next()?, cells.next()?, cells.next()?))
        })
        .collect()
}

/// The rows of the settings, which come before the environment variables.
fn table(text: &str) -> BTreeMap<&str, (&str, &str)> {
    let settings = text.split("\n## Environment variables").next();
    let mut table = BTreeMap::new();
    for (setting, default, text) in rows(settings.unwrap_or_default()) {
        let name = setting.trim_matches('`');
        assert!(
            table.insert(name, (default, text)).is_none(),
            "`{name}` has two lines"
        );
    }
    table
}

fn has_no_effect(path: &str) -> bool {
    WITHOUT_EFFECT.iter().any(|group| {
        path.strip_prefix(group)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('['))
    })
}

#[test]
fn every_setting_has_a_line_with_its_default_and_its_choices() {
    let text = read(&docs().join("SETTINGS.md"));
    let mut table = table(&text);
    let mut wrong = Vec::new();
    for (path, choices) in every_setting() {
        let Some((default, line)) = table.remove(path.as_str()) else {
            wrong.push(format!(
                "`{path}` has no line; its default is {}",
                default_of(&path)
            ));
            continue;
        };
        if default != default_of(&path) {
            wrong.push(format!(
                "`{path}` is {} and not {default}",
                default_of(&path)
            ));
        }
        for choice in choices
            .iter()
            .filter(|choice| !line.contains(&format!("`{choice}`")))
        {
            wrong.push(format!("the line of `{path}` does not name `{choice}`"));
        }
        if line.starts_with("No effect") != has_no_effect(&path) {
            wrong.push(format!(
                "`{path}`: WITHOUT_EFFECT and its line do not agree"
            ));
        }
    }
    wrong.extend(table.keys().map(|name| format!("`{name}` is no setting")));
    assert!(wrong.is_empty(), "docs/SETTINGS.md:\n{}", wrong.join("\n"));
}

/// Tables such as the one in docs/RIFFS.md: names of settings, then one value.
#[test]
fn a_default_in_another_guide_is_the_real_one() {
    let settings = every_setting();
    let mut seen = 0;
    for entry in std::fs::read_dir(docs()).expect("docs") {
        let file = entry.expect("a file of docs").path();
        if file.extension().is_none_or(|kind| kind != "md") || file.ends_with("SETTINGS.md") {
            continue;
        }
        let text = read(&file);
        for (names, default, _) in rows(&text) {
            let value = default.trim_matches('`');
            if default != "unset" && default.len() != value.len() + 2 {
                continue;
            }
            for name in names.split(", ").map(|name| name.trim_matches('`')) {
                if settings.contains_key(name) {
                    let real = default_of(name).replace("not set", "unset");
                    assert_eq!(
                        value,
                        real.trim_matches(['`', '"']),
                        "{name} in {}",
                        file.display()
                    );
                    seen += 1;
                }
            }
        }
    }
    assert!(seen >= 7, "the table of docs/RIFFS.md is not read any more");
}
