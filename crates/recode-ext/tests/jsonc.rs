//! JSON with comments: stripping, parsing, error positions, and editing in place.

use recode_core::Coded;
use recode_ext::jsonc::{self, JsoncError};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Stripping and parsing
// ---------------------------------------------------------------------------------------------

#[test]
fn comments_are_removed_and_strings_are_untouched() {
    let text = r#"{
  // a line comment
  "url": "http://example.com/a//b", /* trailing block */
  "pattern": "/* not a comment */",
  "escaped": "quote \" then // still a string",
  "backslash": "ends with a backslash \\", // real comment
  /* block
     over lines */
  "n": 1
}"#;
    let value = jsonc::parse(text).unwrap();
    assert_eq!(
        value,
        json!({
            "url": "http://example.com/a//b",
            "pattern": "/* not a comment */",
            "escaped": "quote \" then // still a string",
            "backslash": "ends with a backslash \\",
            "n": 1
        })
    );
}

#[test]
fn stripping_keeps_every_byte_in_place() {
    let text = "{ // héllo €\n  \"a\": /* x */ 1,\r\n  \"b\": [1, 2, ], /* é\n é */\n}\n";
    let stripped = jsonc::strip(text).unwrap();
    assert_eq!(stripped.len(), text.len());
    for (before, after) in text.bytes().zip(stripped.bytes()) {
        if before == b'\n' || before == b'\r' {
            assert_eq!(before, after, "line breaks are never moved");
        }
    }
    assert!(!stripped.contains("//"));
    assert!(!stripped.contains("/*"));
    assert_eq!(
        serde_json::from_str::<Value>(&stripped).unwrap(),
        json!({"a": 1, "b": [1, 2]})
    );
    // The value `1` sits at the same byte offset before and after.
    assert_eq!(text.find(" 1,"), stripped.find(" 1,"));
}

