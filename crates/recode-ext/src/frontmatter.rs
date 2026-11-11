//! YAML front matter: the `---` block some Markdown files start with.
//!
//! Charts, riffs and presets all use it. The block is read as YAML with `serde-saphyr`. When it is
//! not valid YAML, a plain line-by-line reader has a second look, because front matter written by
//! hand very often holds an unquoted colon or star (`description: Use when: ...`,
//! `globs: *.ts`), and dropping the whole file for that helps nobody. The caller is told when the
//! second reader was used so it can say so.

use serde_json::{Map, Value};

/// A document split into its front matter and the rest.
pub(crate) struct Split<'a> {
    /// The text between the two `---` lines.
    pub yaml: &'a str,
    /// Everything after the closing `---` line.
    pub body: &'a str,
}

fn split_line(text: &str) -> Option<(&str, &str)> {
    if text.is_empty() {
        return None;
    }
    Some(text.split_once('\n').unwrap_or((text, "")))
}

/// Split off front matter. `None` when the text does not start with a `---` line or that block is
/// never closed by another `---` (or `...`) line.
pub(crate) fn split(text: &str) -> Option<Split<'_>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (first, rest) = split_line(text)?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut cursor = rest;
    while let Some((line, after)) = split_line(cursor) {
        let line = line.trim_end();
        if line == "---" || line == "..." {
            let yaml = rest.get(..rest.len() - cursor.len())?;
            return Some(Split { yaml, body: after });
        }
        cursor = after;
    }
    None
}

/// Front matter as a map.
pub(crate) struct Parsed {
    pub map: Map<String, Value>,
    /// Set when the block was not valid YAML and was read line by line instead. Holds the YAML
    /// parser's complaint, shortened to one line.
    pub lenient: Option<String>,
}

fn one_line(message: &str) -> String {
    let mut out = String::new();
    for word in message.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > 200 {
            out.push_str(" ...");
            break;
        }
    }
    out
}

/// Parse the text between the `---` lines. Fails when it is neither a YAML mapping nor readable
/// line by line; the error is a one-line reason.
pub(crate) fn parse(yaml: &str) -> Result<Parsed, String> {
    let nothing_written = yaml
        .lines()
        .map(str::trim)
        .all(|line| line.is_empty() || line.starts_with('#'));
    if nothing_written {
        return Ok(Parsed {
            map: Map::new(),
            lenient: None,
        });
    }
    let reason = match serde_saphyr::from_str::<Value>(yaml) {
        Ok(Value::Object(map)) => return Ok(Parsed { map, lenient: None }),
        Ok(Value::Null) => {
            return Ok(Parsed {
                map: Map::new(),
                lenient: None,
            });
        }
        Ok(_) => "front matter must be a list of `key: value` lines".to_string(),
        Err(error) => one_line(&error.to_string()),
    };
    let map = lenient(yaml);
    if map.is_empty() {
        return Err(reason);
    }
    Ok(Parsed {
        map,
        lenient: Some(reason),
    })
}

fn plain_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

/// Read `key: value` lines without YAML's rules. Only top-level keys are understood. Indented
/// lines continue the key above them: `- item` lines build a list, other lines are joined to the
/// text with spaces.
fn lenient(yaml: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let mut open: Option<String> = None;
    for line in yaml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with([' ', '\t']);
        if !indented {
            open = None;
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim();
            if !plain_key(key) {
                continue;
            }
            let value = value.trim();
            if value.is_empty() || matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+") {
                map.insert(key.to_string(), Value::String(String::new()));
                open = Some(key.to_string());
            } else {
                map.insert(key.to_string(), Value::String(unquote(value).to_string()));
            }
            continue;
        }
        let Some(slot) = open.as_ref().and_then(|key| map.get_mut(key)) else {
            continue;
        };
        if let Some(item) = trimmed.strip_prefix("- ") {
            let item = Value::String(unquote(item.trim()).to_string());
            match slot {
                Value::Array(items) => items.push(item),
                Value::String(text) if text.is_empty() => *slot = Value::Array(vec![item]),
                _ => {}
            }
        } else if let Value::String(text) = slot {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(trimmed);
        }
    }
    map
}

