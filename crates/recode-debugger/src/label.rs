//! A few words for what is too long to show whole.

use recode_tape::redact::redact_string_cow;
use serde_json::Value;

/// The longest label, in characters.
pub const MOST_CHARS: usize = 160;
/// How much of a text is read for a label, in bytes.
const MOST_READ: usize = 4 * 1024;

/// The arguments that say best what a call is about, the best first.
const TELLING: [&str; 16] = [
    "command",
    "cmd",
    "pattern",
    "path",
    "file_path",
    "query",
    "url",
    "glob",
    "from",
    "task",
    "prompt",
    "question",
    "name",
    "title",
    "description",
    "text",
];

/// Lists whose entries say it, when a call works on several things.
const LISTS: [&str; 5] = ["edits", "paths", "files", "tasks", "calls"];
/// What an entry of such a list is about, the best first.
const TOLD_BY: [&str; 6] = ["path", "file_path", "id", "name", "title", "task"];
/// How many of them are named.
const MOST_NAMED: usize = 3;

/// The beginning of `text` in one line, without what looks like a credential.
pub fn of_text(text: &str) -> String {
    let mut end = text.len().min(MOST_READ);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    // Before it is cut, because nobody would know the half of a credential.
    let (text, _) = redact_string_cow(&text[..end]);
    let mut label = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            label.push(' ');
            count += 1;
        }
        for letter in word.chars().filter(|letter| !letter.is_control()) {
            if count == MOST_CHARS {
                label.push('…');
                return label;
            }
            label.push(letter);
            count += 1;
        }
    }
    label
}

/// What a call with this input is about.
pub fn of_call(input: &Value) -> String {
    let Some(input) = input.as_object() else {
        return input.as_str().map(of_text).unwrap_or_default();
    };
    let told = TELLING.iter().find_map(|name| input.get(*name)?.as_str());
    let Some(told) = told else {
        let list = LISTS.iter().find_map(|name| input.get(*name)?.as_array());
        if let Some(list) = list {
            return of_list(list);
        }
        let any = input.values().find_map(Value::as_str);
        return any.map(of_text).unwrap_or_default();
    };
    let text = |name| input.get(name).and_then(Value::as_str);
    match (text("pattern"), text("path"), text("from"), text("to")) {
        (Some(pattern), Some(path), ..) => of_text(&format!("{pattern} in {path}")),
        (_, _, Some(from), Some(to)) if told == from => of_text(&format!("{from} to {to}")),
        _ => of_text(told),
    }
}

/// The first things that a call works on, and how many more there are.
fn of_list(list: &[Value]) -> String {
    let mut named: Vec<&str> = Vec::new();
    let mut more = 0;
    for entry in list {
        let by_name = || TOLD_BY.iter().find_map(|name| entry.get(*name)?.as_str());
        match entry.as_str().or_else(by_name) {
            Some(name) if named.contains(&name) => {}
            Some(name) if named.len() < MOST_NAMED => named.push(name),
            _ => more += 1,
        }
    }
    if named.is_empty() {
        return String::new();
    }
    let named = named.join(", ");
    of_text(&match more {
        0 => named,
        more => format!("{named} and {more} more"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_is_told_by_its_most_telling_argument() {
        let label = |input| of_call(&input);
        assert_eq!(
            label(json!({"timeout": 5, "command": "npm test\nexit"})),
            "npm test exit"
        );
        assert_eq!(label(json!({"path": "a.rs", "content": "x"})), "a.rs");
        assert_eq!(label(json!({"pattern": "fn", "path": "src"})), "fn in src");
        assert_eq!(label(json!({"odd": "thing"})), "thing");
        assert_eq!(label(json!({"n": 1})), "");
        assert_eq!(label(json!(null)), "");
    }

    #[test]
    fn a_call_that_works_on_several_things_names_the_first_ones() {
        let label = |input| of_call(&input);
        let edit = |path| json!({"path": path, "old_text": "a", "new_text": "b"});
        assert_eq!(
            label(json!({"dry_run": false, "edits": [edit("a.rs"), edit("a.rs")]})),
            "a.rs"
        );
        assert_eq!(
            label(
                json!({"edits": [edit("a.rs"), edit("b.rs"), edit("c.rs"), edit("d.rs"), edit("e.rs")]})
            ),
            "a.rs, b.rs, c.rs and 2 more"
        );
        let task = |id| json!({"id": id, "kind": "code", "task": "Look at it."});
        assert_eq!(
            label(json!({"tasks": [task("tax"), task("orders")]})),
            "tax, orders"
        );
        assert_eq!(label(json!({"paths": ["a", "b"]})), "a, b");
        assert_eq!(label(json!({"edits": []})), "");
        assert_eq!(label(json!({"from": "a.rs", "to": "b.rs"})), "a.rs to b.rs");
        assert_eq!(label(json!({"glob": "*.rs"})), "*.rs");
    }

    #[test]
    fn a_long_text_is_cut_and_says_so() {
        let label = of_text(&"ü".repeat(500));
        assert_eq!(label.chars().count(), MOST_CHARS + 1);
        assert!(label.ends_with('…'));
        assert_eq!(of_text("a \u{7}\n\t b"), "a  b");
    }

    #[test]
    fn a_credential_is_left_out_also_where_the_label_is_cut() {
        // Made up, in the form of a real one.
        let secret = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        for before in [0, MOST_CHARS - 20, MOST_CHARS - 4] {
            let label = of_text(&format!("{} {secret}", "x".repeat(before)));
            assert!(!label.contains("a1B2"), "{label}");
        }
        let label = of_call(&json!({"command": format!("curl -H 'token {secret}'")}));
        assert!(
            label.starts_with("curl -H") && !label.contains("a1B2"),
            "{label}"
        );
    }
}