#[test]
fn trailing_commas_are_allowed() {
    assert_eq!(jsonc::parse("[1, 2, 3,]").unwrap(), json!([1, 2, 3]));
    assert_eq!(jsonc::parse("{\"a\": 1,}").unwrap(), json!({"a": 1}));
    assert_eq!(
        jsonc::parse("{\"a\": [1, {\"b\": 2,},], }").unwrap(),
        json!({"a": [1, {"b": 2}]})
    );
    assert_eq!(
        jsonc::parse("{\"a\": 1, // why\n /* and */ }").unwrap(),
        json!({"a": 1}),
        "comments between the comma and the brace do not hide it"
    );
    // A comma inside a string before a bracket is not a trailing comma.
    assert_eq!(
        jsonc::parse(r#"["a,", ",]"]"#).unwrap(),
        json!(["a,", ",]"])
    );
}

#[test]
fn commas_that_are_not_trailing_stay_errors() {
    assert!(jsonc::parse("[1,,2]").is_err());
    assert!(jsonc::parse("[,]").is_err());
    assert!(jsonc::parse("{,}").is_err());
    assert!(jsonc::parse("[1 2]").is_err());
}

#[test]
fn a_byte_order_mark_is_accepted() {
    assert_eq!(jsonc::parse("\u{feff}{\"a\": 1}").unwrap(), json!({"a": 1}));
}

#[test]
fn other_json5_syntax_is_refused() {
    assert!(jsonc::parse("{'a': 1}").is_err());
    assert!(jsonc::parse("{a: 1}").is_err());
    assert!(jsonc::parse("# hash comment\n{}").is_err());
}

#[test]
fn blank_documents_are_detected() {
    assert!(jsonc::is_blank("").unwrap());
    assert!(jsonc::is_blank("  \n// only a comment\n/* and a block */\n").unwrap());
    assert!(!jsonc::is_blank("{}").unwrap());
    assert!(jsonc::parse("// nothing here\n").is_err());
}

#[test]
fn parse_as_reads_typed_values() {
    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Small {
        name: String,
        count: u8,
    }
    let small: Small = jsonc::parse_as("{\"name\": \"x\", /* c */ \"count\": 2,}").unwrap();
    assert_eq!(
        small,
        Small {
            name: "x".into(),
            count: 2
        }
    );
    let error = jsonc::parse_as::<Small>("{\n  \"name\": \"x\",\n  \"count\": 900\n}").unwrap_err();
    assert_eq!(error.position().map(|(line, _)| line), Some(3));
}

// ---------------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------------

#[test]
fn an_unterminated_comment_reports_where_it_starts() {
    let error = jsonc::parse("{\n  \"a\": 1, /* never closed\n}\n").unwrap_err();
    assert_eq!(
        error,
        JsoncError::UnterminatedComment {
            line: 2,
            column: 11
        }
    );
    assert_eq!(error.code(), "jsonc_unterminated_comment");
    assert_eq!(error.position(), Some((2, 11)));
    assert!(error.to_string().contains("line 2, column 11"));
    // `/*/` opens a comment and does not close it.
    assert!(matches!(
        jsonc::strip("/*/"),
        Err(JsoncError::UnterminatedComment { line: 1, column: 1 })
    ));
}

#[test]
fn syntax_errors_carry_line_and_column() {
    let error = jsonc::parse("{\n  \"a\": 1,\n  \"b\": oops\n}").unwrap_err();
    let JsoncError::Syntax {
        line,
        column,
        message,
    } = &error
    else {
        panic!("expected a syntax error, got {error:?}");
    };
    assert_eq!((*line, *column), (3, 8));
    assert_eq!(message, "expected value");
    assert_eq!(error.code(), "jsonc_syntax");
    assert_eq!(error.to_string(), "expected value at line 3, column 8");
}

#[test]
fn positions_are_not_shifted_by_comments_before_the_mistake() {
    let plain = jsonc::parse("{\n\n\n  \"a\": ]\n}").unwrap_err();
    let commented = jsonc::parse("{\n// one\n/* two */\n  \"a\": ]\n}").unwrap_err();
    assert_eq!(plain.position(), Some((4, 8)));
    assert_eq!(commented.position(), plain.position());

    // A comment earlier on the same line does not move the column either.
    let same_line = jsonc::parse("{ /* note */ \"a\": ] }").unwrap_err();
    assert_eq!(same_line.position(), Some((1, 19)));
}

#[test]
fn columns_count_characters() {
    // `é` and `€` take more than one byte each; the column is still the character's place.
    let error = jsonc::parse("{\"é€\": x}").unwrap_err();
    assert_eq!(error.position(), Some((1, 8)));
    let after_comment = jsonc::parse("{ /* é€ */ \"k\": x }").unwrap_err();
    assert_eq!(after_comment.position(), Some((1, 17)));
}

#[test]
fn an_unterminated_string_is_a_syntax_error() {
    let error = jsonc::parse("{\"a\": \"never closed // not a comment\n}").unwrap_err();
    assert!(matches!(error, JsoncError::Syntax { .. }), "{error:?}");
    let error = jsonc::parse("{\"a\": 1").unwrap_err();
    assert!(
        matches!(error, JsoncError::Syntax { line: 1, .. }),
        "{error:?}"
    );
}

#[test]
fn position_of_finds_keys() {
    let text =
        "{\n  // comment\n  \"ui\": {\n    \"sound\": true\n  },\n  \"x\": [ {\"ui\": 1} ]\n}";
    assert_eq!(jsonc::position_of(text, &["ui"]), Some((3, 3)));
    assert_eq!(jsonc::position_of(text, &["ui", "sound"]), Some((4, 5)));
    assert_eq!(jsonc::position_of(text, &["x"]), Some((6, 3)));
    assert_eq!(jsonc::position_of(text, &["ui", "missing"]), None);
    assert_eq!(
        jsonc::position_of(text, &["x", "ui"]),
        None,
        "arrays are not entered"
    );
    assert_eq!(jsonc::position_of("not json", &["a"]), None);
}

// ---------------------------------------------------------------------------------------------
// Editing
// ---------------------------------------------------------------------------------------------

/// Apply an edit and check the result still parses to what a plain JSON edit would give.
fn set(text: &str, path: &[&str], value: Value) -> String {
    let out = jsonc::set_value(text, path, &value).unwrap();
    let parsed = jsonc::parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
    let mut node = &parsed;
    for key in path {
        node = &node[*key];
    }
    assert_eq!(node, &value, "the value was not set in:\n{out}");
    out
}

#[test]
fn replacing_a_value_keeps_everything_else() {
    let text = r#"{
  // how loud
  "ui": {
    "sound": false, // off by default
    "leader": "ctrl+x"
  },
  /* limits */
  "limits": { "max_steps": 200 }
}
"#;
    let out = set(text, &["ui", "sound"], json!(true));
    assert_eq!(out, text.replace("\"sound\": false,", "\"sound\": true,"));

    let out = set(text, &["limits", "max_steps"], json!(50));
    assert_eq!(out, text.replace("200", "50"));
}