/// A scalar as text. Numbers and booleans are written out; lists and maps give `None`.
pub(crate) fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A list of strings from a YAML list, or from one string split on commas.
pub(crate) fn string_list(value: &Value) -> Vec<String> {
    let items: Vec<String> = match value {
        Value::Array(items) => items.iter().filter_map(text_of).collect(),
        Value::String(text) => text
            .split(',')
            .map(|part| unquote(part.trim()).to_string())
            .collect(),
        _ => Vec::new(),
    };
    items.into_iter().filter(|item| !item.is_empty()).collect()
}

/// Take a key out of the map, trying each spelling in turn.
pub(crate) fn take(map: &mut Map<String, Value>, names: &[&str]) -> Option<Value> {
    names.iter().find_map(|name| map.remove(*name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_only_a_leading_closed_block() {
        let plain = split("---\nname: a\n---\nbody\nmore").unwrap();
        assert_eq!(plain.yaml, "name: a\n");
        assert_eq!(plain.body, "body\nmore");

        assert!(split_is_none("no front matter\n---\nx: 1\n---\n"));
        assert!(split_is_none("---\nname: a\nnever closed"));
        assert!(split_is_none(""));

        let crlf = split("\u{feff}---\r\nname: a\r\n---\r\nbody").unwrap();
        assert_eq!(crlf.yaml, "name: a\r\n");
        assert_eq!(crlf.body, "body");

        let empty = split("---\n---\n").unwrap();
        assert_eq!(empty.yaml, "");
        assert_eq!(empty.body, "");

        let no_final_newline = split("---\na: 1\n---").unwrap();
        assert_eq!(no_final_newline.body, "");
    }

    fn split_is_none(text: &str) -> bool {
        split(text).is_none()
    }

    #[test]
    fn strict_yaml_is_used_when_it_parses() {
        let parsed = parse("name: demo\ncount: 3\nlist:\n  - a\n  - b\nmap: {k: v}\n").unwrap();
        assert!(parsed.lenient.is_none());
        assert_eq!(parsed.map["name"], json!("demo"));
        assert_eq!(parsed.map["count"], json!(3));
        assert_eq!(parsed.map["list"], json!(["a", "b"]));
        assert_eq!(parsed.map["map"], json!({"k": "v"}));
    }

    #[test]
    fn empty_and_comment_only_blocks_are_empty_maps() {
        assert!(parse("").unwrap().map.is_empty());
        assert!(parse("   \n").unwrap().map.is_empty());
        assert!(parse("# just a comment\n").unwrap().map.is_empty());
    }

    #[test]
    fn broken_yaml_falls_back_to_lines() {
        let parsed = parse("name: demo\ndescription: Use when: the build fails\n").unwrap();
        assert!(parsed.lenient.is_some(), "an unquoted colon is not YAML");
        assert_eq!(parsed.map["name"], json!("demo"));
        assert_eq!(
            parsed.map["description"],
            json!("Use when: the build fails")
        );

        let globs = parse("globs: *.ts,*.tsx\nalwaysApply: false\n").unwrap();
        assert!(globs.lenient.is_some());
        assert_eq!(string_list(&globs.map["globs"]), ["*.ts", "*.tsx"]);
    }

    #[test]
    fn lenient_reader_handles_lists_and_folded_text() {
        let map =
            lenient("description: >\n  first\n  second\nglobs:\n  - '**/*.rs'\n  - b\nx y: no\n");
        assert_eq!(map["description"], json!("first second"));
        assert_eq!(map["globs"], json!(["**/*.rs", "b"]));
        assert!(!map.contains_key("x y"));
    }

    #[test]
    fn hopeless_front_matter_is_an_error() {
        assert!(parse("- just\n- a list\n").is_err());
        assert!(parse("{{{{").is_err());
    }

    #[test]
    fn scalars_become_text() {
        assert_eq!(text_of(&json!(" a ")), Some("a".into()));
        assert_eq!(text_of(&json!(12)), Some("12".into()));
        assert_eq!(text_of(&json!(true)), Some("true".into()));
        assert_eq!(text_of(&json!(["a"])), None);
        assert_eq!(string_list(&json!(["a", 2, "", {"k": 1}])), ["a", "2"]);
        assert_eq!(string_list(&json!("a, 'b' ,")), ["a", "b"]);
        assert!(string_list(&json!(5)).is_empty());
    }
}