#[test]
fn adding_a_key_to_a_multi_line_object() {
    let text = "{\n  \"a\": 1 // keep me\n}\n";
    let out = set(text, &["b"], json!("two"));
    assert_eq!(out, "{\n  \"a\": 1, // keep me\n  \"b\": \"two\"\n}\n");

    // A trailing comma is kept as the file's style.
    let text = "{\n    \"a\": 1,\n}\n";
    let out = set(text, &["b"], json!(2));
    assert_eq!(out, "{\n    \"a\": 1,\n    \"b\": 2,\n}\n");

    // A comment after the last member stays above the new one.
    let text = "{\n  \"a\": 1\n  // more to come\n}";
    let out = set(text, &["b"], json!(2));
    assert_eq!(out, "{\n  \"a\": 1,\n  // more to come\n  \"b\": 2\n}");
}

#[test]
fn adding_nested_keys_creates_the_objects_on_the_way() {
    let text = "{\n\t\"mcp\": {\n\t\t\"servers\": {}\n\t}\n}\n";
    let out = set(text, &["mcp", "servers", "files", "disabled"], json!(true));
    assert_eq!(
        out,
        "{\n\t\"mcp\": {\n\t\t\"servers\": {\n\t\t\t\"files\": {\n\t\t\t\t\"disabled\": true\n\t\t\t}\n\t\t}\n\t}\n}\n",
        "tabs are kept as the indent unit"
    );

    let out = set("{\n  \"a\": 1\n}\n", &["x", "y", "z"], json!([1, 2]));
    assert_eq!(
        out,
        "{\n  \"a\": 1,\n  \"x\": {\n    \"y\": {\n      \"z\": [\n        1,\n        2\n      ]\n    }\n  }\n}\n"
    );
}

#[test]
fn single_line_objects_stay_on_one_line() {
    assert_eq!(set("{\"a\": 1}", &["b"], json!(2)), "{\"a\": 1, \"b\": 2}");
    assert_eq!(
        set("{\"a\": 1,}", &["b"], json!({"c": [1]})),
        "{\"a\": 1, \"b\": {\"c\":[1]}}"
    );
    assert_eq!(
        set(
            "{\"ui\": {\"sound\": true}}",
            &["ui", "leader"],
            json!("ctrl+a")
        ),
        "{\"ui\": {\"sound\": true, \"leader\": \"ctrl+a\"}}"
    );
}

#[test]
fn empty_and_blank_documents_become_objects() {
    assert_eq!(set("{}", &["a"], json!(1)), "{\n  \"a\": 1\n}");
    assert_eq!(set("{\n}\n", &["a"], json!(1)), "{\n  \"a\": 1\n}\n");
    assert_eq!(
        set("", &["ui", "sound"], json!(true)),
        "{\n  \"ui\": {\n    \"sound\": true\n  }\n}\n"
    );
    assert_eq!(
        set("// my settings\n", &["a"], json!(1)),
        "// my settings\n{\n  \"a\": 1\n}\n"
    );
    assert_eq!(
        set("{\n  // nothing yet\n}\n", &["a"], json!(1)),
        "{\n  // nothing yet\n  \"a\": 1\n}\n"
    );
}

#[test]
fn a_scalar_on_the_way_is_replaced_by_an_object() {
    let out = set("{\n  \"ui\": 5\n}", &["ui", "sound"], json!(true));
    assert_eq!(out, "{\n  \"ui\": {\n    \"sound\": true\n  }\n}");
}

#[test]
fn keys_are_escaped_and_duplicates_follow_the_last_one() {
    let out = set("{}", &["we\"ird\nkey"], json!(1));
    assert_eq!(jsonc::parse(&out).unwrap()["we\"ird\nkey"], json!(1));

    let out = set("{\"a\": 1, \"a\": 2}", &["a"], json!(3));
    assert_eq!(out, "{\"a\": 1, \"a\": 3}");
}

#[test]
fn edits_refuse_broken_or_non_object_documents() {
    let broken = jsonc::set_value("{\"a\": }", &["a"], &json!(1)).unwrap_err();
    assert!(matches!(broken, JsoncError::Syntax { .. }));
    let array = jsonc::set_value("[1, 2]", &["a"], &json!(1)).unwrap_err();
    assert_eq!(array, JsoncError::NotAnObject);
    assert_eq!(array.code(), "jsonc_not_object");
    let empty = jsonc::set_value("{}", &[], &json!(1)).unwrap_err();
    assert_eq!(empty, JsoncError::EmptyPath);
    assert_eq!(empty.code(), "jsonc_empty_path");
    assert!(matches!(
        jsonc::remove_value("{ /* open", &["a"]),
        Err(JsoncError::UnterminatedComment { .. })
    ));
    assert_eq!(
        jsonc::remove_value("3", &["a"]).unwrap_err(),
        JsoncError::NotAnObject
    );
}

fn remove(text: &str, path: &[&str]) -> String {
    let out = jsonc::remove_value(text, path).unwrap();
    if !jsonc::is_blank(&out).unwrap() {
        let parsed = jsonc::parse(&out).unwrap_or_else(|error| panic!("{error}\n{out}"));
        let mut node = Some(&parsed);
        for key in path {
            node = node.and_then(|value| value.get(*key));
        }
        assert!(node.is_none(), "the key is still there in:\n{out}");
    }
    out
}

#[test]
fn removing_a_member_takes_its_line_and_fixes_the_commas() {
    let text = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3\n}\n";
    assert_eq!(remove(text, &["b"]), "{\n  \"a\": 1,\n  \"c\": 3\n}\n");
    assert_eq!(remove(text, &["a"]), "{\n  \"b\": 2,\n  \"c\": 3\n}\n");
    assert_eq!(remove(text, &["c"]), "{\n  \"a\": 1,\n  \"b\": 2\n}\n");

    // The comment on the line above the removed member's neighbour survives.
    let text = "{\n  \"a\": 1, // first\n  \"b\": 2\n}\n";
    assert_eq!(remove(text, &["b"]), "{\n  \"a\": 1 // first\n}\n");

    // A member with a comment on its own line keeps the comment and loses only the member.
    let text = "{\n  \"a\": 1, // about a\n  \"b\": 2\n}\n";
    assert_eq!(remove(text, &["a"]), "{\n  // about a\n  \"b\": 2\n}\n");
}

#[test]
fn removing_from_single_line_and_nested_objects() {
    assert_eq!(remove("{\"a\": 1, \"b\": 2}", &["a"]), "{\"b\": 2}");
    assert_eq!(remove("{\"a\": 1, \"b\": 2}", &["b"]), "{\"a\": 1}");
    assert_eq!(remove("{\"a\": 1}", &["a"]), "{}");
    assert_eq!(remove("{\"a\": 1,}", &["a"]), "{}");
    assert_eq!(
        remove(
            "{\n  \"ui\": {\n    \"sound\": true,\n    \"leader\": \"x\"\n  }\n}",
            &["ui", "sound"]
        ),
        "{\n  \"ui\": {\n    \"leader\": \"x\"\n  }\n}"
    );
    assert_eq!(
        remove(
            "{\n  \"ui\": {\n    \"sound\": {\n      \"deep\": [1, 2]\n    }\n  }\n}",
            &["ui", "sound"]
        ),
        "{\n  \"ui\": {\n  }\n}"
    );
}

#[test]
fn removing_what_is_not_there_changes_nothing() {
    let text = "{\n  \"a\": 1 // note\n}\n";
    assert_eq!(remove(text, &["zzz"]), text);
    assert_eq!(remove(text, &["a", "deeper"]), text);
    assert_eq!(remove("", &["a"]), "");
    assert_eq!(remove("// only a comment\n", &["a"]), "// only a comment\n");
}

#[test]
fn removing_a_repeated_key_removes_every_copy() {
    assert_eq!(
        remove("{\"a\": 1, \"b\": 2, \"a\": 3}", &["a"]),
        "{\"b\": 2}"
    );
}

#[test]
fn set_then_remove_round_trips_a_commented_file() {
    let original = "{\n  // gate\n  \"gate\": { \"mode\": \"ask\" }, /* keep */\n  \"ui\": {\n    \"sound\": true\n  }\n}\n";
    let added = set(original, &["tape", "enabled"], json!(false));
    assert!(added.contains("// gate") && added.contains("/* keep */"));
    let back = remove(&added, &["tape"]);
    assert_eq!(back, original);
}

// ---------------------------------------------------------------------------------------------
// Review: every edit must mean what was asked for, whatever the layout
// ---------------------------------------------------------------------------------------------

/// Documents in the shapes people really leave them in. Comments marked `KEEP` sit outside every
/// nested value, so no edit below has a reason to take them away.
const DOCUMENTS: &[&str] = &[
    "{}",
    "{ }",
    "{\n}\n",
    "{\"a\": 1}",
    "{\"a\": 1,}",
    "{ \"a\": 1, \"b\": {\"c\": [1, 2, {\"d\": null}], \"e\": \"x\"} }",
    "// KEEP1\n{\n  // KEEP2\n  \"a\": 1, // KEEP3\n  /* KEEP4 */\n  \"b\": {\n    \"c\": true, // inner\n  },\n  \"z\": [1, 2, 3,], // KEEP5\n}\n// KEEP6\n",
    "{\r\n\t\"a\": 1,\r\n\t\"b\": {\r\n\t\t\"c\": 2\r\n\t}\r\n}\r\n",
    "\u{feff}{\n    \"a\": {\n        \"b\": {}\n    }\n}",
    "{\n  \"a\": 1 // KEEP1\n}",
    "{\n  \"a\": 1\n  /* KEEP1 */\n}",
    "{\"a\": {\"b\": 1} /* KEEP1 */ , \"s\": \"}{,//\\\"/*\"}",
    "{\n  \"a\": 1\n  ,\n  \"b\": 2\n}",
    "{\"a\": 1, \"a\": {\"b\": 2}, \"b\": {\"x\": 1}, \"b\": 3}",
    "{\n  \"b\": {\n  },\n  \"a\": [\n    {\"k\": 1},\n  ],\n}",
    "/* KEEP1 */ {\"a\":1,\"b\":{\"c\":2}} // KEEP2",
    "{ \"a\"  :  1  ,  \"b\"  :  { \"c\"  :  2  }  }",
    "{\n\n\n  \"a\": 1,\n\n\n  \"b\": {\"c\": 2}\n\n\n}",
    "{\"a\":1,\"b\":{\"c\":2},}",
    // Comments between a key and its value belong to that member and go when it goes.
    "{ // KEEP1\n \"a\" // inner\n : // inner\n 1 // KEEP2\n , // KEEP3\n \"b\" : 2 // KEEP4\n } // KEEP5",
    "{\n  \"b\": {\"c\": 1}, // KEEP1\n  \"a\": 2 // KEEP2\n  // KEEP3\n}",
    "{\"b\": {\n  \"c\": 1 }, \"a\": 1 }",
    "{\n  \"a\": \"é€😀 // not a comment\", /* KEEP1 é€ */\n  \"b\": {}\n}",
];

const PATHS: &[&[&str]] = &[
    &["a"],
    &["b"],
    &["b", "c"],
    &["b", "new"],
    &["new"],
    &["new", "deep", "er"],
    &["a", "sub"],
    &["s"],
    &["z"],
    &["we\"ird\\key \u{e9}"],
    &["b", "c", "d"],
];

fn expected_after_set(document: &Value, path: &[&str], value: &Value) -> Value {
    fn go(node: &mut Value, path: &[&str], value: &Value) {
        let Some((first, rest)) = path.split_first() else {
            *node = value.clone();
            return;
        };
        if !node.is_object() {
            *node = json!({});
        }
        let slot = node
            .as_object_mut()
            .unwrap()
            .entry(first.to_string())
            .or_insert(Value::Null);
        go(slot, rest, value);
    }
    let mut out = document.clone();
    go(&mut out, path, value);
    out
}

fn expected_after_remove(document: &Value, path: &[&str]) -> Value {
    fn go(node: &mut Value, path: &[&str]) {
        let Some((first, rest)) = path.split_first() else {
            return;
        };
        let Some(map) = node.as_object_mut() else {
            return;
        };
        if rest.is_empty() {
            map.remove(*first);
        } else if let Some(next) = map.get_mut(*first) {
            go(next, rest);
        }
    }
    let mut out = document.clone();
    go(&mut out, path);
    out
}

fn kept_comments(text: &str) -> Vec<String> {
    text.match_indices("KEEP")
        .map(|(at, _)| text[at..].chars().take(5).collect())
        .collect()
}

#[test]
fn every_set_gives_the_document_that_was_asked_for() {
    let values = [
        json!(true),
        json!("line one\nline \"two\" // not a comment"),
        json!({"k": [1, {"m": null}], "n": {}}),
        json!([]),
        json!(null),
        json!(-0.5),
    ];
    for document in DOCUMENTS {
        let before = jsonc::parse(document).unwrap();
        for path in PATHS {
            for value in &values {
                let context = format!("set {path:?} = {value} in {document:?}");
                let after = jsonc::set_value(document, path, value)
                    .unwrap_or_else(|error| panic!("{context}: {error}"));
                let parsed = jsonc::parse(&after)
                    .unwrap_or_else(|error| panic!("{context}: gave {after:?}: {error}"));
                assert_eq!(
                    parsed,
                    expected_after_set(&before, path, value),
                    "{context}: gave {after:?}"
                );
                assert_eq!(
                    kept_comments(&after),
                    kept_comments(document),
                    "{context}: gave {after:?}"
                );
                // Setting the same value again changes nothing: layout does not creep.
                assert_eq!(
                    jsonc::set_value(&after, path, value).unwrap(),
                    after,
                    "{context}: not stable"
                );
            }
        }
    }
}

#[test]
fn every_remove_gives_the_document_that_was_asked_for() {
    for document in DOCUMENTS {
        let before = jsonc::parse(document).unwrap();
        for path in PATHS {
            let context = format!("remove {path:?} from {document:?}");
            let after = jsonc::remove_value(document, path)
                .unwrap_or_else(|error| panic!("{context}: {error}"));
            let parsed = jsonc::parse(&after)
                .unwrap_or_else(|error| panic!("{context}: gave {after:?}: {error}"));
            assert_eq!(
                parsed,
                expected_after_remove(&before, path),
                "{context}: gave {after:?}"
            );
            assert_eq!(
                kept_comments(&after),
                kept_comments(document),
                "{context}: gave {after:?}"
            );
            assert_eq!(
                jsonc::remove_value(&after, path).unwrap(),
                after,
                "{context}: not stable"
            );

            // Add a key, take it away again: the meaning is back where it started.
            let added = jsonc::set_value(document, path, &json!({"x": [1]})).unwrap();
            let removed = jsonc::remove_value(&added, path).unwrap();
            assert_eq!(
                jsonc::parse(&removed).unwrap(),
                expected_after_remove(&expected_after_set(&before, path, &json!(1)), path),
                "{context}: set then remove gave {removed:?}"
            );
            assert_eq!(
                kept_comments(&removed),
                kept_comments(document),
                "{context}"
            );
        }
    }
}

/// Text built to exhaust the stack or the clock must come back as an error.
#[test]
fn hostile_documents_are_errors_not_crashes() {
    let deep_lists = "[".repeat(200_000);
    let deep_objects = "{\"a\":".repeat(100_000);
    let closed = format!("{}1{}", "{\"a\":".repeat(5_000), "}".repeat(5_000));
    let comments = "/**/".repeat(100_000);
    let unclosed_strings = "\"\\".repeat(100_000);
    for text in [
        deep_lists.as_str(),
        deep_objects.as_str(),
        closed.as_str(),
        unclosed_strings.as_str(),
    ] {
        assert!(jsonc::parse(text).is_err());
        assert!(jsonc::set_value(text, &["a"], &json!(1)).is_err());
        assert!(jsonc::remove_value(text, &["a"]).is_err());
        let _ = jsonc::position_of(text, &["a", "a", "a"]);
        let _ = jsonc::strip(text);
    }
    assert!(jsonc::is_blank(&comments).unwrap());
    assert_eq!(
        jsonc::set_value(&comments, &["a"], &json!(1)).unwrap(),
        format!("{comments}\n{{\n  \"a\": 1\n}}\n")
    );
}

/// A small fixed-seed generator: the same "random" text on every run.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize
    }

    fn text(&mut self, alphabet: &[&str], max_pieces: usize) -> String {
        let pieces = self.next() % (max_pieces + 1);
        (0..pieces)
            .map(|_| alphabet[self.next() % alphabet.len()])
            .collect()
    }
}

/// Thousands of scrambled documents: nothing may panic, `strip` must keep every byte in place,
/// and an edit that succeeds must leave a document that parses to what was asked for.
#[test]
fn scrambled_documents_never_panic_and_edits_stay_true() {
    let alphabet = [
        "{",
        "}",
        "[",
        "]",
        ":",
        ",",
        "\"",
        "\\",
        "/",
        "*",
        "//",
        "/*",
        "*/",
        "\n",
        "\r\n",
        " ",
        "\t",
        "a",
        "b",
        "\"a\"",
        "\"b\"",
        "1",
        "-",
        ".",
        "e",
        "true",
        "null",
        "é",
        "😀",
        "\u{feff}",
        "\"a\": ",
        "{\"a\": {\"b\": 1}}",
        "// c\n",
        "/* c */",
    ];
    let value = json!([1, {"x": "y"}]);
    let mut noise = Noise(0x5EED);
    let mut edited = 0;
    for _ in 0..4000 {
        let text = noise.text(&alphabet, 24);
        if let Ok(stripped) = jsonc::strip(&text) {
            assert_eq!(stripped.len(), text.len(), "{text:?}");
            assert_eq!(
                stripped.matches('\n').count(),
                text.matches('\n').count(),
                "{text:?}"
            );
        }
        let _ = jsonc::is_blank(&text);
        let _ = jsonc::position_of(&text, &["a", "b"]);
        let before = jsonc::parse(&text);
        if let Err(error) = &before
            && let Some((line, column)) = error.position()
        {
            assert!(line >= 1 && column >= 1, "{text:?}: {error}");
            assert!(line <= text.matches('\n').count() + 1, "{text:?}: {error}");
        }
        for path in [&["a"][..], &["a", "b"], &["b", "a", "c"]] {
            if let Ok(after) = jsonc::set_value(&text, path, &value) {
                edited += 1;
                let parsed = jsonc::parse(&after)
                    .unwrap_or_else(|error| panic!("{text:?} -> {after:?}: {error}"));
                // Blank text becomes a new document; anything else was an object before.
                let start = before.clone().unwrap_or_else(|_| json!({}));
                assert_eq!(
                    parsed,
                    expected_after_set(&start, path, &value),
                    "{text:?} -> {after:?}"
                );
            }
            if let Ok(after) = jsonc::remove_value(&text, path)
                && let Ok(start) = &before
            {
                let parsed = jsonc::parse(&after)
                    .unwrap_or_else(|error| panic!("{text:?} -> {after:?}: {error}"));
                assert_eq!(
                    parsed,
                    expected_after_remove(start, path),
                    "{text:?} -> {after:?}"
                );
            }
        }
    }
    assert!(
        edited > 50,
        "the generator made too few editable documents: {edited}"
    );
}
